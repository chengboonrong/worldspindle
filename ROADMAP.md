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
