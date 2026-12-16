> Implementation update · 16 December 2026. Start with [README.md](README.md) and [VERIFICATION.md](VERIFICATION.md). The text below records the original design handoff.

# Engineering handoff (working name: SimStudio — rename pending)

Status: design only; no repository, builds, or tests exist yet. All targets are proposed.
Mission: simulate the system, not just the screen. Build generic, open-source Rust-native local infrastructure for testing interconnected mobile workflows across phones, tablets, services, and peripherals.

Read `PRD.md`, `TDD.md`, `SWS.md`, `DECISIONS.md`, `ROADMAP.md`, `TASKS.md`, and `ACCEPTANCE.md` before implementation. Follow `AGENTS.md`.
- Begin with the **v0.1 single-actor headless synthetic proof of concept** (`cashier` + `payment` + `printer`), not UI and not multi-device mobile orchestration.
- Working name **SimStudio** has confirmed collisions (`simstudioai/sim` and `github.com/simstudio`); finalize a new project/crate name before initializing a public repository.
- Inspect the actual environment and existing repository first. Challenge decisions with evidence, record changes in ADRs, and implement in small tested increments. Do not repeat the planning phase or claim unverified results. At each milestone report files changed, commands run, test results, limitations, and next steps.
