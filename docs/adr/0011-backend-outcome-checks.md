# ADR 0011 · Backend outcome checks

## Context
A UI assertion shows what the app says happened. A business team also needs to know what its backend recorded: one order, the right amount, no duplicate. Resources so far were sandboxes that Worldspindle runs itself. An app under test has its own backend, which already runs beside it in development and CI. AGENTS.md forbids connecting to production or live payment services.

## Decision
- A new resource, `http-json`, reads a backend that is already running. The world names a `port`, optional `headers`, and up to 16 named `queries`, each a fixed GET path and an optional dotted path to the array of rows.
- The connection goes to `127.0.0.1` or `::1` and nowhere else. The world cannot name a host, the client does not follow redirects, and it speaks plain HTTP. GET is the only method. Worldspindle therefore cannot dial a remote production host itself. It cannot tell what a local port forwards to, so a tunnel or proxy to production remains the operator's responsibility.
- Header values may be `{secret_env: NAME, prefix?}`. They follow the rules of ADR 0010 and are masked in every scenario of the world.
- Assertions use `source: "resource:<id>"` with a query name, and the existing filter, field and operators. A backend often commits after the screen changes, so the assertion reads again every 250 ms until it passes or `timeout_ms` (default 2000) is up. The status is then that of the last read.
- A refused connection, a status other than 200, a reply that is not JSON, or one over 1 MiB is an `ERROR` at once, never a `FAIL`: nothing was observed. The error does not quote the reply.
- The assertion record keeps the number of rows read and the first 20 matching rows, masked. Rows that did not match are not stored. A number that shows a secret is masked too. Unlike journal events, a row is searched only where the key says, not in a `payload` field.
- The client is written over tokio and the `httparse` crate already in use, about 100 lines, instead of adding an HTTP client with TLS, redirects and pooling that this resource must not use.

## Consequences
- A remote staging backend cannot be checked directly. Allowing one needs TLS and an explicit host allowlist, and is a separate decision.
- `count_equals: 1` passes at the first read that shows one row. A duplicate written later is missed, so place the check after the app shows its final state.
- Worldspindle does not reset or seed the backend. Scenarios should filter on data unique to the run or start from a clean database.
- `expected` stays an integer, string or boolean. A whole decimal such as `2450.00` is read as the integer, but `24.5` cannot be compared; expose minor units.
