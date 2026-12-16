# v0.1 verification · 16 December 2026

A clean copy of the three-crate workspace was built on Linux x86-64 with Rust and Cargo 1.100.1. The original three example files were compared byte for byte with the uploaded handoff. Run artifacts and build logs are excluded from version control.

## Reproduction and results

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `cargo test --workspace` | 15 passed, 0 failed, 0 ignored. Five validation tests, nine engine tests and one end-to-end CLI test |
| `cargo build --locked --workspace` | Passed |
| `target/debug/sim-cli validate examples/restaurant/world.yaml` | VALID, both scenarios listed |
| `target/debug/sim-cli run examples/restaurant/world.yaml --scenario payment_recovery --out evidence` | PASS, exit 0 |
| `target/debug/sim-cli run examples/restaurant/world.yaml --scenario payment_duplicate_negative --out evidence` | Expected FAIL, exit 1 |

The recovery report records an unknown initial outcome and a successful retry. The original transaction was reconciled, one capture totaled 2450 minor units and the single receipt matched the raw 31-byte file. The negative report records two captures totaling 4900. Its count assertion expected one and observed two.

An independent check used Python's standard library to run SQLite integrity checks, compare the 41 and 27 event rows to their JSONL exports, verify all seven artifact digests and both sets of input hashes, and compare cleanup and fault records against both reports. Both runs restored the fault and released cashier, printer and payment in that order.

A separate temporary scenario waited for an absent event with the payment fault active. Sending SIGINT to the built CLI during that wait yielded CANCELLED, exit 2, verified automatic restoration and three cleanup records. A unit test also exercises this through the engine cancellation channel.

## Checks and limitations

Cargo-deny 0.22.3 passed advisories, bans, licenses and sources. The Git clone of the RustSec database failed TLS verification. The check used a downloaded [RustSec main branch archive](https://github.com/RustSec/advisory-db) in a temporary local database with offline mode. The archive's SHA-256 was `5e67cab736df6ab39e8161d289687cb7ebe031aef3ac95fed7ee74396585b2f9`. For a fresh online check run `cargo deny --locked check` with a working Git trust store.

The local run covered Linux. The GitHub workflow is a disabled template under `docs/ci/` and has not run on a hosted runner. No macOS, Windows, real payment, Android, iOS or peripheral tests were performed. Cancellation is cooperative around synchronous I/O. The examples exercise a fixed-count fault and a two-decimal receipt. Other monetary formats and random fault schedules are outside this slice.

## Changes and next milestone

- `crates/sim-spec` and `schemas/` implement the bounded package loader, draft schemas, variable resolution, typed validation and negative tests.
- `crates/sim-core` implements the registry, adapters, scheduler, journal, observations, cleanup, reports and failure tests.
- `apps/cli` exposes validate and run and tests the unchanged examples through the executable.
- Workspace manifests, dependency lock and policy, CI, ADR, README, contribution and security notes accompany the original specifications.

The next technical milestone is Android capability discovery and a minimal real-device-runtime smoke test per ROADMAP.md. Cargo registry publication and licensing remain undecided.
