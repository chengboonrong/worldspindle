# v0.1 acceptance

No Android SDK, Xcode, Docker, or GPU required. Build and test the 3-crate workspace cleanly.

1. **Validation**: `sim-cli validate` accepts `examples/restaurant/world.yaml` and rejects invalid references, undefined variables, duplicate step IDs, unsafe paths, and unsupported required capabilities.
2. **Positive scenario (`payment_recovery.yaml`)**:
   - Synthetic `cashier` requests payment (`2450` MYR minor units, `idempotency_key: "ord-1001-pay-1"`).
   - Active `capture_then_drop_response` fault commits the capture in `payment-sandbox` and drops the response (`expect_outcome: outcome_unknown`).
   - Fault is restored and verified; `cashier` retries with the same `idempotency_key`, reconciles the original capture, and prints one receipt.
   - Independent `Adapter::observe()` assertions against `resource:payment` and `resource:printer` verify: exactly `1` capture, total captured amount `2450`, and exactly `1` receipt.
   - Fault activation/restoration and reverse-dependency cleanup evidence are persisted in the SQLite journal and JSON report.
3. **Negative regressions**:
   - `payment_duplicate_negative.yaml` (retrying with a distinct idempotency key) detects `2` captures (`4900` minor units) and returns `FAIL`.
   - Invalid config, unexpected `action` failure, timeout, cancellation, partial provisioning failure, and cleanup failure never pass silently.
4. **Reporting**: JSON reports clearly distinguish infrastructure `ERROR` from assertion `FAIL`, include `UNSUPPORTED`/`INCONCLUSIVE` rules (never pass), and record SHA-256 hashes of exported artifacts. Provide reproducible commands and actual results; no claimed performance without measurement.
