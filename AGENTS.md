# Agent instructions

Read `HANDOFF.md` and all specifications before coding.
- Implement the smallest runnable vertical slice first (3-crate cap for v0.1: `sim-spec`, `sim-core`, `sim-cli`). Avoid speculative crates, broad refactors, and UI work until v0.1 acceptance passes.
- Preserve native Rust, local-first design, and clean adapter boundaries.
- Before building unfamiliar protocol or runtime plumbing (v0.2+), search GitHub for maintained open-source implementations to reuse where licenses fit.
- Prefer maintained dependencies; verify licenses and advisories. Never use `serde_yaml` or `serde_yml`.
- Never invent execution evidence, hide failures, or claim a test passed without running it. State assumptions and uncertainties explicitly.
- Use typed errors, bounded execution, explicit resource ownership, reverse-dependency cleanup, and cancellation. No arbitrary shell in the scenario language. Never connect to production or live payment services.
- Write negative tests for every critical invariant.
- Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` when available; report actual results and blockers.
- Record material architectural changes in `docs/adr/`. Do not publish or push without user authorization.
