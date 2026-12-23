# First MVP: several devices, one failure, one checked result

Status: approved by the owner on 23 December 2026. The public example app comes first.

## Promise

One command runs your own app on two devices as two people, breaks the network at a chosen moment, and checks in your local backend that the business result is still right.

## Why this scope

Existing tools already cover single-app UI flows. On 23 December 2026 a private shop app's order flow passed twice per platform in Maestro 2.14.0 (78 to 92 s) and in e2e 0.26.1 (17 to 43 s). We found no documented way in either to drive two devices in one scenario or to lose a chosen backend response, but we have not tried to build one on top of them.

## In scope

| Need | Today |
| --- | --- |
| Two app actors in one scenario, with barriers | Works (Greeter on Android and iOS) |
| Check stored results in a local backend | Works (`http-json`, read-only) |
| Lose the response to one chosen request from a real app | The proxy exists (`http-fault-proxy`, [ADR 0012](adr/0012-lose-a-chosen-reply.md)); not yet run with a real app |
| A report that shows the fault, both devices and the stored result in time order | Partly: the journal has the events, there is no readable summary |
| A downloadable macOS build and a quick start | Missing for app testing |

## Out of scope

Reusable steps and platform conditions, single-app UI suites (use e2e or Maestro), physical devices, hosted CI for app tests, a desktop UI, AWS emulation, and anything that reaches production.

## First demo: the order whose reply was lost

**People:** a customer on an iOS simulator and a member of staff on an Android emulator, both using the same shop app with a local backend.

1. The customer fills in the checkout. Staff open the order list.
2. The network fault is armed for the next "place order" request.
3. The customer taps Place order. The backend stores the order, but the reply is lost, so the app shows an error.
4. The customer taps Place order again, as people do.
5. Staff refresh and mark the order as paid.
6. The customer's order list shows it as paid.

**Checked in the backend, not on screen:** exactly one order for this customer, stock reduced once, status `paid`.

**Control run:** the same scenario without the fault must pass, so a failure points at the fault and not at the test.

## The one new capability

A proxy on `127.0.0.1` in front of the user's local backend. It passes everything through, except that a scenario can make it drop the reply to the next request matching one method and path, after the backend has answered. It journals what it dropped, never bodies or headers. It only ever forwards to the loopback interface.

The app must be built to use the proxy's port. That is the one change a user has to make.

## Done when

- The control run passes three times in a row on the reference Mac.
- With the fault, an app that can create duplicates fails with "expected 1 order, found 2", and an app that prevents them passes. Both are shown on a public example app.
- The proxy has negative tests: wrong path untouched, no non-loopback target, fault removed after the run, no secrets in the evidence.
- Someone who has not used the project can run the public example from the quick start.
