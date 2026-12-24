# Worldspindle · v0.4 multi-actor preview

## Architecture

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/architecture-dark.png">
  <img src="docs/architecture.png" alt="Worldspindle architecture: sim-cli loads a world through sim-spec, sim-core runs it against synthetic services and Android or iOS devices, and masked evidence is saved under runs/">
</picture>

Blue lines follow a scenario run. Screenshots are saved unmasked. The [HTML version](docs/architecture.html) is self-contained; download it to open it in a browser.

## App actors on emulators and simulators

A scenario can boot an Android emulator or an iOS simulator, install your APK or `.app`, tap and type through its UI, and assert on the device's own accessibility tree. The [device guide](docs/DEVICES.md) covers host setup and the [Greeter example](examples/greeter), whose one scenario file runs on both platforms. See [ADR 0006](docs/adr/0006-app-actors.md).

```sh
examples/greeter/app-src/ios/build.sh examples/greeter/apps/Greeter.app
cargo run --locked -p sim-cli -- run examples/greeter/world-ios.yaml --scenario greet
```

The [Android diagnostics guide](docs/ANDROID.md) covers emulator discovery, screen and UI capture, PID-specific logcat and interactive scrcpy mirroring. Run `cargo run --locked -p sim-cli -- android devices` to check your local tools.

## In CI

`sim-cli run <world> --all --junit junit.xml` runs every scenario and writes JUnit XML, and `{secret_env: NAME}` variables keep test-account secrets out of scenario files and out of the evidence. See [docs/CI.md](docs/CI.md).

## Checking the backend

An `http-json` resource reads the app's own local backend, so a scenario can assert that the order really exists, once, with the right total. It sends only GET requests, only to this machine. See [docs/BACKEND.md](docs/BACKEND.md).

## v0.4 preview · Parallel actors

The [two-till world](examples/restaurant-tills/world.yaml) runs two synthetic cashiers at once against one HTTP payment sandbox and one TCP printer. Each till reaches the sandbox through its own fault proxy. See [ADR 0005](docs/adr/0005-parallel-scheduler.md).

```sh
cargo run --locked -p sim-cli -- run examples/restaurant-tills/world.yaml --scenario payment_recovery
cargo run --locked -p sim-cli -- run examples/restaurant-tills/world.yaml --scenario payment_duplicate_negative
```

Both tills submit payment in one `parallel` block while till A's link drops the reply. Till B prints only after both tills reach the `payments_sent` barrier. After the block, till A retries and prints. The first scenario passes with two captures totalling 4250 and one receipt per order. The second retries with a new key and fails on purpose with a duplicate capture.

- `on_failure` is required. `wait_all` lets every branch finish. `fail_fast` stops at the first branch that halts and records the other running steps as `CANCELLED`. The block takes the status of the first branch to halt.
- An actor runs one action at a time. Branches that use the same actor queue in order.
- A barrier releases when every branch that names it arrives. If one of them halts first, the barrier breaks and the waiting branches stop.
- Events from an action step name the acting actor. With several actors, other events leave `actor_id` empty. Branch order across actors is real concurrency and is not fixed by the seed, so assert outcomes rather than interleavings.

## v0.3 preview · Local protocol lab

Run `cargo run --locked -p sim-cli -- lab --seconds 60 --drop-first-response` on a trusted host. Use only synthetic data. The CLI still reports the latest release version, 0.2.0. The first JSON line prints the ephemeral loopback addresses for the printer, HTTP mock and proxy. Use those addresses in a second terminal while the lab is running.

```sh
# Replace the example ports with the values in the ready event.
printf '\033@Table 7\nMYR 24.50\n\035V\000' | nc -N 127.0.0.1 41001
curl -i http://127.0.0.1:41002/receipts
curl -i http://127.0.0.1:41003/health
curl -i http://127.0.0.1:41003/health
```

