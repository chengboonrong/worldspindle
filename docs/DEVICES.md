# App actors on emulators and simulators

Worldspindle can boot an Android emulator or an iOS simulator, install your app, drive its UI from a scenario, and check the result against the device's own accessibility tree. See [ADR 0006](adr/0006-app-actors.md) for the design.

## Host setup (macOS on Apple Silicon)

**Android.** Install the Android SDK with the emulator, platform tools, build tools 35.0.0 and platform 35, and set `ANDROID_HOME`. Create an AVD once. The runner boots it read-only, so runs never change it.

```sh
export ANDROID_HOME="$HOME/Library/Android/sdk"
"$ANDROID_HOME/cmdline-tools/latest/bin/avdmanager" create avd -n worldspindle_phone \
  -k "system-images;android-36.1;google_apis_playstore;arm64-v8a" -d pixel_7
```

Any installed system image works. Check that `emulator -avd worldspindle_phone` boots from your terminal first. A process that cannot use the hypervisor fails with `hvf is not enabled` or `mprotect failed: Permission denied`.

**iOS.** Install Xcode with an iOS simulator runtime, then idb:

```sh
brew tap facebook/fb && brew install facebook/fb/idb-companion
uv tool install fb-idb   # or: pipx install fb-idb
```

`idb` and `idb_companion` must be on `PATH`. The runner creates a fresh simulator for each run, sets an English locale and a US keyboard, and deletes the simulator and its idb companion afterwards.

## Slim iOS simulators

A full simulator starts well over 200 processes, and most serve features your app never touches. Set `services: slim` in the iOS actor's `config` to leave 102 of its services off:

```yaml
config:
  device_type: com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro
  app: apps/MyApp.app
  bundle_id: com.example.app
  services: slim   # default: full
```

Memory on an M1 Max with macOS 27.3, showing Greeter on iPhone 18 Pro, iOS 27.0:

| Running at once | `slim` | `full` |
| --- | --- | --- |
| One simulator | 0.84 GB, about 100 processes | 2.4 to 2.5 GB, 255 to 278 processes |
| Two simulators | 1.6 GB | 4.3 to 5.2 GB |
| CoreSimulator's own helpers, one / two simulators | 0.2 / 0.4 GB | 0.4 / 0.7 to 1.0 GB |

Memory grows as the app opens web views, the photo picker or the share sheet: one slim simulator reached 1.2 GB that way, and a full one 3.2 GB.

These worked in slim mode on iOS 27.0: taps, typing, scrolling, screenshots, app logs, permission prompts, keychain, pasteboard, HTTPS with a root certificate added through `simctl keychain`, web views, web sign-in (`ASWebAuthenticationSession`), location updates, contacts, calendar, local notifications, `simctl push`, the photo picker and the share sheet. The photo picker opens, but idb does not see inside it in either mode.

Use `full`, the default, for an app that needs remote push from Apple's servers, StoreKit, Sign in with Apple, iCloud or CloudKit, Siri, Shortcuts or App Intents, widgets or Live Activities, HealthKit, HomeKit, CallKit, Wallet or Spotlight. In slim mode those calls can fail or never answer. Keep one `full` run in your release checks.

The report and `run.lock.json` record `services: slim` and the number of services off (`services_off`) under the actor's runtime. A boot error in slim mode ends with `(services: slim)`; try `full` first when you see one. See [ADR 0013](adr/0013-slim-ios-simulators.md).

## Android through Simee

