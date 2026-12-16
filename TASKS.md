# v0.1 implementation record

See [verification](VERIFICATION.md) for the measured scope.

- [x] Select Worldspindle for the repository and retain the three required internal Cargo names, inspect environment/toolchain, and lock dependency + YAML crate choice (`yaml_serde` / `serde-saphyr` / `yaml-rust2`; no `serde_yaml` or `serde_yml`).
- [x] Initialize minimal 3-crate Cargo workspace (`sim-spec`, `sim-core`, `sim-cli`), CI workflow, README, contribution, and security docs.
- [x] Implement typed IDs, SWS two-pass parser (JSON Schema Draft 2020-12 envelope -> static typed variable resolution -> semantic validator), and validation negative tests.
- [x] Implement `Adapter` trait (`describe`, `probe_capabilities`, `provision`, `execute`, `observe`, `teardown`), actor/resource registry, sequential scheduler with `expect_outcome`, monotonic timeouts/cancellation, and reverse-dependency cleanup with failure persistence.
- [x] Implement SQLite append-only event journal (`rusqlite`), JSONL export, and monotonic sequence cursor (`wait_for`).
- [x] Implement synthetic adapters: `synthetic-cashier`, `payment-sandbox` (atomic idempotency + `capture_then_drop_response` fault), and `synthetic-printer` (preserving raw bytes + structured receipt view).
- [x] Implement `assert` evaluation over both `journal` and `resource:<id>` (`Adapter::observe()`) with `equals`, `count_equals`, and `sum_equals`, plus JSON report writer with SHA-256 artifact hashes and provenance.
- [x] Implement `sim-cli` (`validate`, `run`) and wire up `examples/restaurant/` (`world.yaml`, `payment_recovery.yaml`, `payment_duplicate_negative.yaml`).
- [x] Add negative regression tests: duplicate capture with distinct retry key, invalid config/references, unexpected error outcome, timeout, cancellation, partial provisioning, and cleanup failure.
- [x] Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace`; document actual results and limitations.

- [ ] Before publishing crates, recheck availability, confirm public package names, licensing and ownership.