- **Printer** accepts one job per connection, completed by EOF. The example uses OpenBSD netcat. The macOS `nc` uses `-N` for something else and does not half-close. There, pipe the same bytes to `python3 -c 'import socket,sys; s=socket.create_connection(("127.0.0.1", 41001)); s.sendall(sys.stdin.buffer.read()); s.shutdown(socket.SHUT_WR); s.recv(1)'`. Raw bytes and SHA-256 digests are preserved. The preview supports printable ASCII, LF, CR, ESC @ and GS V with mode 0, 1, 48 or 49. Unknown or truncated commands stop the preview without losing the raw job. Each job is limited to 64 KiB and each run to 64 jobs.
- **Mock** serves JSON for `GET /health` and `GET /receipts`. The receipt list exposes lengths and hashes only. Use HTTP/1.0 or HTTP/1.1, one request per connection, no request body or transfer encoding. The lab processes one connection per listener at a time, with a five-second deadline and an 8 KiB HTTP header limit.
- **Proxy** routes only to this run's mock. With the flag above, the first successful proxied reply is discarded after the upstream read. The first proxied curl should report an empty reply. The second should return 200. Direct mock requests do not consume the fault. Without the flag every successful response is forwarded.

The lab ends on Ctrl+C or after 1–600 seconds. Stop clients before ending the run. Incomplete jobs are discarded. The final JSON line points to the local manifest under `runs/` or `--out`. If a listener fails, the CLI still writes the manifest and exits 2 with an error that names it. The manifest includes receipt previews and may contain private input. This is a standalone loopback check. See [ADR 0003](docs/adr/0003-loopback-lab.md) for network and fidelity limits.

## v0.3 · Protocol resources in scenarios

The [protocol world](examples/restaurant-protocol/world.yaml) runs the v0.1 recovery story over loopback sockets. The cashier posts JSON through `payment_link`, a scoped fault proxy in front of an HTTP payment sandbox, and prints ESC/POS bytes to a TCP printer. See [ADR 0004](docs/adr/0004-protocol-resources.md).

```sh
cargo run --locked -p sim-cli -- run examples/restaurant-protocol/world.yaml --scenario payment_recovery
cargo run --locked -p sim-cli -- run examples/restaurant-protocol/world.yaml --scenario payment_duplicate_negative
```

As in v0.1, the first passes and the second fails on purpose with two captures. `drop_response` loses the first reply after the sandbox commits, so the cashier sees `outcome_unknown`. The same-key retry reconciles the original transaction. The printer records the job itself, and `wait_for: printer.job_received` waits for it. Endpoints appear in `provision.completed` events. Every listener closes at cleanup.

