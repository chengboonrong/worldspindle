# ADR 0005 · Parallel branches and multiple actors

## Context

Up to v0.3 a world had one actor and a scenario was one ordered list of steps. The v0.4 roadmap needs several devices working at once. The TDD asks for bounded actor queues, serialized mutations per actor, parallel step execution, barriers and explicit parallel failure policies.

## Decision

A world may declare 1–8 `synthetic-cashier` actors, each with its own payment and printer links. Scenarios gain `parallel` and `barrier`. The SWS version stays 0.1.0 because existing files keep their meaning, as in [ADR 0004](0004-protocol-resources.md).

- `parallel { on_failure, branches }` runs 2–8 branches of 1–64 steps. Blocks cannot nest. Branch steps count toward the 256-step limit and step IDs stay unique across the scenario.
- `barrier { name, timeout_ms }` holds every branch that names it until all of them arrive.
- The loader rejects a barrier named by fewer than two branches. It also rejects barrier orders that wait in a cycle, which includes a branch reaching one barrier twice. Such an order can never release, so it is a validation error rather than a timeout. Only one branch may contain fault steps, so the runner's single active-fault slot stays well defined, and the loader carries the fault state through that branch.

The runner stays one cooperative task with one journal writer. A small join polls every unfinished branch on each wakeup, as `futures::join_all` does for small sets. With at most eight branches this costs little and adds no dependency. Shared run state sits in a `RefCell`, and no borrow is held across an await. A pump journals protocol events as servers send them. Every append wakes waiters through `tokio::sync::Notify`. Waits and barriers subscribe before checking, so no wakeup is lost.

A branch halts on any step that does not pass, except a failed assertion, which matches the top-level rule. `wait_all` lets every branch finish. `fail_fast`, named after the GitHub Actions and Argo Workflows options, drops the other branches at the first halt and records their running steps as `CANCELLED`. A dropped protocol call closes its connection, and the server may or may not have processed it, so the step keeps `outcome: null` with no closing action event, as when a run is cancelled. The block takes the status of the first branch the scheduler sees halt, so cancellations that follow from it never hide the cause. Halts seen in the same wakeup go by declaration order.

`tokio::sync::Barrier` has no timeout and cannot be broken, so the runner keeps its own gates with the broken-barrier semantics of Java's `CyclicBarrier`. When a party halts before release, the gate breaks, `barrier.broken` is journaled with the halted branch and waiting parties end `CANCELLED` at once instead of waiting out their timeouts. As with any step, a party whose deadline passes before it sees the release times out.

Each actor has a FIFO `tokio::sync::Mutex`, so its actions never interleave. Queue time counts toward the action's `timeout_ms`.

Each branch starts with the scenario's `wait_for` cursor. After the join, the cursor moves to the latest event any branch matched. A later wait never re-matches what a branch consumed, but it can skip an older event that no branch matched.

Each engine event now names its own step as `causation_id`, so concurrent steps cannot claim each other's events. Events from an action step name the acting actor. Other events name the only actor of a single-actor world, as before, and are `null` when there are several. Run `sequence` remains observation order.

We considered deterministic simulation runtimes such as [turmoil](https://github.com/tokio-rs/turmoil), [shuttle](https://github.com/awslabs/shuttle) and [madsim](https://github.com/madsim-rs/madsim). They make interleavings reproducible but replace the tokio runtime or the socket layer that the protocol resources use. Revisit them together with virtual clocks.

## Consequences

`examples/restaurant-tills` runs two tills against one sandbox and one printer, with a lost reply on one till's link. Single-actor runs keep their v0.3 journal and report shapes: the same event types, order, actor IDs, causation and keys.

Interleavings across branches are real and the seed does not fix them, so scenarios should assert outcomes rather than cross-branch order. Branches cannot nest, retry, loop or capture values. `branch`, `repeat`, `capture` and `checkpoint` remain deferred. Actors are still synthetic cashiers. App actors and the customer and kitchen roles from the PRD's v0.4 story come next.
