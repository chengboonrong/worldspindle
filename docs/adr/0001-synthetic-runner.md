# ADR 0001 · Local synthetic v0.1 runner

Accepted for the private workspace on 16 December 2026.

## Identity and scope

Use Worldspindle locally. A preliminary public search and a crates.io index lookup found no matching project in the results checked. This does not establish ownership or trademark clearance. Keep sim-spec, sim-core and sim-cli private under the three-crate constraint. Recheck the intended repository and public package names, ownership and license before any publication. The original proposed license remains undecided.

## Input and dependency choices

Use serde-saphyr 3.1.0 with only deserialization enabled. The parser accepts budgets and rejects duplicate keys. The typed decoding pass uses serde_path_to_error for field paths. The bundled JSON Schema validator has default features disabled to keep resolution local. Pin the graph with Cargo.lock and check deny.toml.

A separate debug-build trial parsed the three unmodified YAML documents 100 times each. Each library also parsed a two-entry duplicate id mapping. The first two libraries targeted serde_json::Value with default parse options, while yaml-rust2 used its native loader. One local trial gave the following results.

| Parser | Duplicate rejected | 300 document parses |
| --- | --- | ---: |
| serde-saphyr 3.1.0 | Yes | 237.8 ms |
| yaml_serde 0.10.7 | No | 90.0 ms |
| yaml-rust2 0.13.2 | Yes | 160.7 ms |

These measurements cover different representations and one debug trial. They provide no throughput guarantee. Direct Serde integration, configurable limits and duplicate detection drove the choice. Tests also exercise the options used by the application.

## Runtime and evidence

Tokio schedules one step at a time. Each registry owns its adapters and keeps a stack of successful leases. Provision payment and printer before their dependent actor. Reverse that order on completion, failure or cancellation, attempting every remaining release even if a teardown fails. A failed adapter is marked quarantined and dropped with the run. State is never pooled. Active faults are restored and observed on early exit.

The cashier routes typed requests. Payment lookup, payload comparison and commit are synchronous under one exclusive mutable borrow. A dropped response changes communication status after commit. Seed and insertion order determine IDs. The fault count is deterministic, so this version has no random fault sampling. Event ordering comes from SQLite sequence numbers. All times used for deadlines and offsets are monotonic. Wall times are Unix nanoseconds.

The journal is authoritative for event queries. Resource assertions read the in-memory resource separately. A fresh report and run lock record provenance and artifact digests. The final report hashes the lock, which covers the evidence files. Neither file recursively hashes itself.

Synchronous adapter calls and filesystem writes cannot be preempted. The scheduler checks elapsed time after synchronous steps, and can interrupt a pending wait. A forced process kill or unavailable storage can prevent final exports. The next milestone needs runtime-specific cancellation and event notification before asynchronous device producers are enabled.
