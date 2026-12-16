# Technical design (condensed handoff)

Rust edition 2024, Tokio, Serde, maintained YAML parser, JSON Schema Draft 2020-12 validator, `clap`, `thiserror`, `tracing`, SQLite (`rusqlite`), SHA-256. Pin verified dependencies and audit licenses.

- **YAML parser policy**: Do NOT use `serde_yaml` (archived/unmaintained) or `serde_yml` (deprecated; `<=0.0.12` affected by `RUSTSEC-2025-0068`). Evaluate maintained alternatives (`yaml_serde`, `serde-saphyr`, or `yaml-rust2`). Note that validating YAML via `serde_json::Value` drops YAML line/column spans unless tracked separately; include field-path diagnostics in validation errors.
- **UI framework**: `egui` vs. `Slint` pending v0.6 benchmark; `wgpu` where appropriate. Permissive `MIT OR Apache-2.0` is not a hard constraint for the desktop app, so evaluate both on 60 FPS texture streaming, layout ergonomics, and maintenance cost (documenting Slint's GPLv3 / royalty-free licensing trade-off in an ADR if chosen).

## Workspace layout
- **v0.1 cap (3 crates max, no empty speculative crates)**:
  - `crates/sim-spec`: typed IDs, SWS YAML/JSON Schema parser, static variable resolution, semantic validator.
  - `crates/sim-core`: adapter traits, sequential runner, timeout/cancellation, SQLite event journal, synthetic adapters (`synthetic-cashier`, `payment-sandbox`, `synthetic-printer`), assertions, and JSON report writer.
  - `apps/cli` (`sim-cli`): `validate` and `run` commands.
- **v0.2+ expansion (add only when needed)**: `sim-protocol`, `sim-adapter`, `sim-storage`, `sim-report`, `apps/daemon`, `apps/desktop`, `apps/mcp`, and separate adapter crates (`android`, `apple`, `escpos`, `http-mock`, `network`).
- Supporting dirs: `schemas/`, `examples/restaurant/`, `tests/`, `docs/adr/`.

## Contracts
Typed `WorldId`, `RunId`, `ActorId`, `ResourceId`, `CommandId`, `EventId`.
Core `Adapter` lifecycle: `describe`, `probe_capabilities`, `provision`, `execute`, `observe`, `teardown`.
- `execute` returns a structured outcome (`Ok`, `OutcomeUnknown`, `Timeout`, `Cancelled`, `Unsupported`, `PermissionDenied`, `RuntimeUnavailable`, `Error`), separating transport/communication status from resource business state.
- `observe` returns a typed, read-only state snapshot directly from the backing resource (e.g., payment ledger transactions, printer raw receipt records), independent of actor claims and event logs.
- Later specialized traits: device control, display, input, UI inspection, faults, snapshots, and event sources. No stable Rust dynamic ABI assumption; subprocess protocol later.

## Execution
World validates without mutation, provisions with ownership leases, runs, and cleans up in reverse dependency order even on partial failure. Persist cleanup failures; quarantine unsafe resources.
- **v0.1**: Single-actor sequential scheduler, explicit per-step timeouts and cancellation, explicit `expect_outcome` handling on `action` steps. Never retry non-idempotent operations automatically. Separate command acknowledgement, completion, and business validation.
- **v0.4+**: Bounded actor queues, serialized mutations per actor, parallel step execution, barriers, and explicit parallel failure policies.

## Events, clock, and determinism
- **Journal**: SQLite authoritative append-only logical journal with JSONL export. v0.1 uses direct durable ingestion with monotonic `sequence` cursors; defer at-least-once pub/sub subscription fan-out and deduplication until daemon/multi-actor milestones.
- Run `sequence` is observation order, not causal truth. Event fields: `schema_version`, `event_id`, `run_id`, `world_id`, `sequence`, `actor_id`, `type`, `occurred_at`, `observed_at`, `monotonic_offset_ns`, `correlation_id`, `causation_id`, `provenance`, `payload`.
- Separate simulation state, observed state, and expected state.
- **Clock**: Real monotonic clock (`clock: monotonic`) for all v0.1 deadlines and offsets. Virtual time (`clock: virtual`) is deferred until a deterministic clock-advance protocol is specified.
- **Seed determinism**: `world.seed` deterministically seeds synthetic fault RNG and synthetic domain IDs (e.g., generated transaction/receipt IDs when not explicitly provided). Wall-clock timestamps (`occurred_at`, `observed_at`) and `RunId` remain non-deterministic metadata and must be excluded from deterministic golden-file comparisons.

## Runtime integration and OSS reuse (v0.2+)
Search and reuse proven open-source plumbing where licenses permit rather than building from scratch:
- **Android (v0.2)**: SDK discovery, AVD, ADB, UIAutomator, `logcat`; evaluate `scrcpy` (Apache-2.0) server/protocol for low-latency H.264 display streaming and input injection with screenshot fallback.
- **Network/HTTP faults (v0.3–v0.4)**: Scoped proxy/fault injection; evaluate `Toxiproxy` (MIT) or an equivalent Rust TCP fault proxy. Scoped proxy only affects routed traffic; TLS pinning and direct-connection limitations must be explicit.
- **Apple (v0.5)**: `simctl`, XCTest-compatible automation (evaluate `idb` / `WebDriverAgent`), screenshot/`recordVideo`; external Simulator window acceptable fallback. **Known constraint**: CoreSimulator shares the macOS host network stack (no per-simulator network namespace like Android), so per-actor scoped network faults on iOS require app-level proxy configuration or endpoint overrides and must declare capability limits accurately.
- Probe capabilities; never assume private API access. Semantic selectors preferred; ambiguous matches fail; coordinate fallback explicit. Display latest frame only, mapping pointer coordinates through scale/rotation/letterboxing.

## Resources and faults
- **Payment sandbox**: Atomic idempotency—same key + payload returns original transaction; conflicting payload returns an explicit error. Transaction state is separate from communication status. Support `capture_then_drop_response` fault; persist fault activation and verified restoration.
- **Printer**: Preserve raw ESC/POS bytes and document supported subset; synthetic in-memory/file-backed printer in v0.1, TCP ESC/POS in v0.3.

## Evidence and security
Reports include manifest, event journal reference, assertions, independent observations, faults, cleanup status, and SHA-256 artifact hashes. No fabricated evidence. Local IPC OS permissions, endpoint allowlists, path traversal prevention, quotas, secret redaction, no arbitrary shell evaluation, and no live payments. Subprocess alone is not a sandbox.
