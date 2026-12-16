# Decisions and open questions

## Accepted direction
- Generic, domain-agnostic Rust-native core, world-first modeling, reuse existing mobile runtimes, local-first execution, engine independent of UI, explicit evidence/fidelity separation.
- v0.1 scope locked to single-actor headless synthetic slice (`cashier` + `payment` + `printer`), 3 crates max (`sim-spec`, `sim-core`, `sim-cli`), and `clock: monotonic`.
- Two-pass SWS validation: structural JSON Schema Draft 2020-12 on the raw envelope, then static whole-value variable substitution followed by typed primitive/semantic validation.
- Reuse proven open-source plumbing in v0.2+ where licenses permit (`scrcpy` for Android display/input, `Toxiproxy` or equivalent for TCP faults, `idb` for iOS automation) instead of rebuilding protocols from scratch.

- Use **Worldspindle** for the GitHub repository. The three internal package names stay unchanged and Cargo registry publication stays disabled.

## Proposed / pending verification
- **YAML crate selection (resolved in [ADR 0001](docs/adr/0001-synthetic-runner.md))**: Exclude archived `serde_yaml` and deprecated `serde_yml` (`RUSTSEC-2025-0068`). Benchmark/select among `yaml_serde`, `serde-saphyr`, or `yaml-rust2` in Task 1.
- **License**: `MIT OR Apache-2.0` proposed for the core engine; permissive dual-licensing is **not** a hard requirement for the future desktop UI.
- **UI framework (v0.6)**: `egui` vs. `Slint` pending small benchmark (60 FPS texture upload + layout ergonomics). Slint's GPLv3 / royalty-free licensing trade-off is acceptable to evaluate alongside `egui`.
- **Other open items**: Apple embedded live display and automation, iOS per-actor network fault strategy (given macOS host network sharing), dependency version pins, full JSON Schema files, CI runtime availability, benchmarks, and governance.

Resolve open items with small experiments; do not block synthetic v0.1 on mobile or UI integration. Record material architectural decisions in `docs/adr/`.
