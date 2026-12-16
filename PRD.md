# Product requirements (condensed handoff)

This platform (working name SimStudio, pending rename) is a generic, native desktop and headless system simulation platform, not a new mobile OS emulator. Users are mobile developers, QA engineers, enterprise/POS teams, and coding agents. Primary value: coordinated multi-actor workflows, fault injection, and independent business-outcome verification rather than isolated UI tests.

## Scope
- Rust core; native desktop on macOS, Windows, and Linux; no browser, Electron, Tauri, or webviews. CLI and eventual MCP share the same engine.
- Android AVD on supported hosts; iOS/iPadOS CoreSimulator on macOS only, using simulator-compatible builds. Reuse existing runtimes and proven open-source device/proxy tooling rather than rewriting them.
- Profiles: compact/standard/large phones, small/large tablets, landscape POS, and custom Android resolution/density; Apple-defined profiles. Foldables, physical devices, and remote workers later.
- Worlds contain actors, resources, applications, fixtures, capabilities, and scenarios. Lifecycle: validate, provision, run, cancel, clean up. Multiple distinct app roles, event synchronization, bounded parallelism, semantic selectors, screen capture, logs, and reports.
- Virtual ESC/POS TCP printer, sandbox payment, HTTP mocks; scoped network and service faults. Verify actual outcomes from observable sources; distinguish synthetic, protocol, and real-runtime fidelity.
- Native workspace: device grid, actor inspector, timeline, fault controls, evidence, and assertion results. Adaptive rendering; headless operation independent of UI.
- Portable versioned YAML packages and JSON schemas; lock runtime identifiers, artifact hashes, and adapter versions. No unauthorized redistribution of SDKs or binaries.

## Flagship scenarios by milestone (illustrative reference domain)
- **v0.1 single-actor synthetic slice**: Synthetic `cashier` requests payment (`2450` MYR minor units), payment sandbox commits capture but a fault drops the response (`outcome_unknown`), cashier retries with the same idempotency key, payment reconciles without double-charge, and one receipt prints. Verify independently from sandbox and printer observations: exactly one capture (`2450`), exactly one receipt, and clean teardown. Include a negative regression where a distinct retry key causes a duplicate capture and fails.
- **v0.4 multi-actor flagship**: Customer orders, cashier accepts, kitchen prepares, payment commits but response is lost, cashier retries with same key, reconciles, order completes, and one receipt prints.

## Priorities
v0.1 single-actor synthetic headless proof; v0.2 Android integration; v0.3 TCP ESC/POS and HTTP mocks; v0.4 multi-actor fault/recovery; v0.5 Apple runtime; v0.6 native desktop; v0.7 daemon/MCP; v0.8 adapter SDK; v1.0 stable specs. No custom CPU emulation, distributed cloud, advanced Bluetooth, or full-world snapshots in MVP.

## Proposed targets (not measured)
Four concurrent devices on 32 GB Apple Silicon reference host; desktop startup <=2s, idle shell <=150 MB excluding runtimes, focused display up to 60 FPS, event throughput 1000/s, cancellation acknowledgement <=1s. No mandatory cloud dependencies. First reference run within 15 minutes after prerequisites.
