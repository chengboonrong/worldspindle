# Checking the backend

A UI assertion shows what the app says. An `http-json` resource lets a scenario check what the app's backend recorded, by reading rows from its API ([ADR 0011](adr/0011-backend-outcome-checks.md)).

In the world file, next to the app actors:

```yaml
resources:
  shop:
    adapter: http-json
    config:
      port: 54321
      headers:
        apikey: {secret_env: SHOP_API_KEY}
        Authorization: {secret_env: SHOP_TOKEN, prefix: "Bearer "}
      queries:
        orders: {path: "/rest/v1/orders?select=id,customer,total_minor"}
        refunds: {path: /api/refunds, rows: data.items}
```

In a scenario, after the app shows its result:

```yaml
- id: one_order
  assert: {source: "resource:shop", query: orders, filter: {customer: $customer}, operator: count_equals, expected: 1, timeout_ms: 10000}
- id: right_total
  assert: {source: "resource:shop", query: orders, filter: {customer: $customer}, field: total_minor, operator: equals, expected: 2450}
```

The [Greeter orders example](DEVICES.md#run-the-example) runs this on both platforms, with a backend that loses an order the app reported as received.

- **Local only.** Requests are plain HTTP GETs to `127.0.0.1` or `::1`. There is no way to name another host, and redirects are errors. Run the backend on the test machine, such as a local Supabase or a container in the CI job. Never forward the port to production. The app itself reaches the same backend at `127.0.0.1` from an iOS simulator and `10.0.2.2` from an Android emulator.
- **Rows.** `rows` is the dotted path to the array in the reply. Without it, the whole reply must be an array. `filter` and `field` take dotted paths too, such as `customer.name`.
- **Amounts.** `expected` is an integer, string or boolean. A whole decimal such as `2450.00` equals `2450`, but `24.5` can never match, so return minor units.
- **Waiting.** The assertion reads every 250 ms until it passes or `timeout_ms` is up (1 to 60000, default 2000), then reports the last read: `FAIL` for a wrong value or count, `INCONCLUSIVE` when `equals` did not find exactly one row.
- **Errors.** A refused connection, a status other than 200, a reply that is not JSON or one over 1 MiB ends the run as `ERROR`, because nothing was observed.
- **Evidence.** The report and journal keep the row count and the first 20 matching rows. Secrets are masked; other fields are stored as returned, so use test data.
- **Duplicates.** `count_equals` passes at the first read that matches. To catch a duplicate, assert after the app has finished, not while it may still be retrying.
- **Test data.** Worldspindle does not reset or seed the backend. Filter on a value unique to the scenario, or start from a clean database.

## Losing a reply

An `http-fault-proxy` sits between the app and its backend. It can lose the reply to one chosen request after the backend has handled it, as a bad connection does ([ADR 0012](adr/0012-lose-a-chosen-reply.md)). Point the app at `listen`, and `http-json` at the backend's own port:

```yaml
resources:
  network:
    adapter: http-fault-proxy
    config: {listen: 18473, upstream_port: 18474}
  shop:
    adapter: http-json
    config: {port: 18474, queries: {orders: {path: /orders}}}
```

```yaml
- id: lose_reply
  inject_fault: {id: lost_reply, resource: network, effect: drop_response, params: {method: POST, path: /orders}}
# ... the app places the order ...
- id: reply_was_lost
  wait_for: {event: proxy.response_dropped, timeout_ms: 10000, filter: {path: /orders, status: 201}}
- id: network_back
  restore: {fault: lost_reply}
```

- **Always wait for `proxy.response_dropped`.** Injecting the fault does not prove that a request matched. Without this step, a wrong path would let the scenario pass with no fault at all.
- **Which request.** The method and the exact path, without the query. The fault takes the next `count` matching requests (default 1) that arrive while it is on. A request that gets no complete answer from the backend, or that the app gives up on first, does not count.
- **What the app sees.** The connection closes with no reply. Some HTTP clients then send the request again by themselves; the backend's rows show it.
- **Limits.** Plain HTTP/1.1 on `127.0.0.1`, up to 64 connections and 60 s for an answer to begin. If the backend cannot be reached the app gets a 502. WebSocket and `CONNECT` get a 501. If an app sends more bytes right after the chosen request and then hangs up, the drop may still count as used. A client that shuts its sending side before the reply arrives counts as hung up: it gets no reply. If the request was already on its way to the backend, the proxy counts it as failed.
- **Evidence.** The journal records the method, path and status, never the query, headers or body. The path is stored, so avoid secrets in it.
