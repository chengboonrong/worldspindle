# Simulation World Specification v0.1 (proposed)

Versioned YAML validated in **two passes**:
1. **Structural envelope pass (JSON Schema Draft 2020-12)**: Validates top-level keys, metadata, actor/resource maps, scenario structure, step IDs, primitive names, and `variables` declarations.
2. **Variable resolution + typed schema & semantic pass**: Resolves static whole-value variable references (`"$var_name"`) preserving native YAML/JSON types (so `"$amount_minor"` becomes integer `2450`, never a string), then validates resolved step arguments against primitive schemas and runs semantic checks (reject invalid actor/resource references, cycles, unsafe paths, unsupported required capabilities, duplicate step IDs, and undefined variables).

## World schema keys
`sws_version`, `metadata { id, name, version }`, `world { seed, clock, isolation }`, `actors` map, `resources` map, `applications` map (optional in v0.1), `requirements` (optional), `environment` (optional), `scenarios`, `evidence` (optional).
- `world.clock`: `monotonic` in v0.1 (`virtual` deferred until deterministic clock-advance semantics are defined).
- `world.seed`: integer controlling deterministic synthetic RNG/IDs (not wall-clock timestamps).
- `actors`: 1–8 actors, and actor IDs must differ from resource IDs. A `synthetic-cashier` names its own `payment_resource` and `printer_resource`. An `android-app` names an `avd`, a package-relative `apk` and its `package`. An `ios-app` names a CoreSimulator `device_type`, an optional `runtime`, a package-relative simulator `app` bundle, its `bundle_id` and optional `services`: `full` (default), or `slim` to boot the simulator without services such as Siri, iCloud and widgets ([ADR 0013](docs/adr/0013-slim-ios-simulators.md)). Both app actors accept `boot_timeout_ms` (10000–600000, default 180000). See [ADR 0006](docs/adr/0006-app-actors.md).

## Scenario schema keys
`sws_version`, `id`, `variables` (static typed map; a value `{secret_env: NAME}` reads an environment variable and is masked in all evidence, see [docs/CI.md](docs/CI.md)), `steps` (ordered list). Each step has a unique `id` and **exactly one** primitive key. No arbitrary code or shell evaluation.

## v0.1 Primitives
- `action`: `{ actor, operation, selector?, text?, direction?, expect_change?, timeout_ms?, args?, expect_outcome? }`
  - `expect_outcome` defaults to `ok`. To test faulted calls without aborting the scenario, set `expect_outcome` to an expected non-ok outcome (e.g., `outcome_unknown`, `timeout`, `error`) or a list of allowed outcomes. If the actual outcome does not match `expect_outcome`, the step fails (or errors on infrastructure failure) and halts execution.
- `wait_for`: `{ event, timeout_ms, filter? }`
  - **Cursor semantics**: The runner maintains a monotonic journal sequence cursor (`last_seen_seq`, initialized to `0` at run start). When `wait_for` executes, it evaluates matching events with `sequence > cursor` (Wait-From-Cursor) so events emitted by the preceding step before `wait_for` begins are never missed, and advances `cursor` to the matched event's `sequence` so stale earlier events cannot satisfy later `wait_for` steps.
  - Runtime `capture` from `wait_for` is deferred post-v0.1; v0.1 scenarios use static `variables`.
- `assert`: `{ source, query?, filter?, field?, operator, expected, timeout_ms? }`
  - `timeout_ms` (1–60000, default 2000) is only for `http-json` resources, which are read again until the assertion passes or the time is up.
  - **Explicit `source` addressing**:
    - `journal`: Queries the append-only SQLite event journal (using `filter`, e.g., `type`, `actor_id`, payload fields).
    - `resource:<resource_id>`: Calls `Adapter::observe()` directly on the named resource (e.g., `resource:payment`, `resource:printer`) to verify independent ground truth rather than actor-reported state. `query` selects the resource collection/view (e.g., `captures`, `receipts`).
- `inject_fault`: `{ id, resource, effect, params? }` — Activates a named fault handle and records activation in the journal.
- `restore`: `{ fault }` — Restores the named fault handle (`inject_fault.id`), verifies restoration, and records it in the journal.

## v0.4 Primitives ([ADR 0005](docs/adr/0005-parallel-scheduler.md))
- `parallel`: `{ on_failure, branches: [{ id, steps }] }` runs 2–8 branches at once. Each branch has 1–64 steps. Branch steps count toward the 256-step limit and step IDs stay unique across the scenario. A branch cannot contain another `parallel`.
  - `on_failure` is required. `wait_all` lets every branch finish. `fail_fast` stops at the first branch that halts and records the other branches' running steps as `CANCELLED`. A cancelled action keeps `outcome: null` and gets no closing action event, as when a run is cancelled, because the call may or may not have reached its resource.
  - A branch halts when a step other than a failed assertion does not pass. A failed assertion marks the branch `FAIL` and the branch continues, as at the top level. The block takes the status of the first branch the scheduler sees halt, and halts seen in the same wakeup go by declaration order. If none halts, it is `FAIL` when any branch failed an assertion and `PASS` otherwise. Its record lists each branch's status.
  - Each branch starts with the scenario's `wait_for` cursor. After the block, the cursor moves to the latest event any branch matched, so later waits never reuse a consumed event but can skip an older unmatched one.
  - Only one branch may contain `inject_fault` or `restore` steps.
  - An actor runs one action at a time. Actions for a busy actor queue in arrival order, and queue time counts toward `timeout_ms`.
