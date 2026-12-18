# Simulation World Specification v0.1 (proposed)

Versioned YAML validated in **two passes**:
1. **Structural envelope pass (JSON Schema Draft 2020-12)**: Validates top-level keys, metadata, actor/resource maps, scenario structure, step IDs, primitive names, and `variables` declarations.
2. **Variable resolution + typed schema & semantic pass**: Resolves static whole-value variable references (`"$var_name"`) preserving native YAML/JSON types (so `"$amount_minor"` becomes integer `2450`, never a string), then validates resolved step arguments against primitive schemas and runs semantic checks (reject invalid actor/resource references, cycles, unsafe paths, unsupported required capabilities, duplicate step IDs, and undefined variables).

## World schema keys
`sws_version`, `metadata { id, name, version }`, `world { seed, clock, isolation }`, `actors` map, `resources` map, `applications` map (optional in v0.1), `requirements` (optional), `environment` (optional), `scenarios`, `evidence` (optional).
- `world.clock`: `monotonic` in v0.1 (`virtual` deferred until deterministic clock-advance semantics are defined).
- `world.seed`: integer controlling deterministic synthetic RNG/IDs (not wall-clock timestamps).

## Scenario schema keys
`sws_version`, `id`, `variables` (static typed map), `steps` (ordered list). Each step has a unique `id` and **exactly one** primitive key. No arbitrary code or shell evaluation.

## v0.1 Primitives
- `action`: `{ actor, operation, selector?, timeout_ms?, args?, expect_outcome? }`
  - `expect_outcome` defaults to `ok`. To test faulted calls without aborting the scenario, set `expect_outcome` to an expected non-ok outcome (e.g., `outcome_unknown`, `timeout`, `error`) or a list of allowed outcomes. If the actual outcome does not match `expect_outcome`, the step fails (or errors on infrastructure failure) and halts execution.
- `wait_for`: `{ event, timeout_ms, filter? }`
  - **Cursor semantics**: The runner maintains a monotonic journal sequence cursor (`last_seen_seq`, initialized to `0` at run start). When `wait_for` executes, it evaluates matching events with `sequence > cursor` (Wait-From-Cursor) so events emitted by the preceding step before `wait_for` begins are never missed, and advances `cursor` to the matched event's `sequence` so stale earlier events cannot satisfy later `wait_for` steps.
  - Runtime `capture` from `wait_for` is deferred post-v0.1; v0.1 scenarios use static `variables`.
- `assert`: `{ source, query?, filter?, field?, operator, expected }`
  - **Explicit `source` addressing**:
    - `journal`: Queries the append-only SQLite event journal (using `filter`, e.g., `type`, `actor_id`, payload fields).
    - `resource:<resource_id>`: Calls `Adapter::observe()` directly on the named resource (e.g., `resource:payment`, `resource:printer`) to verify independent ground truth rather than actor-reported state. `query` selects the resource collection/view (e.g., `captures`, `receipts`).
- `inject_fault`: `{ id, resource, effect, params? }` — Activates a named fault handle and records activation in the journal.
- `restore`: `{ fault }` — Restores the named fault handle (`inject_fault.id`), verifies restoration, and records it in the journal.

Deferred primitives (v0.4+): `parallel`, `barrier`, `branch`, `repeat`, `capture`, `checkpoint`.

## Resource adapters
- **v0.1 in-process**: `payment-sandbox` (`currency`), `synthetic-printer` (`encoding: escpos`).
- **v0.3 loopback protocol** ([ADR 0004](docs/adr/0004-protocol-resources.md)): `http-payment-sandbox` (`currency`), `escpos-tcp-printer` (`{}`), `tcp-fault-proxy` (`upstream`, which must name an `http-payment-sandbox`).
- **Fault effects**: `capture_then_drop_response` on either payment sandbox; `drop_response` on `tcp-fault-proxy`, scoped to traffic sent through it.
- **Assertion queries**: `captures` on payment sandboxes, `receipts` on printers.

## Operators and outcomes
- **v0.1 operators**: `equals`, `count_equals`, `sum_equals`.
- **Deferred operators**: `exists`, numeric comparisons, `eventually`, `always` (with observation coverage).
- **Outcomes**: `PASS`, `FAIL`, `ERROR`, `TIMEOUT`, `SKIPPED`, `UNSUPPORTED`, `INCONCLUSIVE`, `CANCELLED`. `UNSUPPORTED` and `INCONCLUSIVE` never pass.
- **Monetary values**: Always integer minor units (e.g., `2450` = MYR 24.50).

## Concrete v0.1 example fixtures
See `examples/restaurant/world.yaml`, `examples/restaurant/scenarios/payment_recovery.yaml`, and `examples/restaurant/scenarios/payment_duplicate_negative.yaml` included in this handoff package.

Lockfile records engine, adapter, and runtime versions plus SHA-256 artifact hashes. Report includes run/world/scenario IDs, status, duration, assertion results, independent observations, fault records, cleanup status, and artifact references. This spec is a working v0.1 draft to be finalized alongside `schemas/` and tests.
