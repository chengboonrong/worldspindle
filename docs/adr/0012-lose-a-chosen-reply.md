# ADR 0012 · Lose a chosen reply from the app's own backend

## Context
The first demo of the MVP ([scope](../MVP.md)) needs an order that the backend stores but whose reply never reaches the app. `tcp-fault-proxy` serves only our own payment sandbox: it loses the next reply on any connection, and it cannot tell an order from a page load.

Toxiproxy (MIT, Go) is the established fault proxy. It works on TCP streams, so it cannot pick one request by method and path, or wait for the backend's full answer before cutting. It would also be a second binary to install. The HTTP-level fault proxies we found had almost no users.

## Decision
- A new resource, `http-fault-proxy`, takes a `listen` port and an `upstream_port`. It binds and connects to `127.0.0.1` only, and no host can be named. The listen port is fixed because apps are built with their backend's address. An Android emulator reaches it at `10.0.2.2`.
- Its one effect is `drop_response` with `params: {method, path, count?}`. A matching request takes the drop when it arrives. The proxy reads the backend's whole answer, journals `proxy.response_dropped`, then closes the connection. If there was no complete answer, or the app hung up first, the drop goes back to the next match.
- Everything else passes through, apart from headers that belong to one connection. Each request gets its own connection to the backend.
- Two proxies cannot share a port or chain. `http-json` cannot read through a proxy, so the check never suffers the fault it is checking.
- The journal and report never hold a query, header or body.
- HTTP parsing and framing come from `hyper` with `hyper-util` and `http-body-util` (all MIT), the maintained Rust standard, not from our own code. `httparse` stays for the small fixed clients and servers.

## Consequences
- A scenario must wait for `proxy.response_dropped`, or a path that never matches goes unnoticed. This is documented and not enforced.
- HTTPS, HTTP/2, WebSocket, delays and error replies are not supported. Each can be added when an app needs it.
- A client that repeats a request by itself after a closed connection can create the duplicate without a second tap. That is a real result, and the scenario should not assume which one happened.
