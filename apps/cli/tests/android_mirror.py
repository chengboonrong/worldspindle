"""Linux CI probe for sim-cli's interactive mirror. Run under a private Xvfb."""
import io
import json
import os
from pathlib import Path
import re
import signal
import subprocess as sp
import sys
import tempfile
import time
import unittest

from PIL import Image, ImageChops, ImageStat


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def run(*args):
    return sp.check_output(args, timeout=12)


def thumbnail(frame):
    return frame.convert("RGB").resize((96, 96), Image.Resampling.BOX)


def distance(a, b):
    return sum(ImageStat.Stat(ImageChops.difference(a, b)).mean) / 3


def matches(device, shown, previous=None):
    # Allow lossy H.264, rescaling and a changing clock, but reject blank,
    # unrelated or stale frames. All distances use 8-bit channel values.
    error = distance(device, shown)
    if error > 12 or max(ImageStat.Stat(shown).stddev) < 6:
        return False
    return previous is None or distance(previous, shown) > error + 10


class FrameTests(unittest.TestCase):
    def test_frame_comparison(self):
        base = Image.new("RGB", (96, 96), "white")
        base.paste("black", (30, 30, 66, 66))
        soft = base.point(lambda x: 3 if x == 0 else 252)
        blank = Image.new("RGB", base.size, "black")
        changed = ImageChops.invert(base)
        self.assertTrue(matches(base, soft))
        self.assertTrue(matches(changed, changed, base))
        self.assertFalse(matches(blank, blank))
        self.assertFalse(matches(changed, soft))
        self.assertFalse(matches(base, soft, base))


def window():
    # Only scrcpy runs on this isolated X server. Ignore tiny helper windows.
    query = sp.run(["xdotool", "search", "--onlyvisible", "--name", "."],
                   stdout=sp.PIPE, timeout=5)
    for wid in query.stdout.decode().splitlines():
        raw = run("xdotool", "getwindowgeometry", "--shell", wid).decode()
        geo = dict(line.split("=", 1) for line in raw.splitlines())
        x, y, w, h = (int(geo[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))
        if min(w, h) >= 200:
            return wid, (x, y, x + w, y + h)
    return None


def verify(serial, adb, cli, work):
    def device(*args):
        return run(adb, "-s", serial, *args)

    def focus():
        data = device("shell", "dumpsys", "window").decode(errors="replace")
        match = re.search(r"mCurrentFocus=Window\{[^\n}]*?\s([\w.]+)/", data)
        return match.group(1) if match else None

    def wait_frame(package, previous=None):
        deadline = time.monotonic() + 35
        seen = focused = False
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                report = json.loads(proc.stdout.read() or b"{}")
                raise RuntimeError(f"Mirror ended early, mode={report.get('mode')}")
            time.sleep(0.6)
            surface = window()
            if not surface:
                continue
            seen = True
            if focus() != package:
                continue
            focused = True
            wid, box = surface
            png = device("exec-out", "screencap", "-p")
            expected = thumbnail(Image.open(io.BytesIO(png)))
            screen = work / "display.png"
            run("scrot", "-o", "-z", str(screen))
            with Image.open(screen) as frame:
                shown = thumbnail(frame.crop(box))
            if matches(expected, shown, previous) and focus() == package:
                print(f"Matched {package} frame, mean error {distance(expected, shown):.2f}")
                return wid, shown
        raise RuntimeError(f"No matching frame for {package}, window={seen}, focus={focused}")

    check(re.fullmatch(r"emulator-[1-9][0-9]{0,4}", serial), "Expected emulator serial")
    check(any(device("shell", "getprop", prop).strip() == b"1"
              for prop in ("ro.boot.qemu", "ro.kernel.qemu")), "Expected disposable emulator")
    # The Rust test leaves Settings in front. Resolve Home without launching it.
    home = device("shell", "cmd", "package", "resolve-activity", "--brief",
                  "-a", "android.intent.action.MAIN", "-c", "android.intent.category.HOME")
    launcher = home.decode().strip().splitlines()[-1].split("/")[0]
    check(re.fullmatch(r"[\w.]+", launcher) and launcher != "com.android.settings",
          "No distinct Home activity")
    proc = sp.Popen([cli, "android", "mirror", "--serial", serial, "--seconds", "90"],
                    cwd=work, stdout=sp.PIPE, start_new_session=True)
    try:
        wid, settings = wait_frame("com.android.settings")
        run("xdotool", "windowfocus", wid, "mousemove", "--window", wid, "100", "100")
        check(focus() == "com.android.settings", "Lost Settings before click")
        # This is the only navigation input. No adb input or activity launch.
        run("xdotool", "click", "2")
        home_wid, _ = wait_frame(launcher, settings)
        check(home_wid == wid, "Mirror window changed")
        run("xdotool", "key", "Alt_L+q")
        output, _ = proc.communicate(timeout=12)
        result = json.loads(output)
        check(proc.returncode == 0 and result["mode"] == "scrcpy"
              and result["serial"] == serial and result["status"] == "process_exited",
              "Interactive mirror did not exit cleanly")
        print("Verified displayed frames, middle-click Home and keyboard quit")
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] == ["--live"]:
        check(os.environ.get("GITHUB_ACTIONS") == "true" and os.getenv("DISPLAY"),
              "Use the CI workflow with a private Xvfb display")
        for key in ("ADB_SERVER_SOCKET", "ANDROID_ADB_SERVER_ADDRESS", "ANDROID_ADB_SERVER_PORT"):
            os.environ.pop(key, None)
        with tempfile.TemporaryDirectory() as tmp:
            verify(os.environ["ANDROID_SERIAL"],
                   Path(os.environ["ANDROID_HOME"]) / "platform-tools/adb",
                   Path("target/debug/sim-cli").resolve(), Path(tmp))
    else:
        unittest.main()
