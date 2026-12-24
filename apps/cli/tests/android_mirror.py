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
from unittest import mock

from PIL import Image, ImageChops, ImageStat


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


class StalledRead(RuntimeError):
    """An adb command that did not answer within its limit."""


def run(*args, timeout=12):
    return sp.check_output(args, timeout=timeout)


def adb_device(adb, serial):
    def device(*args, timeout=12):
        try:
            return run(adb, "-s", serial, *args, timeout=timeout)
        except sp.TimeoutExpired as error:
            raise StalledRead(f"adb {' '.join(args)} gave no answer in {timeout:.0f} s") from error
    return device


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


class WaitFrameTests(unittest.TestCase):
    def wait(self, stall=lambda kind, count: False, fail=None, shown=None):
        """Run wait_frame on a fake clock. `stall` picks reads that never answer."""
        frame = Image.new("RGB", (400, 400), "white")
        frame.paste("black", (100, 100, 300, 300))
        png = io.BytesIO()
        frame.save(png, "PNG")
        self.clock = 0.0
        self.calls = []

        def sleep(seconds):
            self.clock += seconds

        def command(args, timeout):
            kind = args[0] if args[0] == "scrot" else args[4]
            self.calls.append(kind)
            if stall(kind, self.calls.count(kind)):
                self.clock += timeout
                raise sp.TimeoutExpired(args, timeout)
            if kind == fail:
                raise sp.CalledProcessError(1, args)
            if kind == "scrot":
                (shown or frame).save(args[-1])
            return {"dumpsys": b"mCurrentFocus=Window{1 u0 app.home/app.home.Main}",
                    "screencap": png.getvalue()}.get(kind, b"")

        proc = mock.Mock(**{"poll.return_value": None})
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(sp, "check_output", command), \
                mock.patch.object(time, "monotonic", lambda: self.clock), \
                mock.patch.object(time, "sleep", sleep), \
                mock.patch(f"{__name__}.window", lambda: ("7", (0, 0, 400, 400))), \
                mock.patch("builtins.print"):
            return wait_frame(proc, adb_device("adb", "emulator-5554"), Path(tmp), "app.home")

    def test_one_stalled_read_is_retried(self):
        # dumpsys 2 is the focus check after the frames already matched.
        for kind, count in (("screencap", 1), ("dumpsys", 1), ("dumpsys", 2)):
            with self.subTest(kind=kind, count=count):
                wid, _ = self.wait(lambda *read: read == (kind, count))
                self.assertEqual(wid, "7")
                self.assertLess(self.clock, 35)

    def test_reads_that_never_answer_fail_at_the_deadline(self):
        for kind, focused in (("screencap", True), ("dumpsys", False)):
            with self.subTest(kind=kind):
                with self.assertRaisesRegex(
                        RuntimeError, f"focus={focused}, 3 device reads timed out"):
                    self.wait(lambda read, _: read == kind)
                self.assertGreaterEqual(self.clock, 35)
                self.assertLess(self.clock, 37)

    def test_wrong_frame_still_fails(self):
        with self.assertRaisesRegex(RuntimeError, "focus=True, 0 device reads timed out"):
            self.wait(shown=Image.new("RGB", (400, 400), "black"))

    def test_other_errors_fail_at_once(self):
        for kind in ("screencap", "dumpsys"):
            with self.subTest(kind=kind), self.assertRaises(sp.CalledProcessError):
                self.wait(fail=kind)
            self.assertEqual(self.calls.count(kind), 1)
        # A stalled display tool is not a stalled device.
        with self.assertRaises(sp.TimeoutExpired):
            self.wait(lambda kind, _: kind == "scrot")
        self.assertEqual(self.calls.count("scrot"), 1)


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


def focus(device, timeout=12):
    data = device("shell", "dumpsys", "window", timeout=timeout).decode(errors="replace")
    match = re.search(r"mCurrentFocus=Window\{[^\n}]*?\s([\w.]+)/", data)
    return match.group(1) if match else None


def wait_frame(proc, device, work, package, previous=None):
    deadline = time.monotonic() + 35
    seen = focused = False
    stalled = 0

    def limit():
        # Keep a stalled read from running far past the deadline.
        return max(1, min(12, deadline - time.monotonic()))

    while time.monotonic() < deadline:
        if proc.poll() is not None:
            report = json.loads(proc.stdout.read() or b"{}")
            raise RuntimeError(f"Mirror ended early, mode={report.get('mode')}")
        time.sleep(0.6)
        surface = window()
        if not surface:
            continue
        seen = True
        # The hosted tablet sometimes stalls one read just after Home, so a
        # stalled read means "not ready yet". Every other error still ends the check.
        try:
            if focus(device, limit()) != package:
                continue
            focused = True
            wid, box = surface
            png = device("exec-out", "screencap", "-p", timeout=limit())
            expected = thumbnail(Image.open(io.BytesIO(png)))
            screen = work / "display.png"
            run("scrot", "-o", "-z", str(screen))
            with Image.open(screen) as frame:
                shown = thumbnail(frame.crop(box))
            if matches(expected, shown, previous) and focus(device, limit()) == package:
                print(f"Matched {package} frame, mean error {distance(expected, shown):.2f}, "
                      f"stalled reads {stalled}")
                return wid, shown
        except StalledRead as error:
            stalled += 1
            print(f"Not ready: {error}")
    raise RuntimeError(f"No matching frame for {package}, window={seen}, focus={focused}, "
                       f"{stalled} device reads timed out or were cut off at the deadline")


def verify(serial, adb, cli, work):
    device = adb_device(adb, serial)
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
        wid, settings = wait_frame(proc, device, work, "com.android.settings")
        run("xdotool", "windowfocus", wid, "mousemove", "--window", wid, "100", "100")
        check(focus(device) == "com.android.settings", "Lost Settings before click")
        # This is the only navigation input. No adb input or activity launch.
        run("xdotool", "click", "2")
        home_wid, _ = wait_frame(proc, device, work, launcher, settings)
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
