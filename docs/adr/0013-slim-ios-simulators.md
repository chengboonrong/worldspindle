# ADR 0013 · Slim iOS simulators

## Context
An iOS simulator is not a virtual machine: its processes, the app included, share the Mac's kernel. Most of its memory goes to the background services it starts, such as Siri, News, Health, Home, iCloud, widgets and Screen Time. On the reference host a simulator with the 25 MB Greeter app used about 2.4 GB in 255 to 278 processes. The owner wants several devices at once on an 8 or 16 GB laptop.

`simctl boot --disabledJob` should help but does nothing on iOS 27.0: the flagged services still run. CoreSimulator writes the flag's list to one path and the runtime's `launchd_sim` reads another, `/private/var/tmp/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist`. A list written there before boot does work. [Simee](https://github.com/auto-mobile-oss/simee) (Apache-2.0) and [SimSlim](https://github.com/MobAI-App/simslim) (MIT) slim simulators through the same file.

## Decision
An `ios-app` actor takes an optional `services`: `full`, the default and today's behaviour, or `slim`. With `slim`, the runner writes that file after it creates the simulator and before it boots it.

- **A deny-list, not an allow-list.** A run may use any iOS runtime, and each one adds and renames services. Whatever a list omits, an allow-list turns off. That is the dangerous side: turning off a needed service does not fail, it hangs. Without `nanoregistryd`, `simctl install` and `launch` never return; without `appprotectiond`, `install` hung; without `sleepd`, SpringBoard spins. With a deny-list a service the runner has never heard of keeps running and costs only memory.
- **What is on it.** 102 services, each seen running in a full iOS 27.0 simulator: Siri and on-device intelligence, Spotlight, widgets and wallpaper, Health, Home and Apple Watch, Apple's own apps, Apple Account, iCloud, Wallet and the stores, push, calls and nearby devices, Screen Time and diagnostics. Services that start only on demand and were not seen stay off the list, because turning them off saves nothing until something needs them.
- **What stays on.** Everything the driver uses, and what business apps commonly need: accessibility, keyboard, networking and TLS trust, keychain, permission prompts, location, contacts, calendar, local notifications, photos, WebKit, web sign-in, pasteboard, share sheet, universal links (`swcd`), background tasks (`dasd`) and logging. A more aggressive list reached about 450 MB on this host. This one trades part of that for services apps ask for.
- **No silent hang and no silent full boot.** Every `simctl` and idb call already has a deadline, so a service missing on some future runtime ends in a typed error, and boot errors name `services: slim`. After the boot the runner asks the simulator which services are off (`launchctl print-disabled`). If any on the list are not, the boot fails, because the runtime ignored the file.
- **Only its own simulators.** The file path uses the UDID that `simctl create` just returned, and the runner refuses to overwrite an existing file. If it cannot write the file, the run fails before the boot. Teardown removes the file, because CoreSimulator deletes the simulator but keeps that folder.
- **Evidence.** The actor's runtime record, in the report, the lock and the journal, gets `services: slim` and `services_off`, the number of services the simulator reports off. A full run has neither field.
- The plist is written by hand. It is a flat list of fixed labels, so it needs no new dependency.

We did not call `simee boot --profile slim`. It works, but it would make an extra tool a requirement for iOS and leave the choice of services to it.

## Consequences
- On the reference host one slim simulator used about 0.84 GB instead of 2.4 GB, and two at once 1.6 GB instead of 4.3 to 5.2 GB. CoreSimulator's own helper processes add 0.2 to 0.4 GB, against 0.4 to 1.0 GB in full mode ([VERIFICATION.md](../../VERIFICATION.md)). No 8 or 16 GB machine was tried.
- Memory still grows with what the app opens. After web views, the photo picker and the share sheet had been used, one slim simulator stood at 1.2 GB and a full one at 3.2 GB.
- Slim is not a full iPhone. Remote push, StoreKit, Sign in with Apple, iCloud, Siri and App Intents, widgets, Live Activities, HealthKit, CallKit and Spotlight indexing belong to `full`. An app that uses one of them may see errors or calls that never answer.
- A passing slim run says nothing about those features, so keep at least one full run in a release check.
- The file's path and format are not documented by Apple. A runtime that stops reading it fails the boot with an error, and `full` still works.
