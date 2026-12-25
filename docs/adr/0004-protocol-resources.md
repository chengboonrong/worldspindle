# ADR 0004 · Loopback protocol resources in SWS

## Context

[ADR 0003](0003-loopback-lab.md) kept the protocol lab outside SWS. A scenario could not provision a TCP printer, reach a payment service over HTTP or inject a network fault, so its independent assertions only covered in-process adapters.

## Decision

Add three resource adapters. The SWS format stays at 0.1.0 because only the adapter catalogue grows.

- `escpos-tcp-printer` records one job per connection with the lab's limits and preview rules. It journals `printer.job_received` or `printer.job_rejected` and exposes `receipts` with seeded receipt IDs, SHA-256, preview and cut count. The receipt digest in both the journal and observations covers `receipt-N.bin` after masking any secrets. The original preview stays available in memory for comparisons.
- `http-payment-sandbox` serves `POST /payments` with a Content-Length JSON body holding exactly the four SWS payment arguments. It shares the in-process ledger, so idempotency, conflicts and `capture_then_drop_response` keep their semantics. Invalid input gets 400 and no capture. 200 returns the transaction and 409 reports a key conflict.
- `tcp-fault-proxy` forwards bytes to one `http-payment-sandbox` in the same world. `drop_response` discards the next complete, non-empty upstream reply and closes the client. Traffic sent directly to the sandbox is unaffected.

Every resource binds an ephemeral IPv4 loopback port at provision and journals it in `provision.completed`. Each adapter owns its server task. When the scenario ends, the runner aborts and awaits every server task, dependents first. Only then does it drain events, restore an active fault and collect evidence, so no job or event lands after the snapshot. Teardown then releases leases in reverse order.

Servers send events through a channel that only the runner writes to SQLite, with `protocol` fidelity. Each event keeps the time its server stamped as `occurred_at`. `causation_id` stays empty because a server cannot know which action caused it, and `sequence` remains observation order. `wait_for` waits on that channel, so asynchronous jobs can satisfy it without polling. Every adapter entry in the run manifest now names its fidelity, which adds one key to v0.1 manifests.

When a cashier link has an endpoint, the synthetic cashier opens a real connection. A refused connection is `runtime_unavailable`. A request without a readable status line is `outcome_unknown` because the payment may have committed. HTTP 200 is `ok` and any other status is `error`. Printing is `ok` once the bytes and EOF are written. Only the printer's own observation counts as delivery.

We considered [Toxiproxy](https://github.com/Shopify/toxiproxy) again. A downstream `limit_data` toxic could drop the reply, but it still needs an external process and control port. Revisit it when latency, bandwidth or reset faults are needed.

## Consequences

The v0.1 recovery story now runs over real sockets in `examples/restaurant-protocol` with the same independent assertions. An unreachable upstream cannot pass, but the actor sees it as a dropped reply. Only the same-key retry or the ledger exposes it.

Endpoints are loopback only and change on each run. An app under test would need explicit endpoint overrides, and app actors remain v0.4 work. Each server handles one connection at a time with a five-second deadline. After 256 connections in a run it journals `printer.quota_exhausted`, `payment.quota_exhausted` or `proxy.quota_exhausted` and closes its listener. Other local processes can reach these ports during a run. Use synthetic data only. General HTTP route mocks stay out of SWS until an actor can call them. The standalone lab keeps its fixed-route mock.
