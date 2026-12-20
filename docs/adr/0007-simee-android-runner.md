# ADR 0007 · Simee as an Android runner

## Context
The SDK emulator does not boot on the reference host (macOS 27.3, Apple Silicon), so Android app actors from [ADR 0006](0006-app-actors.md) could not run there. [Simee](https://github.com/auto-mobile-oss/simee) (Apache-2.0, 0.5.1) ships its own Android emulator, `emu`, on Hypervisor.framework. `emu` keeps the stock console and ADB bridge, so `adb` drives it unchanged. On 20 December 2026 on the reference host (M1 Max, under heavy load from other jobs), `simee` 0.5.1 from Homebrew did the following by hand:
- It booted a new API 36.1 AVD to `sys.boot_completed=1`: 19 s cold, 21 s warm.
- `simee clone` copied that AVD in 0.2 s, and the copy booted in 4.8 s.
- Worldspindle's ADB steps (install, `am start -W`, UIAutomator dump) passed unchanged on the copy.
- `adb emu avd name` returned the copy's name.
- `simee shutdown` and `simee delete` left no `emu` process, no ADB serial and no AVD directory.

## Decision
An `android-app` actor takes an optional `runner`: `sdk`, the default and ADR 0006's behaviour, or `simee`.
- With `simee`, `avd` names a golden AVD that has booted at least once under Simee. Each run clones it as `worldspindle-<run>-<actor>`, tagged `--created-by worldspindle`. The run boots the clone with `simee boot` and finds its serial by asking each ADB emulator serial for `emu avd name`. Exactly one must match. Everything after the boot is the same ADB path as `sdk`.
- Teardown runs `simee shutdown` and checks that ADB no longer lists the serial. It then runs `simee delete` and checks that Simee no longer lists the clone. A failed step quarantines the device and fails the run, as in ADR 0006. The golden never changes, so this gives the same guarantee as `-read-only`.
- Worldspindle runs the `simee` CLI as a child process with bounded time and output. It links no Simee crate. Simee changes fast, loads Apple private frameworks for iOS and needs a hypervisor entitlement, so a process boundary keeps all of that out of this build. Simee is not vendored or redistributed.
- iOS stays on `simctl` and idb.

## Consequences
- Android app actors run on hosts where the SDK emulator fails. The cost is an installed `simee` and a golden AVD prepared once.
- Simee has one maintainer and churns quickly. `sdk` stays the default and stays supported, so dropping Simee only means changing a world's `runner`.
- Its gfxstream renderer sits on top of Android SDK emulator libraries under SDK terms. This matters to anyone redistributing Simee, not to Worldspindle, which only runs a CLI the user installed.