| Adapter | Config | Fault effect | Assertion query | Events |
| --- | --- | --- | --- | --- |
| `http-payment-sandbox` | `currency` | `capture_then_drop_response` | `captures` | `payment.captured`, `payment.reconciled`, `payment.conflict`, `payment.request_rejected` |
| `escpos-tcp-printer` | `{}` | none | `receipts` | `printer.job_received`, `printer.job_rejected` |
| `tcp-fault-proxy` | `upstream`, an `http-payment-sandbox` | `drop_response` | none | `proxy.response_dropped` |
| `http-fault-proxy` | `listen`, `upstream_port` of [your own local backend](docs/BACKEND.md#losing-a-reply) | `drop_response` for one method and path | none | `proxy.response_dropped` |

The cashier's payment link may name a sandbox or a proxy to one. Its printer link may name either printer. A world declares up to eight resources. Server events keep their own `occurred_at` and leave `causation_id` empty. Each server stops after 256 connections per run and journals a `quota_exhausted` event. General HTTP route mocks and app actors are not in scenarios yet.

## v0.1 synthetic runner

A local Rust CLI for testing what happens after a payment commits and the response goes missing. The supplied restaurant world runs a synthetic cashier, payment sandbox and receipt printer in one process. No payment credentials, device SDK, emulator, GPU or container is needed.

Worldspindle implements the v0.1 Simulation World Specification (SWS). The workspace contains sim-spec, sim-core and sim-cli. All three packages have publishing disabled. See [the verification record](VERIFICATION.md) and [the decisions](docs/adr/0001-synthetic-runner.md).

## Run the examples

Install stable Rust with Cargo and a native C toolchain for bundled SQLite. The workspace was exercised with Rust 1.100.1 on Linux x86-64. The initial build downloads packages listed in Cargo.lock. From the extracted project directory run the following commands.

```sh
cargo build --locked --workspace
cargo run --locked -p sim-cli -- validate examples/restaurant/world.yaml
cargo run --locked -p sim-cli -- run examples/restaurant/world.yaml --scenario payment_recovery
cargo run --locked -p sim-cli -- run examples/restaurant/world.yaml --scenario payment_duplicate_negative
```

The last command is a deliberate regression and exits 1. Use the scenario ID from the YAML. Add `--out <directory>` after the scenario ID to choose the parent of the fresh run directory. Ctrl+C requests cancellation and cleanup.

| Scenario | Outcome | Captures | Total | Receipts |
| --- | --- | ---: | ---: | ---: |
| Same key, original transaction returned | PASS (0) | 1 | MYR 24.50 | 1 |
| Distinct key, duplicate detected | FAIL (1) | 2 | MYR 49.00 | 0 |

The negative fixture stops after checking the capture count. Its independent ledger snapshot also records the total. The positive fixture checks the amount and receipt count explicitly.

## Inspect evidence

Each completed run prints the location of its report in `runs/<run-id>/`. Use the commands in [VERIFICATION.md](VERIFICATION.md) to generate both reference runs under `evidence/`. The run ID and wall times vary. Compare transaction and receipt IDs, observations, assertion results, cleanup order and statuses when repeating a seeded run.

| File | Contents |
| --- | --- |
| report.json | Step outcomes, expected and actual assertions, independent resource snapshots, faults, teardown, errors and SHA-256 digests |
| events.sqlite | Append-only event records with an increasing integer sequence |
| events.jsonl | JSON event rows exported in sequence order |
| receipt-1.bin | Exact synthetic ESC/POS bytes if a receipt was printed |
| run.lock.json | Input hashes, engine, adapter and runtime versions and evidence hashes |

With the optional SQLite CLI, inspect the transaction ID before and after the retry from inside a run directory.

```sh
sqlite3 events.sqlite "SELECT sequence, json_extract(event,'$.type'), json_extract(event,'$.payload.transaction_id') FROM events WHERE json_extract(event,'$.type') LIKE 'payment.%' ORDER BY sequence"
```

## Supported SWS subset

- [World schema](schemas/world.schema.json) and [scenario envelope](schemas/scenario.schema.json) target Draft 2020-12. All listed files validate before provisioning. Static whole-value references preserve integer, string and boolean types. Scalar aliases are checked for cycles. Step contents are decoded into strict Rust types after substitution.
- Up to eight actors. Each synthetic cashier references one payment sandbox, or a proxy to one, and one printer. App actors are described in the [device guide](docs/DEVICES.md). Resources are leaves, so the allowed graph is acyclic. Optional requirements are a list drawn from `submit_payment`, `print_receipt`, `capture_then_drop_response`, `captures` and `receipts`. Optional application, evidence and environment maps must be empty.
- The [recovery fixture](examples/restaurant/scenarios/payment_recovery.yaml) demonstrates every primitive. The payment key must be present for submit and absent for print. Use positive integer minor units. The printer formats two decimal places, emits ESC @, ASCII order and amount lines with LF, and GS V 0. The synthetic printer has no TCP endpoint, and there is no complete ESC/POS parser.
- Actions default to expecting `ok`. A single outcome or a list can explicitly allow a dropped response or a sandbox error. Unexpected errors halt the run. A key with different payment data yields an error and leaves the original transaction intact. There is no implicit retry.
- A wait searches SQLite strictly after the last matched sequence. A miss waits for the next journal event, cancellation or timeout. Journal assertions read all preceding rows. Filters match all specified fields with exact types. Dotted paths and unqualified payload fields are supported.
- For resource assertions, use `resource:<id>` with `captures` or `receipts`. The runner reads the adapter snapshot directly. Use `equals` with one matching row and a scalar field, `sum_equals` with an integer field, or `count_equals` without a field. An empty sum is zero. Missing or ambiguous equality evidence, invalid sums and otherwise successful runs without assertions are INCONCLUSIVE.
- Only PASS exits 0 for a run. FAIL exits 1. ERROR, TIMEOUT, CANCELLED, INCONCLUSIVE, UNSUPPORTED and reserved SKIPPED exit 2. Invalid packages and unsupported requirements stop before a run directory is created. Cleanup errors override a successful scenario and are recorded with the failed lease quarantined.

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny --locked check
```

The last command requires cargo-deny. The [Android workflow](.github/workflows/android.yml) runs the Rust suite and live Pixel 5 and Pixel Tablet tests on Android 15. It verifies both the screenshot fallback and interactive scrcpy display and input. The separate [CI template](docs/ci/ci.yml) remains inactive. See [security boundaries](SECURITY.md) and [contribution notes](CONTRIBUTING.md). The original design documents describe future versions as well. App actor tests run locally rather than in CI; see the [device guide](docs/DEVICES.md#live-tests). An embedded desktop UI is still pending.