- `barrier`: `{ name, timeout_ms }` is valid only inside a branch. Every branch that names the barrier must arrive before any passes, and the release is journaled once as `barrier.released`. Each name must appear in at least two branches of its block, and barrier order must not wait in a cycle, which includes reaching one barrier twice. If a party halts before release, the barrier breaks (`barrier.broken`) and waiting parties end `CANCELLED`. `timeout_ms` (1–60000) bounds the wait. A party that reaches its deadline before it sees the release still times out.
- **Journal attribution**: events from an action step name the acting actor in `actor_id`. Other events name the world's only actor, or `null` when it has several. Engine events written by a step name it as `causation_id`. Run-level events leave it null, and so does `barrier.broken`, which names the halted branch instead.

## App actor operations ([ADR 0006](docs/adr/0006-app-actors.md))
Only app actors accept UI operations. Payment and receipt operations stay with cashiers.

| Operation | `selector` | `text` | `direction` | `permissions` | `args` |
| --- | --- | --- | --- | --- | --- |
| `launch_app` | forbidden | forbidden | forbidden | optional | forbidden |
| `tap`, `wait_for_element` | required | forbidden | forbidden | forbidden | forbidden |
| `type_text` | required | required | forbidden | forbidden | forbidden |
| `clear_text` | required | forbidden | forbidden | forbidden | forbidden |
| `press_back` | forbidden | forbidden | forbidden | forbidden | forbidden |
| `swipe` | optional | forbidden | required | forbidden | forbidden |
| `scroll_to` | required | forbidden | required | forbidden | forbidden |
| `submit_payment`, `print_receipt` | forbidden | forbidden | forbidden | forbidden | required |