The SDK runner is the default. To use [Simee](https://github.com/auto-mobile-oss/simee), keep the SDK platform tools for `adb`. Install Simee and prepare a golden AVD once.

```sh
brew install kaeawc/tap/simee
simee create ws_simee_golden --system-image "system-images;android-36.1;google_apis_playstore;arm64-v8a"
sed -i '' 's/^hw.ramSize=.*/hw.ramSize=1536/' ~/.android/avd/ws_simee_golden.avd/config.ini
simee boot ws_simee_golden
adb shell pm path com.google.android.gms   # repeat until it prints package:/data/app/...
simee shutdown ws_simee_golden
```

- **Memory.** Simee gives a new AVD 2,048 MB. 1,536 MB saves about 0.5 GB of the Mac's memory for each device and runs the Greeter tests just as fast. Don't go to 1,024 MB with a Google Play image: Android then keeps stopping the keyboard, and `type_text` takes 23 to 25 seconds. Edit the size before the first boot, or shut the AVD down first.
- **Play services.** On its first boot with internet access, a Google Play image updates Google Play services. Wait for that before you shut the golden down. Otherwise every clone repeats the update, often in the middle of a test, where it can restart the keyboard. The path starts with `/data/app` once the update is in; it took about a minute here. Skip this step for an image without Google Play. If other devices are connected, add `-s <serial>` to `adb`.

Set `runner: simee` and `avd: ws_simee_golden` in the Android actor's `config`. See the [Greeter world](../examples/greeter/world-android-simee.yaml).

Use any installed image; `--install` downloads a missing one. Don't install your app on the golden: every clone inherits it, and a build signed with another key then fails `adb install` with `INSTALL_FAILED_UPDATE_INCOMPATIBLE`.

Each run boots a fresh clone. The golden stays unchanged. Teardown shuts down the clone and checks that its serial is gone from ADB. It then deletes the clone and checks that Simee no longer lists it. A cleanup failure quarantines the device and fails the run. Simee clones boot on console ports 5618 to 5680, and SDK emulators on 5554 to 5616, so the two runners never pick the same port. Set `SIMEE_EMU_PORTS` yourself to override Simee's range; keep it clear of 5554 to 5616.

## Run the example

The fixture apps build from source into `examples/greeter/apps/`, which Git ignores:

```sh
examples/greeter/app-src/android/build.sh examples/greeter/apps/greeter.apk
examples/greeter/app-src/ios/build.sh examples/greeter/apps/Greeter.app

cargo run --locked -p sim-cli -- run examples/greeter/world-ios.yaml --scenario greet
cargo run --locked -p sim-cli -- run examples/greeter/world-android.yaml --scenario greet
cargo run --locked -p sim-cli -- run examples/greeter/world-both.yaml --scenario greet_both
```

`greet` passes. `greet_wrong_name_negative` fails on purpose and exits 1. The same scenario file runs on both platforms because both worlds name their actor `phone`.

The orders worlds also check the backend ([guide](BACKEND.md)). Send posts an order to `backend.py`, which accepts it at once and stores it a second later:

```sh
export GREETER_TOKEN=any-local-token
python3 examples/greeter/backend.py &
cargo run --locked -p sim-cli -- run examples/greeter/world-orders-ios.yaml --all
```

`order` passes. In `order_lost_negative` the screen says `Order received` but the backend has lost the order, so the run fails on purpose. Use `world-orders-android.yaml` for Android, and restart the backend before each run, because it keeps earlier orders.

## Test your own app

Copy a world, point it at your build, and write steps against your app's identifiers:

```yaml
actors:
  phone:
    adapter: android-app
    config: {avd: worldspindle_phone, apk: apps/my-app.apk, package: com.example.app}
  tablet:
    adapter: ios-app
    config:
      device_type: com.apple.CoreSimulator.SimDeviceType.iPad-Air-13-inch-M3
      app: apps/MyApp.app          # a simulator build
      bundle_id: com.example.app
      # runtime: com.apple.CoreSimulator.SimRuntime.iOS-27-0  (newest if absent)
      # services: slim             (fewer background services, less memory)
      # boot_timeout_ms: 180000
```

- `launch_app` starts the app fresh.
- In the [scroll example](../examples/greeter/scenarios/scroll.yaml), `scroll_to` travels down through the content to row 40 and `swipe` moves the finger down to return toward the top.
- `press_back` presses Android's back button. The [back example](../examples/greeter/scenarios/back.yaml) runs on the Android worlds only.
- `tap`, `type_text`, `clear_text` and `wait_for_element` take `selector: {id: ...}` or `selector: {text: ...}`. An `id` is an Android resource ID name, such as `login` for `com.example.app:id/login`, or an iOS `accessibilityIdentifier`. A selector waits for exactly one match within `timeout_ms`, and several matches are an error. Selector `text` also matches one line of a multi-line label, or a filled text field's label. `type_text` and `clear_text` pick among text fields only.
- Flutter and React Native keep widget keys out of the accessibility tree. Select by text, or give the widget an identifier (Flutter `Semantics(identifier: ...)`, React Native `testID`).
- `assert` with `source: "ui:<actor>"` and `query: elements` reads the live tree. Rows have `id`, `text`, `label`, `editable`, `enabled` and `frame`.
- Typed text may use letters, digits, space and `_.,@-`. Selector `text` may hold any characters except control characters, such as `Don’t Allow`.

List device types with `xcrun simctl list devicetypes` and runtimes with `xcrun simctl list runtimes`. Use a simulator build of your app (`-sdk iphonesimulator`), not a device build.

## Evidence

Each run directory keeps `<actor>-screen.png`, `<actor>-ui.json` and `<actor>-device.log` from just before teardown. On Android the log is `logcat` for the whole device, cleared once boot completes, at most the last 6,000 lines of each buffer (main, system and crash). On iOS it is `log show` for the app's own process (its `CFBundleExecutable`) since the simulator booted, info and debug levels included. A log that cannot be read, or that exceeds 8 MiB, makes the run an error; the screen and UI files are still kept. `run.lock.json` records the app's SHA-256 and the device runtime. The cleanup record says whether the emulator exited on request, or that the simulator and its companion are gone.

On Android a screen read that times out or returns no tree is repeated, up to three reads in all. A step's `timeout_ms` still bounds it; the final read for the evidence has no step, so on a stalled emulator it can take about 40 seconds. The cleanup record lists the reason for each repeat in `screen_read_retries`, so check it when a run was slow. Taps and typing are never repeated this way.

If the Android keyboard takes more than 2.5 seconds to answer a key, the app handles the key itself, and the keyboard can then type the same letter again (`AAda` for `Ada`). When Android logs that, `type_text` deletes the text, types it once more and checks the field, so an app that reacts to each letter sees it twice. Text with a line break is never typed again, because Enter may already have submitted it. The step's `action.completed` event then has `keyboard_stalled: true`. The step is an error if the keyboard stalls again, or if the field doesn't show the text after what it held before; that includes a field that is gone, that reformats what you type, or that drops the line break.

## Live tests

For Simee, set `WORLDSPINDLE_ANDROID_RUNNER=simee` and `WORLDSPINDLE_AVD=ws_simee_golden`. Set `WORLDSPINDLE_IOS_SERVICES=slim` to run the iOS tests on slim simulators.

```sh
cargo test --locked -p sim-cli --test device_live -- --ignored --nocapture ios_greeter_end_to_end
cargo test --locked -p sim-cli --test device_live -- --ignored --nocapture android_greeter_end_to_end
cargo test --locked -p sim-cli --test device_live -- --ignored --nocapture both_platforms_in_one_world
cargo test --locked -p sim-cli --test device_live -- --ignored --nocapture ios_orders_reach_the_backend
cargo test --locked -p sim-cli --test device_live -- --ignored --nocapture android_orders_reach_the_backend
```

The two orders tests start `backend.py` themselves. Run them one at a time, because it uses the fixed port 18473.

These tests run locally, not in hosted CI. Run them before pushing a change to the device drivers. `WORLDSPINDLE_AVD`, `WORLDSPINDLE_IOS_DEVICE`, `WORLDSPINDLE_BOOT_TIMEOUT_MS` and `WORLDSPINDLE_RUNS_DIR` override the AVD name, the simulator device type and the boot limit, and set where run directories are kept. On a busy host the tests lengthen every scenario `timeout_ms` and the boot limit by the 1-minute load per CPU, between 1 and 4 times and within the loader's limits, and print the factor; `WORLDSPINDLE_TIMEOUT_SCALE` sets it instead.

## Foreground checks on UI reads

The runner checks each snapshot before an action or assertion can use it. If the app has returned to the launcher, the read fails. An assertion expecting zero matches cannot use the launcher as evidence.

- Android checks the root package in the same UIAutomator dump as the elements. The runner samples the resumed activity before the dump and checks it again for a permission controller window. Both samples must identify the same permission activity launched by the tested package. A stable prompt needs one UI dump. If a prompt opens or closes during the dump, or either sample lacks a resumed activity, the runner discards any incomplete read and retries up to twice at 150 ms intervals within the step deadline. An unresolved foreground check is a device error even when the action expects a selector timeout. The same check applies when Android reports the permission controller at launch. An unfamiliar controller or activity dump format can make the check fail.
- iOS checks the Application frame and label in the same idb tree as the elements. An empty display name falls back to the bundle name and then the executable. A system permission prompt can replace the app tree. On iOS 27 the system can report a single space as the Application label. A system prompt must quote the app name in its title and include a recognized permission button. A blank label alone or a prompt with a different app root is rejected. When dismissing a prompt briefly hides the app, the runner retries a foreground mismatch for up to two seconds within the step deadline. A persistent mismatch fails the read.

Neither check guarantees the window will remain unchanged after the snapshot. idb supplies a label and lacks a reliable foreground bundle ID. Two apps with the same label can be indistinguishable. Localized names and unfamiliar system prompt text can prevent confirmation. Prefer permission presets when the prompt itself is outside the test.

If an Android launcher has exited or a Simee clone has disappeared, the runner cannot distinguish a remaining device from another device reusing its serial. It only checks the inventory and can report a cleanup failure for a reused serial.

## System permission dialogs

Prefer setting permissions at launch. The result does not depend on dialog labels, and no dialog appears:

```yaml
action: {actor: phone, operation: launch_app, permissions: {location: allow}}
```

| Permission | iOS (`simctl privacy`) | Android (`pm`) |
| --- | --- | --- |
| `location` | `location` (while in use) | `ACCESS_FINE_LOCATION`, `ACCESS_COARSE_LOCATION` |
| `microphone` | `microphone` | `RECORD_AUDIO` |
| `contacts` | `contacts` | `READ_CONTACTS`, `WRITE_CONTACTS` |
| `calendar` | `calendar` | `READ_CALENDAR`, `WRITE_CALENDAR` |
| `camera` | not settable | `CAMERA` |
| `notifications` | not settable | `POST_NOTIFICATIONS` (API 33 and later) |

On iOS, `allow`, `deny` and `ask` run `simctl privacy grant`, `revoke` and `reset`. On Android, `allow` grants, `deny` revokes and marks the permission user-fixed so the app cannot ask again, and `ask` revokes and clears that flag. Android changes only the names the app declares, so an app asking only for coarse location works, and a name it declares none of fails the launch. It then reads the result back from `dumpsys package`, because `pm grant` succeeds silently for a permission the app does not declare. iOS has no read-back. Only `location` has been run on devices; the other names follow each platform's documented names.

To test the dialog itself, set `ask` and tap its buttons like any element. On both platforms the dialog is in the accessibility tree while it is shown, and the app's own elements are not. Labels seen in testing:

| | iOS 27.0 simulator | Android API 36 (Google APIs) |
| --- | --- | --- |
| Allow | `{text: Allow While Using App}`, `{text: Allow Once}` | `{id: permission_allow_foreground_only_button}`, `{id: permission_allow_one_time_button}` |
| Deny | `{text: "Don’t Allow"}` (typographic apostrophe) | `{text: "Don’t allow"}` |

On Android the deny button's ID changes after a first refusal (`permission_deny_button`, then `permission_deny_and_dont_ask_again_button`), so match its text. Labels depend on the OS version and language. The [dialog scenarios](../examples/greeter/scenarios/) show both platforms.

## Limits

Dialogs other than permission requests have no preset, so tap them by label. Android permissions are set and read for the default user; emulators with several users are untested. `press_back` is Android only; on iOS, tap the app's own back control with a selector. `clear_text` deletes the length the tree shows, so a field that shows less than it holds (a secure field, or text truncated for display) can keep characters. Visibility for `scroll_to` uses the whole screen frame, so an element under the status bar counts as visible. A `swipe` on a partly off-screen element uses its full frame, as `tap` uses its centre. A failed boot does not cancel the other boots of the run; they finish within their own `boot_timeout_ms` and are then shut down. Physical devices are out of scope.

An open keyboard can cover the fields below the focused one. On iOS the runner sees the keyboard's keys and scrolls a covered field into view before it taps, so a field in a scroll view needs nothing extra; a field pinned under the keyboard ends the step with an error. Android's UI dump does not show the keyboard, so there a tap on a covered field lands on the keyboard: close it first with `press_back`, or fill fields from the bottom up. `type_text` types a newline in `text` as Return, for multi-line fields. It ends once the field's text stops changing, or once no text field matches the selector and the remaining fields stop changing, as on a one-time-code page that submits itself on the last digit; check what the app shows next, because the step cannot tell whether the code was accepted. To catch a tap the app ignores, set `expect_change: true` on it (see SWS.md). A debug Flutter build that renders with Impeller (OpenGLES) never draws a frame on Simee's emulator GPU, and `launch_app` then fails with `launch not confirmed`. Turn Impeller off in the test build (`io.flutter.embedding.android.EnableImpeller` set to `false` in the manifest).
