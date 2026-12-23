# Roadmap

- **v0.1**: Single-actor headless synthetic world (`cashier` + `payment` + `printer`), SQLite journal, `capture_then_drop_response` fault + idempotent reconciliation, `resource:*` and `journal` assertions, JSON report, and CLI (`validate`, `run`).
- **v0.2**: Real Android phone/tablet integration via ADB, UIAutomator, `logcat`, and `scrcpy`-backed display/input (with screenshot fallback).
- **v0.3**: Real TCP ESC/POS virtual printer, HTTP mocks, and scoped TCP/HTTP fault proxy (evaluating `Toxiproxy` reuse).
- **v0.4**: Multi-actor parallel scheduler, barriers, and multi-device fault/recovery workflows.
- **v0.5**: Apple iOS/iPadOS CoreSimulator runtime with explicit capability reporting for host-network fault limitations.
- **v0.6**: Native desktop workspace (`egui` or `Slint` after benchmark).
- **v0.7**: Local daemon and MCP server sharing the same engine.
- **v0.8**: Subprocess adapter SDK and conformance suite.
- **v1.0**: Stable SWS specification and compatibility guarantees.

Advance only after milestone acceptance passes; no schedule committed.

**First MVP (owner, 18 December 2026):** launch and connect Android emulators and iOS simulators on a macOS Apple Silicon host, and run end-to-end scenarios against the user's own app builds. This comes before the rest of v0.4 and pulls the v0.5 simulator work forward. The first slice is in [ADR 0006](docs/adr/0006-app-actors.md).

**MVP scope (owner, 23 December 2026):** what happens to an order when two people and a bad network meet, checked in the app's own backend. The scope, first demo and exit checks are in [docs/MVP.md](docs/MVP.md).

## Research (unscheduled)

- **AWS Emulator as a cloud backend** ([aws/aws-emulator](https://github.com/aws/aws-emulator)): decide whether worlds may include emulated AWS services, such as an order queue or receipt storage behind the cashier, under the same evidence, fault and offline rules as other resources. The likely home is the v0.8 subprocess adapter SDK.
  - Known on 18 December 2026 (v1.0.1312): CC0-1.0, with Apache-2.0 code under `vendor/`. It serves HTTPS on `127.0.0.1:9297` with a self-signed certificate. Telemetry to AWS is on by default and can be turned off by flag, environment variable, config file or the embedded API. Source and embedded builds are Linux-only, with Docker on macOS and Windows, and need about 100 GB of `target/`. Each release publishes per-service fidelity scores. The project accepts no pull requests.
  - Open questions: subprocess, container or embedded mode; forcing telemetry off and proving no network egress; TLS trust for actors; per-run isolation, reset and state snapshots for independent observation; which services a restaurant world needs and their fidelity scores; whether a proxy in front of TLS can still scope faults to one link; pinning a release in `run.lock.json`; startup time and footprint on the reference host.
  - Exit: an ADR that adopts, defers or rejects it. If adopted, a fixture world whose recovery scenario passes with telemetry off and no network access.
