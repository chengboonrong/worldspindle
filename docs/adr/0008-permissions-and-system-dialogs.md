# ADR 0008 · Permissions and system dialogs

## Context
App actors from [ADR 0006](0006-app-actors.md) stall when an app asks for a runtime permission, because the system dialog covers the app. Maestro and Detox pre-grant permissions when they launch an app, and Appium can accept alerts automatically. Probes on the reference host (macOS 27.3, Apple Silicon) with the Greeter fixture, which asks for location when Locate is pressed, found:
- iOS simulator: idb `describe-all` lists the location alert's buttons (`Allow Once`, `Allow While Using App`, `Don’t Allow`) and no app elements while it is up. `idb ui tap` on a button dismisses it. `simctl privacy grant`, `revoke` and `reset` gave "allowed" and "denied" without a dialog, and the dialog again. `simctl privacy` cannot set camera or notifications.
- Android API 36 through Simee: the UIAutomator dump lists the permission controller's dialog, and its buttons can be tapped by resource ID. `pm grant` gave "allowed". `pm revoke` alone let the app ask again, unlike iOS `revoke`; revoking and setting the `user-set user-fixed` flags gave "denied" with no dialog, and clearing those flags brought the dialog back. `pm grant` of a permission the app does not declare exited 0 and changed nothing.
- Dialog labels use typographic apostrophes (`Don’t Allow`), outside the selector text alphabet.

## Decision
- `launch_app` takes an optional `permissions` map from `location`, `microphone`, `contacts`, `calendar`, `camera` or `notifications` to `allow`, `deny` or `ask`. It is applied before the launch. iOS actors reject `camera` and `notifications` at load time.
- `deny` means denied without a dialog on both platforms. `ask` resets the permission so the next request shows the dialog.
- iOS runs `simctl privacy` per permission; its exit status is the only check. Android reads `dumpsys package`, runs `pm` only for the platform names the app requests (so coarse-only location works), and reads `dumpsys package` again. A name the app requests none of, or a permission not in the requested state afterwards, fails the launch with outcome `runtime_unavailable`. A requested permission in its default state is left out of the runtime list, so missing there means not granted.
- Dialogs are not a new operation. They are UI in the tree, answered with `tap` and checked with `wait_for_element`.
- Selector `text` is only compared with the tree, never passed to a tool, so it now accepts any characters except control characters, up to 128 bytes. Typed text keeps the shell-safe alphabet.

## Consequences
Scenarios that only need an answer use presets and do not depend on labels. Scenarios that test the dialog name per-platform labels or IDs, so they differ by OS version and language; the example keeps one dialog scenario per platform. Only `location` has been run on devices; the other names map to each platform's documented services and permissions. Dialogs other than permission requests, and permissions outside this list, have no preset.
