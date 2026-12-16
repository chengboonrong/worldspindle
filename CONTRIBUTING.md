# Contributing

Start with README.md, AGENTS.md and the v0.1 acceptance criteria. Use stable Rust with rustfmt and Clippy, and keep Cargo.lock in review. Run the commands in the README from the workspace root. The CLI integration test runs both original examples. A duplicate payment must produce exit 1.

Keep domain logic in adapters. Add success and failure tests for every changed invariant, including cleanup and evidence. Record architectural decisions in docs/adr. Before extending a runtime or protocol, review maintained implementations and their licenses. Keep generated run artifacts out of commits. Cargo registry publishing is disabled.
