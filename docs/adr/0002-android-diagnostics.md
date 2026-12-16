# ADR 0002 · Android tool integration

Accepted for the v0.2 preview on 16 December 2026.

## Context

The engine needs a way to inspect an Android emulator and verify which host tools are usable. The existing synchronous adapter lifecycle only supports deterministic in-process actions. A slow device operation inside that lifecycle would block cancellation.

## Decision

Add an async Android module to sim-core and a separate CLI command group. Keep SWS and the three existing crates intact. Reuse the host's [ADB CLI](https://developer.android.com/tools/adb) and [scrcpy](https://github.com/Genymobile/scrcpy) under its Apache-2.0 license. We also reviewed [adb_client](https://github.com/cocool97/adb_client), an MIT-licensed Rust client. Using installed executables lets scrcpy and the runner share an ADB toolchain and avoids maintaining a second transport implementation. No SDKs, server binaries or app packages are distributed.

Use fixed argument lists, an explicit validated target, bounded subprocess output and monotonic Tokio timeouts. Validate a maximum 16 MiB PNG with a 64 MiB decoded output limit and a maximum 4 MiB XML hierarchy with DTDs disabled and a 50,000-node budget. Limit process-specific logs to 1 MiB. Keep all Android evidence out of Git. The normal synthetic runner never invokes host tools.

## Consequences

The CLI can inspect an existing test runtime while the device lifecycle remains separate from SWS. An empty inventory, successful tool launch or captured screenshot cannot establish a mobile scenario pass. Before integrating an Android actor, add live phone and tablet AVD checks, lifecycle leases, asynchronous event production, and a defined policy for redacting device data.
