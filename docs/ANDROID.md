# Android diagnostics · v0.2 preview

This branch adds three standalone commands for an **already running local Android Virtual Device (AVD)**. The restaurant SWS runner and its synthetic observations are unchanged. There is no device provisioning, app installation or Android scenario scheduling yet.

## Quick check

Use a disposable test phone or tablet AVD with synthetic data. Start it in Android Studio, wait for it to boot, and unlock it. Install [Android SDK Platform-Tools](https://developer.android.com/tools/adb) locally. The CLI searches `ANDROID_HOME/platform-tools`, `ANDROID_SDK_ROOT/platform-tools`, then absolute directories on PATH. The optional [scrcpy](https://github.com/Genymobile/scrcpy) executable must be on PATH. Only use trusted tools.

```sh
cargo build --locked --workspace
cargo run --locked -p sim-cli -- android devices
```

A successful discovery reports host versions and the emulator serials that ADB can see. An empty list means no target was found. An emulator can appear before Android has finished booting. For the commands below replace `emulator-5554` with the serial of your own test AVD. The CLI requires one matching online emulator and checks its boot property before proceeding. Physical devices and IP addresses are excluded.

```sh
cargo run --locked -p sim-cli -- android capture --serial emulator-5554
cargo run --locked -p sim-cli -- android mirror --serial emulator-5554 --seconds 60
```

**Capture** writes a new private directory under `runs/` or the parent specified with `--out`. Its JSON output gives the path. Each capture contains a decoded-and-checked PNG saved in its original bytes, a parsed UIAutomator XML hierarchy saved in its original bytes, and a JSON manifest of SHA-256 hashes. Capture collects the screen and UI sequentially. A changing screen may differ between them. Secure windows can appear blank.

Logs are opt-in. Add `--pid 123` to capture the last 200 [logcat](https://developer.android.com/tools/logcat) entries for a known test process ID. A PID can be reused. A valid request may return an empty log. Keep captures private since text, screenshots and logs can contain personal data.

**Mirror** launches a separate interactive scrcpy window with keyboard and mouse controls for 1–600 seconds. It requests no audio or automatic clipboard sync. A successful process exit does not verify a rendered frame or any app behavior. When scrcpy is missing or fails to start successfully, the fallback saves a static screenshot and manifest, reports `screenshot_only` and exits 2. Timeout and cancellation do not trigger new captures.

## Runtime checks

| Condition | CLI result |
| --- | --- |
| Inventory completed, capture completed or scrcpy exited successfully | JSON and exit 0 |
| Missing ADB, absent, ambiguous or offline target | UNSUPPORTED and exit 2 |
| Incomplete boot, invalid data, nonzero command or cleanup failure | ERROR and exit 2 |
| Deadline or Ctrl+C | TIMEOUT, naming the command, or CANCELLED, and exit 2 |

The runner never stops the AVD or the shared ADB server. Commands have a 15-second deadline, with separate limits of 12 seconds for UIAutomator, which itself waits up to 10 seconds for an idle screen, five seconds for copying its result, scratch directory operations and tool detection, and a 15-second startup allowance for mirroring. UIAutomator writes inside a newly created directory under `/data/local/tmp`. After successful creation the runner attempts to delete only its XML file and that directory on every result, including cancellation. A device disconnect or abrupt termination may leave files behind. A cleanup failure is an ERROR even when the read before it timed out; the message gives both. Check it before rerunning.

## Live emulator test

The [Android workflow](../.github/workflows/android.yml) runs a Rust workspace check and two independent Android API 35 jobs on GitHub-hosted Ubuntu runners. The phone uses the Pixel 5 profile and the tablet uses the Pixel Tablet profile. Each job creates a fresh x86_64 AVD with [Android Emulator Runner](https://github.com/ReactiveCircus/android-emulator-runner), runs the test and tears down the AVD. A failure on one profile leaves the other job running. Pushes to this branch or main and pull requests trigger the workflow where it is present.

For a local run, set `ANDROID_HOME` to the absolute SDK path, boot a disposable AVD, and use its actual serial. This test wakes the emulator, requests dismissal of the keyguard and opens Settings. It changes the foreground app and captures the display, UI tree, and Settings logs. Never use it with sensitive data.

```sh
export ANDROID_SERIAL=emulator-5554
cargo test --locked -p sim-cli --test android_live -- --include-ignored --nocapture
```

[The live test](../apps/cli/tests/android_live.rs) requires one matching online emulator. It checks the emulator property and, in CI, API 35. It opens Android Settings, selects its process ID and runs the same CLI used by developers. If the UI tree lacks Settings during startup, it retries the launch up to twice. CLI errors, invalid evidence and cleanup failures fail immediately. The assertions cover the Settings package in the XML, a valid screenshot, a PID-scoped log file, manifest consistency, SHA-256 hashes, and removal of the temporary UI directory. An empty PID-filtered log is allowed. The test also hides scrcpy to verify that mirroring falls back to a screenshot with exit 2.

### Interactive mirror in CI

Both jobs then run the [mirror check](../apps/cli/tests/android_mirror.py) inside a private Xvfb display. CI pins the Linux x86-64 scrcpy 5.1 archive by SHA-256 and uses the Android SDK copy of ADB. The Python helper is only for testing. The CLI remains native Rust.

1. Start the real CLI mirror and compare its visible Settings window with an independent ADB screenshot.
2. Middle-click inside the mirror to send Home. Check Android window focus against the resolved launcher package. Compare the new window with a fresh device screenshot and reject a frozen image.
3. Quit through the scrcpy keyboard shortcut and require a clean interactive CLI result. A static fallback fails this check.

The comparison downsamples both frames to 96 × 96 RGB pixels. It allows a mean absolute channel error of 12 out of 255 for scaling and video compression. It rejects low-contrast frames and requires the launcher image to differ from the previous frame by more than the matching error plus 10. Run `python3 apps/cli/tests/android_mirror.py` with Pillow installed to test the comparison offline. The live check depends on the preceding Rust test leaving Settings open. It verifies one navigation action and keyboard quit on the two emulators. Physical devices, arbitrary app gestures and desktop platforms outside Linux are outside this check.

Evidence stays in a temporary directory. The workflow uploads no screenshots, UI XML or logcat data. The test fails if the selected emulator is missing. The ordinary `cargo test --workspace --locked` command skips the live test and runs the offline suite, including the simulated-tool tests for timeouts, cancellation, quota limits, ambiguous targets and cleanup failures.
