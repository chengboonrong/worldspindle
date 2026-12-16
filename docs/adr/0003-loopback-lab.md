# ADR 0003 · Loopback protocol lab

## Context

The v0.1 runner observes a synthetic printer. A developer also needs to send bytes from an independent local client and verify delivery without connecting to real hardware or a payment service. A printer stream carries arbitrary binary data. Looking for a cut sequence inside unknown raster data can invent a receipt boundary.

## Decision

Keep an opt-in, time-bounded lab outside SWS. Use Tokio for TCP listeners and deadlines and [httparse](https://github.com/seanmonstar/httparse) (MIT or Apache-2.0) for HTTP/1 request parsing. Bind only ephemeral IPv4 loopback ports. Keep the mock reachable directly. Give the proxy just one upstream, the mock address allocated by this run. Rebuild a minimal HTTP request for the chosen route and discard client headers. Only consume a configured response drop after reading a successful upstream reply. No system proxy settings change.

We reviewed [Toxiproxy](https://github.com/Shopify/toxiproxy) for broader TCP faults. Its external service and control plane would require a separate lifecycle and additional ports. Defer that integration until arbitrary services or multiple fault types are needed. This slice supports only the built-in mock and a single dropped reply. It cannot intercept other connections or TLS.

We also reviewed the [desktop thermal printer emulator](https://github.com/AstrOOnauta/thermal-printer-emulator). Rendering and emulating a model-specific printer are outside this slice. Use one TCP connection per job, preserve original bytes and annotate only the known text/control subset. See [Epson's GS V reference](https://download4.epson.biz/sec_pubs/pos/reference_en/escpos/gs_cv.html). Unknown data makes the preview incomplete. Never search past an unknown command for a cut.

## Consequences

The lab can demonstrate a real connection and a missing response independently of the synthetic actor. It does not establish a physical print or payment result. Localhost is accessible to other processes on the host. Use a trusted machine and synthetic data only. Explicit app endpoint overrides are necessary. Android emulator networking, SWS resource provisioning and simultaneous actor scheduling remain separate work.
