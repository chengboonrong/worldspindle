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

# v0.3 lab preview · 19 December 2026

Run locally on macOS 27.3 arm64 with Rust 1.100.0.

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 32 passed, 0 failed, 1 ignored (the live Android test) |
| `cargo deny --locked check` (0.22.3, online advisory database) | advisories, bans, licenses and sources ok |
| `cargo test -p sim-core --lib --locked`, 60 runs | 0 failures |
| `sim-cli lab --seconds 10 --drop-first-response` | Stopped on the deadline, exit 0 |
| `sim-cli lab --seconds 60`, then SIGINT | Stopped with reason `cancelled`, exit 0 |

During the deadline run a separate client sent the 23-byte README job. `GET /receipts` on the mock listed it with SHA-256 `fde061e7…ddf4`, which matched the client's bytes and the saved `job-001.bin`. The preview read `Table 7\nMYR 24.50\n` with one cut. The first proxied `GET /health` got an empty reply (curl exit 52) and the second returned 200. The manifest recorded two upstream replies, one dropped and one forwarded. After the run all three ports refused connections.

The repeats exposed a flaky teardown check. At `a6118b8`, `lab::tests::independent_print_observation_scoped_loss_and_teardown` failed in 2 of 60 library runs. The android tests in the same binary spawn child processes. A child can briefly hold a copy of a closed listener's descriptor, so the port still accepts for a moment. The check now goes through `assert_refused`, which requires a real refusal within about one second. A test shows that a live listener still fails it.

The lab adds httparse 1.10.1 and, through Tokio's networking, socket2 0.6.7. The cargo-deny run above covers both.

An independent read-only review found that a listener I/O error ended the run before the manifest was written. `run` now writes the manifest with the failed service as its `reason` and the error text, then returns `LabError::Service` with the manifest path. The CLI still exits 2. A test makes the printer fail on an existing job file and checks the manifest. The review also noted two edge cases that were left unchanged. A request that ends its headers with bare LF waits for the five-second deadline and gets no reply. More than 32 headers gets 400 rather than 431.

No Linux or Windows host was used locally. Hosted CI covers Linux.