- `launch_app` stops a running instance first and ends when the app is in front.
- `permissions` on `launch_app` ([ADR 0008](docs/adr/0008-permissions-and-system-dialogs.md)) sets runtime permissions before the app starts: `permissions: {location: allow, microphone: deny}`. Names are `location`, `microphone`, `contacts`, `calendar`, `camera` and `notifications`; iOS simulators cannot set the last two, so iOS actors reject them. `allow` and `deny` decide without a dialog. `ask` resets the permission, so the app's next request shows the system dialog. On Android only the platform permissions the app declares are set, and a name the app declares none of fails the launch with outcome `runtime_unavailable`.
- System permission dialogs appear in the accessibility tree, so `tap` and `wait_for_element` reach their buttons. Their labels differ by platform and OS version; see [Devices](docs/DEVICES.md#system-permission-dialogs).
- A `selector` has exactly one of `id` (an Android resource ID name or an iOS accessibility identifier) or `text` (visible text). It waits for exactly one match within `timeout_ms`. Several matches end the step with outcome `error`, even if some are off-screen.
- Selector `text` matches an element's text or its label, whole or as one line. Flutter and React Native merge a widget's texts into one multi-line label, so `Orders` and `Tab 4 of 5` both match a tab labelled `Orders` over `Tab 4 of 5`, but `Tab 4` matches neither. A text field keeps its label once it holds a value, so a `tap` by that label also matches the field. `type_text` and `clear_text` consider only text fields, so a heading that repeats a field's label is not a second match.
- `tap`, `type_text`, `clear_text` and `swipe` on an element act once the match has the same, non-empty frame in two reads 250 ms apart. A tap during an animation can land where the element was, and Flutter reports an element outside its scroll view with an empty frame.
- `type_text` taps its element, then types. On Android it first waits up to 5 s for the soft keyboard to show, because a Flutter field drops keys sent before its first focus reaches the keyboard. The step's `timeout_ms` also bounds this wait, so with the 2 s default a keyboard that never shows ends the step with `timeout` before anything is typed. Typed text uses printable ASCII and newline (`\n`, typed as Return), up to 128 characters; no line of it may start with `-`, and it may not contain `%s`. The Android driver quotes it for the device shell. The step ends once the field shows the same text in two reads 250 ms apart, or once no text field matches the selector and any text fields left are the same in two such reads. Selector `text` is only compared with the tree, so it may hold any characters except control characters, up to 128 bytes, such as `Don’t Allow`. Text that starts with `$` is read as a variable.
- `expect_change: true` on a `tap` checks that the tap did something. The runner reads the screen until two reads 250 ms apart agree, taps, and waits up to 2 s for the elements to differ. If they don't, it taps the same point once more and waits again; the journal's `action.completed` then has `"retapped": true`. If nothing changes after the second tap, the step ends with outcome `error` ("the tap changed nothing on screen"). It needs `timeout_ms` of at least 5000, and is only for `tap`.
- On iOS, if the on-screen keyboard covers the element of a `tap`, `type_text` or `clear_text`, or the element is missing for about a second while the keyboard is up (iOS leaves hidden elements out of the tree), the runner first swipes the content up from just above the keyboard, at most three swipes, and swipes back down if a swipe carried the element off the top. If it is still covered or missing, the step ends with outcome `error` ("the element is under the on-screen keyboard, or not above it"). Android's UI dump does not show the keyboard, so there this check never runs.
- `clear_text` taps its element, waits until its text reads the same twice 250 ms apart, then deletes that many characters both before and after the cursor, so it does not matter where the tap put the cursor. It repeats until a pass leaves the text unchanged. An empty field may show its placeholder, which only adds harmless deletions. A field whose text keeps changing ends the step with `timeout`. Follow it with `type_text` to replace a value.
- `press_back` presses Android's system back button (`KEYCODE_BACK`) and ends once the key is sent. Only `android-app` actors accept it: iOS has no system back button, so a scenario on an `ios-app` actor fails to load. Back first closes an open soft keyboard, so an app sees the press only once the keyboard is gone. Follow it with `wait_for_element` for what back should show.
- `swipe` moves the **finger** `up`, `down`, `left` or `right` for 500 ms inside the selected element or, without a selector, the screen. Swiping up reveals content below.
- `scroll_to` takes the same four directions for **travel through the content**, as in Maestro's `scrollUntilVisible`. To find a row further down, set `direction: down`. The finger moves up. The step succeeds when the single match's centre lies inside the screen frame. Otherwise it swipes on the screen, waits 500 ms and checks again. Two consecutive swipes that leave the entire element list unchanged signal the end of the content and yield `error`. One `timeout_ms` bounds the whole search. A UI dump can lack the screen frame mid-transition, for example right after launch. `swipe` without a selector and `scroll_to` then read again every 250 ms within `timeout_ms`.
- `assert` with `source: ui:<actor>` and `query: elements` reads the device's accessibility tree when the step runs, within 30 seconds rather than the usual 2. Rows have `id`, `text`, `label`, `editable`, `enabled` and `frame`.

Deferred primitives: `branch`, `repeat`, `capture`, `checkpoint`.

## Resource adapters
- **v0.1 in-process**: `payment-sandbox` (`currency`), `synthetic-printer` (`encoding: escpos`).
- **v0.3 loopback protocol** ([ADR 0004](docs/adr/0004-protocol-resources.md)): `http-payment-sandbox` (`currency`), `escpos-tcp-printer` (`{}`), `tcp-fault-proxy` (`upstream`, which must name an `http-payment-sandbox`).
- **Existing backend** ([ADR 0011](docs/adr/0011-backend-outcome-checks.md), [docs/BACKEND.md](docs/BACKEND.md)): `http-json` (`port`, `headers?`, `queries`) reads JSON rows with GET from a backend already running on this host. It cannot name another host and takes no faults.
- **Proxy to an existing backend** ([ADR 0012](docs/adr/0012-lose-a-chosen-reply.md), [docs/BACKEND.md](docs/BACKEND.md#losing-a-reply)): `http-fault-proxy` (`listen`, 1024 to 65535; `upstream_port`). It listens on and forwards to `127.0.0.1` only. Listen ports are unique, and neither another proxy nor `http-json` may point at one.
- **Fault effects**: `capture_then_drop_response` on either payment sandbox; `drop_response` on `tcp-fault-proxy`, scoped to traffic sent through it; `drop_response` on `http-fault-proxy`, which requires `params: {method, path, count?}` and loses the reply to the next matching requests. `count` defaults to 1 for every fault.
- **Assertion queries**: `captures` on payment sandboxes, `receipts` on printers, the declared query names on `http-json`.

## Operators and outcomes
- **v0.1 operators**: `equals`, `count_equals`, `sum_equals`.
- **Deferred operators**: `exists`, numeric comparisons, `eventually`, `always` (with observation coverage).
- **Outcomes**: `PASS`, `FAIL`, `ERROR`, `TIMEOUT`, `SKIPPED`, `UNSUPPORTED`, `INCONCLUSIVE`, `CANCELLED`. `UNSUPPORTED` and `INCONCLUSIVE` never pass.
- **Monetary values**: Always integer minor units (e.g., `2450` = MYR 24.50).

## Concrete v0.1 example fixtures
See `examples/restaurant/world.yaml`, `examples/restaurant/scenarios/payment_recovery.yaml`, and `examples/restaurant/scenarios/payment_duplicate_negative.yaml` included in this handoff package.

Lockfile records engine, adapter, and runtime versions plus SHA-256 artifact hashes. Report includes run/world/scenario IDs, status, duration, assertion results, independent observations, fault records, cleanup status, and artifact references. This spec is a working v0.1 draft to be finalized alongside `schemas/` and tests.
