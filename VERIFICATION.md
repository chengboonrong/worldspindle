# v0.1 verification · 16 December 2026

A clean copy of the three-crate workspace was built on Linux x86-64 with Rust and Cargo 1.100.1. The original three example files were compared byte for byte with the uploaded handoff. Run artifacts and build logs are excluded from version control.

## Reproduction and results

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `cargo test --workspace` | 15 passed, 0 failed, 0 ignored. Five validation tests, nine engine tests and one end-to-end CLI test |
| `cargo build --locked --workspace` | Passed |
| `target/debug/sim-cli validate examples/restaurant/world.yaml` | VALID, both scenarios listed |
| `target/debug/sim-cli run examples/restaurant/world.yaml --scenario payment_recovery --out evidence` | PASS, exit 0 |
| `target/debug/sim-cli run examples/restaurant/world.yaml --scenario payment_duplicate_negative --out evidence` | Expected FAIL, exit 1 |

The recovery report records an unknown initial outcome and a successful retry. The original transaction was reconciled, one capture totaled 2450 minor units and the single receipt matched the raw 31-byte file. The negative report records two captures totaling 4900. Its count assertion expected one and observed two.

An independent check used Python's standard library to run SQLite integrity checks, compare the 41 and 27 event rows to their JSONL exports, verify all seven artifact digests and both sets of input hashes, and compare cleanup and fault records against both reports. Both runs restored the fault and released cashier, printer and payment in that order.

A separate temporary scenario waited for an absent event with the payment fault active. Sending SIGINT to the built CLI during that wait yielded CANCELLED, exit 2, verified automatic restoration and three cleanup records. A unit test also exercises this through the engine cancellation channel.

## Checks and limitations

Cargo-deny 0.22.3 passed advisories, bans, licenses and sources. The Git clone of the RustSec database failed TLS verification. The check used a downloaded [RustSec main branch archive](https://github.com/RustSec/advisory-db) in a temporary local database with offline mode. The archive's SHA-256 was `5e67cab736df6ab39e8161d289687cb7ebe031aef3ac95fed7ee74396585b2f9`. For a fresh online check run `cargo deny --locked check` with a working Git trust store.

The local run covered Linux. The GitHub workflow is a disabled template under `docs/ci/` and has not run on a hosted runner. No macOS, Windows, real payment, Android, iOS or peripheral tests were performed. Cancellation is cooperative around synchronous I/O. The examples exercise a fixed-count fault and a two-decimal receipt. Other monetary formats and random fault schedules are outside this slice.

## Changes and next milestone

- `crates/sim-spec` and `schemas/` implement the bounded package loader, draft schemas, variable resolution, typed validation and negative tests.
- `crates/sim-core` implements the registry, adapters, scheduler, journal, observations, cleanup, reports and failure tests.
- `apps/cli` exposes validate and run and tests the unchanged examples through the executable.
- Workspace manifests, dependency lock and policy, CI, ADR, README, contribution and security notes accompany the original specifications.

The next technical milestone is Android capability discovery and a minimal real-device-runtime smoke test per ROADMAP.md. Cargo registry publication and licensing remain undecided.

# v0.3 lab preview · 19 December 2026

Run locally on macOS 27.3 arm64 with Rust 1.100.0.

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 32 passed, 0 failed, 1 ignored (the live Android test) |
| `cargo deny --locked check` (0.22.3, online advisory database) | advisories, bans, licenses and sources ok |
| `cargo test -p sim-core --lib --locked`, 60 runs | 0 failures |
| `sim-cli lab --seconds 10 --drop-first-response` | Stopped on the deadline, exit 0 |
| `sim-cli lab --seconds 60`, then SIGINT | Stopped with reason `cancelled`, exit 0 |

During the deadline run a separate client sent the 23-byte README job. `GET /receipts` on the mock listed it with SHA-256 `fde061e7…ddf4`, which matched the client's bytes and the saved `job-001.bin`. The preview read `Table 7\nMYR 24.50\n` with one cut. The first proxied `GET /health` got an empty reply (curl exit 52) and the second returned 200. The manifest recorded two upstream replies, one dropped and one forwarded. After the run all three ports refused connections.

The repeats exposed a flaky teardown check. At `a6118b8`, `lab::tests::independent_print_observation_scoped_loss_and_teardown` failed in 2 of 60 library runs. The android tests in the same binary spawn child processes. A child can briefly hold a copy of a closed listener's descriptor, so the port still accepts for a moment. The check now goes through `assert_refused`, which requires a real refusal within about one second. A test shows that a live listener still fails it.

The lab adds httparse 1.10.1 and, through Tokio's networking, socket2 0.6.7. The cargo-deny run above covers both.

An independent read-only review found that a listener I/O error ended the run before the manifest was written. `run` now writes the manifest with the failed service as its `reason` and the error text, then returns `LabError::Service` with the manifest path. The CLI still exits 2. A test makes the printer fail on an existing job file and checks the manifest. The review also noted two edge cases that were left unchanged. A request that ends its headers with bare LF waits for the five-second deadline and gets no reply. More than 32 headers gets 400 rather than 431.

No Linux or Windows host was used locally. Hosted CI covers Linux.

# v0.3 protocol resources · 18 December 2026

Checked on macOS 27.3 arm64 with Rust and Cargo 1.100.0 against [ADR 0004](docs/adr/0004-protocol-resources.md).

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 42 passed, 0 failed, 1 ignored live Android test. Twelve tests are new and the CLI test now covers both worlds |
| sim-core library suite, 60 repeats | 0 failures |
| CLI test, 20 repeats | 0 failures |
| `sim-cli run examples/restaurant-protocol/world.yaml --scenario payment_recovery` | PASS, exit 0 |
| `sim-cli run examples/restaurant-protocol/world.yaml --scenario payment_duplicate_negative` | Expected FAIL, exit 1, two captures totalling 4900 |

Hosted CI on pull request #3 ([run 50219462125](https://github.com/chengboonrong/worldspindle/actions/runs/50219462125)) checked `0daab37` on ubuntu-24.04. Format and Clippy passed, and `cargo test --workspace --locked` reported 42 passed, 0 failed and 1 ignored. The Android 35 emulator jobs for the pixel_5 and pixel_tablet profiles passed the live Android test.

In the passing run, the sandbox journaled `payment.captured` before the proxy journaled `proxy.response_dropped`. The cashier recorded `outcome_unknown`, and the retry reconciled the same `txn-42-1`. The printer's own `printer.job_received` followed the cashier's print claim. `receipt-1.bin` matched the 31 v0.1 bytes. In both runs each scenario's idempotency keys appeared in no artifact, all artifact digests matched, and the SQLite journal passed its integrity check with as many rows as the JSONL export. Protocol events carried a null `causation_id` and came before the first cleanup record. Cleanup released cashier, proxy, printer and sandbox in that order, and connecting to each recorded endpoint afterwards failed.

An independent read-only review reported three medium and two low findings. Evidence was taken while servers still ran, the printer accepted unlimited connections, and protocol events carried the drain time and the current step. Every server now stops before the journal is drained and evidence is collected. Each server ends after 256 connections with a `*.quota_exhausted` event. Servers stamp `occurred_at` themselves and leave `causation_id` null. The CLI test now scans every artifact for each scenario's keys. The per-adapter `fidelity` manifest key, which v0.1 runs now also carry, is additive and recorded in the ADR.

A flood check sent printer jobs from about 30 ms before an idle step's deadline. In six of six runs the journal and the printer's observed state agreed on rejected jobs, and no protocol row followed cleanup.

The repeats exposed a flaky teardown check inherited from the lab preview. At `a6118b8`, `lab::tests::independent_print_observation_scoped_loss_and_teardown` failed in 3 of 60 library runs, and in none of 60 with the android tests skipped. Those tests spawn child processes from the same test binary. A spawned child can briefly hold a copy of a listener's descriptor, so a listener our code has closed still accepts for a moment. A standalone check connected to 2,243 of 24,025 just-closed listeners while three threads spawned `/bin/echo`, and to none of 45,999 without them. The new protocol tests that use closed ports failed the same way. Each such check now goes through `assert_refused`, which requires a real refusal within about one second. A test shows that a live listener still fails it.

A second independent review of this fix agreed with the diagnosis. It found that the retry cannot catch a listener closed just after a run returns, which the old single probe also caught only by chance. A new runner test now checks the rule itself. One test server reports whether its task is still running when evidence is read. A second server that has already failed must be quarantined. The test failed when evidence was collected before servers stopped, and again when server errors were ignored. On Linux, where ports are assigned at random, `dead_upstream_never_passes` keeps a small chance per run that another socket reuses its freed port.

Not covered: Windows hosts, repeat runs and evidence checks on Linux, cargo-deny (not installed locally; no dependencies were added), real apps or emulators calling these endpoints, and general HTTP route mocks.

# v0.4 multi-actor scheduler · 18 December 2026

Checked on macOS 27.3 arm64 with Rust and Cargo 1.100.0 against [ADR 0005](docs/adr/0005-parallel-scheduler.md).

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 54 passed, 0 failed, 1 ignored live Android test. Twelve tests are new |
| sim-core library suite, 60 repeats | 0 failures |
| CLI test, 20 repeats | 0 failures |
| `sim-cli run examples/restaurant-tills/world.yaml --scenario payment_recovery` | PASS, exit 0, two captures totalling 4250 and two receipts |
| `sim-cli run examples/restaurant-tills/world.yaml --scenario payment_duplicate_negative` | Expected FAIL, exit 1, three captures totalling 6700 |

Hosted CI on pull request #4 ([run 50227978972](https://github.com/chengboonrong/worldspindle/actions/runs/50227978972)) checked `2f15bc0` on ubuntu-24.04. Format and Clippy passed, and `cargo test --workspace --locked` reported 54 passed, 0 failed and 1 ignored, so the twelve new tests also passed on Linux. The Android 35 emulator jobs for the pixel_5 and pixel_tablet profiles passed the live Android test.

In the passing run both tills' payments were accepted (journal rows 13 and 15) before either completed (row 18), so the branches overlapped. Till A's reply was dropped after the sandbox committed. The barrier released only after till B's payment completed, and till A's same-key retry reconciled. The SQLite journal passed its integrity check with as many rows as the JSONL export. The CLI test checks branch statuses, the cleanup order of tills, links, printer and sandbox, artifact digests, and that no idempotency key appears in any artifact.

Each new rule was checked by breaking it and confirming its test failed. In the runner this covered the per-actor queue, barrier waits, breaking barriers on a halt, blame for the first halt, `fail_fast`, the cursor after a block, failed assertions that continue, records for dropped steps, actor attribution, a join that polls one branch at a time, and the protocol-event pump. In the loader it covered the step limit, nesting, duplicate branch IDs, faults in several branches, barriers named by one branch, barrier cycles, top-level barriers and the wiring of every actor. The first loader pass found a negative test that failed for the wrong reason, and a repeated-barrier rule that the cycle check already covered. The test was fixed and the rule removed.

A v0.3 binary built from `360e5c4` and the new binary each ran the four single-actor example scenarios three times. Event types and order, `actor_id`, `causation_id`, provenance, report keys, step records, statuses, faults, assertions and cleanup order matched in every run.

An independent read-only review found no blocking defects and four low findings. Halts seen in one wakeup are blamed in declaration order. `barrier.broken` has no causation. A dropped action has no closing event. A barrier party can time out at the instant of release. All four are now documented in SWS and ADR 0005 instead of changed. The review also noted that every wake rescans the journal after the cursor, which the code now marks as a known ceiling. The repeats ran before these edits, which touched documentation and one code comment.

Not covered: Windows hosts, repeat runs on Linux, busy journals or load beyond the example, cargo-deny (not installed locally; no dependencies were added), real app actors, and the customer and kitchen story from the PRD.

# First MVP slice · App actors on Android emulators and iOS simulators · 18 December 2026

Checked on macOS 27.3 arm64 with Rust and Cargo 1.100.0, Xcode 27.2 with the iOS 27.0 simulator runtime, Android emulator 37.2.12 and idb 1.7.8 (companion) with client 1.7.7, against [ADR 0006](docs/adr/0006-app-actors.md).

| Command | Observed result |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 73 passed, 0 failed, 4 ignored live tests (the v0.2 Android test and three new device tests) |
| sim-core library suite, 60 repeats | 0 failures |
| sim-cli tests, 20 repeats | 0 failures |
| `sim-cli run examples/greeter/world-ios.yaml --scenario greet`, 8 repeats, then 5 more after the review fixes | PASS every time, exit 0. Each run created, used and deleted its own simulator |
| `sim-cli run examples/greeter/world-ios.yaml --scenario greet_wrong_name_negative` | Expected FAIL, exit 1, observed `Hello, Ada` against an expected `Hello, Bob` |
| `cargo test -p sim-cli --test device_live -- --ignored ios_greeter_end_to_end`, before and after the review fixes | Passed both times in about 120 s: builds the app from source, runs both scenarios, finds no simulator or idb companion left |
| `cargo test -p sim-cli --test device_live -- --ignored android_greeter_end_to_end` | Not run. See below |

**Android emulators could not boot on this host.** Both the headless and the windowed emulator reported `hvf is not enabled on this aarch64 host` and `qemu_mprotect__osdep: mprotect failed: Permission denied`, although `emulator -accel-check` reported Hypervisor.Framework as usable and both QEMU binaries carry the hypervisor and JIT entitlements. The owner reports a hypervisor problem on macOS 27.3 and asked to skip Android locally. The iOS simulator is unaffected. The Android driver is covered by unit tests for UIAutomator parsing, launcher validation and selectors, and by the runner tests through a fake device.

**Hosted CI, then removed.** A temporary app actor workflow on pull request #5 ran the live tests on GitHub runners. The Android job, on ubuntu-24.04 with an API 35 x86_64 AVD, passed `android_greeter_end_to_end` at `fd2e27f` ([run 50272827331](https://github.com/chengboonrong/worldspindle/actions/runs/50272827331)) and again at `85ed7f9` ([run 50273872050](https://github.com/chengboonrong/worldspindle/actions/runs/50273872050)). In both, the passing scenario passed, the negative scenario failed as expected, and ADB no longer listed the emulator. Getting there fixed four problems that only showed on CI: `avdmanager` and the emulator disagreed about where AVDs live, simulator preferences needed more than 30 seconds, `ui:` assertions needed more than the 2-second default step limit, and the final simulator screenshot needed more than 30 seconds. The emulator output now goes to `<actor>-emulator.log`, and the live tests print each step's result. The iOS job on macos-26 passed every scenario step at `afda2d5`. In later runs, the first `launch_app` on a fresh runner exceeded 30 and then 60 seconds, while the saved screenshot showed the app ready, which suggests the cold start of idb's companion. At the owner's request the workflow was removed and app actor tests now run locally only. In the same run, the v0.2 `android_live` test failed once on pixel_5 because Settings did not stay in front. It had passed on the five earlier runs of this branch.

Two real-runtime problems were found and fixed on the way:

- A new simulator copied the host's Zhuyin input source, so `idb ui text Ada` typed `Aㄎ ㄇ`. The runner now sets an English locale and a US keyboard on each simulator before installing the app.
- In 2 of the first 6 iOS runs, typing failed with `The simulator's accessibility service named no frontmost application`, because `simctl launch` returns before the app is in front. `launch_app` now ends only when idb can read the tree, retrying for about 10 seconds. The next 8 runs and the live test all passed. The failure was found because failed tools now report the last line of their stderr.

idb starts one `idb_companion` per simulator and never stops it, even after the simulator is deleted. Probing left five running. They were stopped, and teardown now stops the companion for its own UDID and checks that it is gone.

Each new rule was checked by breaking it and confirming a test failed: ambiguous selectors, the tap before typing, devices stopping before resources, quarantine of a device that will not stop, no steps after a failed boot, `ui:` assertions reading the live tree, final evidence, the text alphabet, links inside bundles, selectors with two fields, UI operations on cashiers, `ui:` sources on cashiers, and the launcher component check. The first pass showed that two loader tests passed for the wrong reason, because the edited steps failed other rules first, and one negative world case failed only on a YAML comment. Those tests were rewritten. The `outside package` check for app paths is unreachable, because the component rules reject `..`, absolute paths and symlinks first, as for scenario paths.

The PR #4 binary built from `f37d2f2` and the new binary each ran the six restaurant scenarios three times. Exit codes, statuses, report keys, steps, journal event types with `actor_id` and `causation_id`, the manifest's world, adapters and fidelity, assertions and cleanup matched in every run.

An independent read-only review found no shell injection path, no runner borrow held across an await and no parity break. It confirmed four defects, all now fixed with tests that fail when the fix is removed:

- A boot that failed and then could not clean up dropped the cleanup error, so a leaked device was never reported. It is now quarantined and fails the run, even when the boot was cancelled.
- A failed Android boot could send `emu kill` to another instance that had taken the port. Shutdown now skips an emulator that already exited, and confirms that ADB no longer lists the serial.
- An ambiguous match that the scenario expected still added to `errors`.
- A tool that overflowed its output limit was reported as a timeout after the full deadline. stderr now drains on its own task and keeps a 4 KiB tail, and overflow is reported at once. A test caught that the first version kept the head of stderr rather than its last line.

Following its open questions, `simctl create` is no longer cancellable, because a create killed midway may still finish. Typed text, packages and bundle IDs may not start with `-`, which a tool would read as an option. iOS boot uses one `bootstatus -b` call within `boot_timeout_ms`. Install and Android preparation after boot have their own limits. Not addressed: whether CoreSimulatorService finishes a create whose client timed out after 60 seconds, and whether a force-killed Android launcher leaves QEMU running. The ADB check above catches the second case as a quarantined cleanup.

Not covered: live Android runs on this host, the `world-both.yaml` scenario for the same reason, hosted CI for app actors (removed), Windows and Linux hosts for iOS (unsupported), physical devices, scrolling, clearing text, system dialogs, device logs, cancellation during a live boot, and apps other than the fixture. cargo-deny is not installed locally, and no Rust dependencies were added.

# MVP · Scroll and swipe for app actors · 20 December 2026

Codex (`gpt-6.3-astra`) implemented the change from a written spec, at the owner's request. Claude read the diff, ran every check below, and fixed the review findings.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 87 passed, 0 failed, 4 ignored (live device tests) |
| `ios_greeter_end_to_end` on a local iPhone simulator | Passed 4 times. The last run had all three scenarios: `greet` PASS, `scroll` PASS, the negative scenario FAIL as expected. No simulator or idb companion was left behind |
| Android Greeter APK build (`app-src/android/build.sh`) | Built; the resource table lists all 40 row IDs |

Last live `scroll` run, step durations: `launch_app` 10.9 s, `scroll_to row-40 down` 5.7 s, `swipe down` 1.5 s, `scroll_to name up` 2.3 s (it swiped, see below), `scroll_to row-99 down` ended with outcome `error` after 8.3 s (end of content, not the 30 s step timeout). The final UI tree has `row-40` at y = 788 on an 874-point screen and `name` at y = −1082, so the content really moved.

Findings fixed during verification:
- The first scenario swiped down twice. That already brought the name field back, so `scroll_to name up` finished in 0.4 s without swiping. One swipe is used now, and the step takes over 2 s.
- The iOS parser failed the whole dump when the `Application` row was missing. That turned a transient dump into an immediate `runtime_unavailable` for `tap`, `wait_for_element` and `ui:` assertions, which kept polling before. The screen frame is now optional and only `swipe` without a selector and `scroll_to` require it. Same on Android.
- An added test covers a direction variable that resolves to a bad value. Changing the value to `up` makes the test fail.
- Removing the `one_last_row` assertion made the run INCONCLUSIVE (a run needs an assertion), so it is back, with a comment that the `scroll_to` outcome is what shows the row was on screen.

Not verified: Android swipes and scrolling. The local emulator cannot boot on macOS 27.3. Whether a 500 ms `input swipe` flings past a mid-list target is unmeasured (ADR 0006 notes it).

Follow-up from an independent Claude review of that commit (two low-severity findings, both fixed):
- iOS `launch_app` ended on the first dump that parsed, even one without the screen frame, so a `scroll_to` right after launch could end at once with `runtime_unavailable`. Both screen gestures now read again every 250 ms until a dump has the frame, within the step's `timeout_ms`.
- A runner test with a fake device that never reports a screen frame shows that `wait_for_element`, `tap` and an element `swipe` still succeed, and that a screen `swipe` and `scroll_to` time out without swiping. Restoring the immediate error makes it fail.

After the fix: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` passed, `cargo test --workspace --locked` gave 88 passed, 0 failed, 4 ignored, and `ios_greeter_end_to_end` passed on a local iPhone simulator in 243 s with no simulator or idb companion left behind. A second independent review found no defects.

# MVP · Scroll and swipe on Android through Simee · 20 December 2026

The tree of this branch merged with `main` after #6 was tested locally. `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` passed. `cargo test --workspace --locked` gave 105 passed, 0 failed, 4 ignored. `android_greeter_end_to_end` with `WORLDSPINDLE_ANDROID_RUNNER=simee WORLDSPINDLE_AVD=ws_simee_golden` ran `greet`, `scroll` and the negative scenario in 124 s and passed. Afterwards ADB listed no device and no `emu` or QEMU process was left. This closes "Not verified: Android swipes and scrolling" from the scroll entry. Whether a 500 ms `input swipe` flings past a target in the middle of a list is still unmeasured; the fixture's `scroll_to row-40` and `scroll_to name up` did not overshoot.

A separate run measured mid-list targets on the same Simee setup. It used `sim-cli` at `429bd01` (this branch rebased on #6, before `9fe45b1` was merged in) and the Greeter APK built from #6's app source, which is unchanged since. A temporary package outside the repo (not committed) scrolled down to `row-12`, `row-20` and `row-27`, then up to `row-8`. Each step returned `ok` in 2.3 to 5.6 s, and the `ui:phone` assertions for `row-12` and `row-8` observed one on-screen match each, so the run was PASS. UIAutomator lists only on-screen rows; the final tree held `row-6` to `row-20`, about 13 rows of 96 px. No target was skipped, so in this run a 500 ms swipe did not fling past a mid-list row. This is one run on one device profile, not a bound for faster devices. The clone was deleted. In an earlier `android_greeter_end_to_end` run from this session, `scroll_to row-40` took 13.8 s, `scroll_to name up` 9.2 s, and `scroll_to row-99` ended with `error` after 21.6 s, at the end of the content and before its 30 s timeout. That test needs `ANDROID_HOME` set for its ADB check.

# MVP · clear_text for app actors · 20 December 2026

Claude implemented it. The design follows Maestro's `eraseText` (Apache-2.0), but deletes both before and after the cursor, by the length the tree shows.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 110 passed, 0 failed, 4 ignored (live device tests) |
| `ios_greeter_end_to_end` on a local iPhone simulator | Passed twice: `greet`, `scroll`, `clear` PASS, the negative scenario FAIL as expected. `clear_name` took 7.4 s and 6.0 s |
| `android_greeter_end_to_end` through Simee (`ws_simee_golden`) | Passed: `clear` gave `Hello, Bob`, `clear_name` took 17.6 s |

The first live iOS run of the first version failed: clearing "Ada Lovelace" left "Ada ", so the greeting read "Hello, Ada Bob". The same idb commands emptied the field every time when run by hand on a scratch simulator, with or without a pause after the tap. The deleted count (8) matches a tree read of "Ada Love" taken before the typed text had settled. The journal does not record the count, so this is inferred. The step now counts from a read that matches the one 250 ms before it, and repeats until a pass changes nothing. Removing the settle step, or the repeat, makes a runner test fail. A second Claude session was running live device tests on the same host at the time.

Two independent Claude reviews found no correctness defects. The fixes they suggested were applied: a misplaced doc comment, an overflow in the test-only fake, and a test comment.

Not verified: a field whose cursor lands mid-text on a real device. The fixture's tap lands past the end of the text, so the forward-delete path is covered only by the fake and by the Android command test. iOS key commands have no command-level test. Secure fields and fields that show less than they hold are documented limits.

# MVP · press_back for Android app actors · 20 December 2026

Claude implemented it. iOS has no system back button, so the loader rejects `press_back` on `ios-app` actors.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 113 passed, 0 failed, 4 ignored (live device tests) |
| `android_greeter_end_to_end` through Simee (`ws_simee_golden`) | Passed: `greet`, `scroll`, `clear`, `back` PASS, the negative scenario FAIL as expected. `back` read `Back pressed`, and the adapter listed `press_back` |
| `ios_greeter_end_to_end` on a local iPhone simulator | Passed (`greet`, `scroll`, `clear`). It does not run `back` |

Removing the loader's Android-only check, or changing the key code, makes a test fail. One independent Claude review found no defects. On its suggestion, the back scenario now waits for the screen before pressing back, so a key sent before the window takes input cannot be lost. Android was run twice after that change. The first run failed only in the test's own leftover check: another session's Simee clone had taken `emulator-5554` after this run's emulator exited, and the check looks only at whether the serial is listed. Run again once no other emulator was running, it passed in 154 s with no device left. The check could compare the AVD name behind the serial; that is not done here.

Not verified: back with an open soft keyboard, which Android uses to close the keyboard first. Back on an app that uses predictive back (`enableOnBackInvokedCallback`) was not tried; the key is the same.

# MVP · Device logs in run evidence · 20 December 2026

At the owner's request, Codex (`gpt-6.3-astra`) wrote three slices in parallel, one worktree each, against an interface Claude committed first (`5a00e57`): Android, iOS, and the runner with the fake device. Claude read each diff, merged them without conflicts, wrote the docs, tightened the live checks and ran everything below.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 122 passed, 0 failed, 4 ignored (live device tests) |
| `ios_greeter_end_to_end` on a local iPhone simulator | Passed. Each scenario's `phone-device.log` held `Greeter[` lines: 1,215 to 4,011 lines, at most 837 KB |
| `android_greeter_end_to_end` through Simee | Passed. Each log mentioned `dev.worldspindle.greeter`: 6,051 to 23,910 lines, at most 3.5 MB |

Findings during verification:
- With `-t 20000`, Android dumps reached 31,344 lines and 4.7 MB, so `-t` applies to each log buffer, not in total. That was too close to the 8 MiB limit, which would turn a passing run into an error, so the count is now 6,000. The largest dump was then 23,910 lines, which is still more than three buffers of 6,000; which buffers logcat reads on this image was not checked.
- A review found that the live check for a non-empty log could not catch a wrong iOS process filter, because `log show` prints a header even when nothing matches. The live tests now require the app's own lines.

One independent Claude review found no code defects. Not verified: `logcat -c` failing just after boot, which some images reportedly do (it is a boot error here, with normal cleanup); a `plutil` failure leaving no simulator, checked only by reading the code because the tool paths cannot be faked; and very chatty apps nearing 8 MiB.


# MVP · Permissions and system dialogs · 20 December 2026

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 111 passed, 0 failed, 4 ignored (live device tests) |
| `ios_greeter_end_to_end`, iOS 27.0 simulator | Passed: `greet`, `scroll`, `permission_preset`, `permission_dialog_ios` PASS, the negative scenario FAIL as expected. Every run deleted its simulator and stopped its idb companion |
| `android_greeter_end_to_end` through Simee (`ws_simee_golden`, API 36) | Passed: `greet`, `scroll`, `permission_preset`, `permission_dialog_android` PASS, the negative scenario FAIL as expected. Every clone was deleted and ADB listed no device afterwards |

After rebasing onto `main` with #8 and #9 (`clear_text`): `cargo test --workspace --locked` gave 117 passed, 0 failed, 4 ignored. `ios_greeter_end_to_end` (616 s) and `android_greeter_end_to_end` through Simee (193 s) both passed with `greet`, `scroll`, `clear`, `permission_preset` and the platform's dialog scenario PASS and the negative scenario FAIL as expected. Every simulator and clone was deleted.

After a second rebase onto `main` with #11 (`press_back`) and #12 (device logs), 21 December 2026: `cargo test --workspace --locked` gave 129 passed, 0 failed, 4 ignored. `ios_greeter_end_to_end` passed in 705 s. `android_greeter_end_to_end` through Simee passed on the third run in 268 s, with `greet`, `scroll`, `clear`, `back`, `permission_preset` and `permission_dialog_android` PASS and the negative scenario FAIL as expected. The two earlier Android runs failed in code this change does not touch: once `clear_name` reached its 20 s limit, and once the `back` run's log held no Greeter lines, because system messages filled the 6,000 lines logcat keeps per buffer. No clone was left behind.

Probes before the design (Greeter fixture, which asks for location when Locate is pressed):
- iOS: idb `describe-all` listed the alert's `Allow Once`, `Allow While Using App` and `Don’t Allow` buttons, and no app elements while the alert was up. `idb ui tap` on a button dismissed it. `simctl privacy grant`, `revoke` and `reset` gave "Location allowed", "Location denied" without a dialog, and the dialog again.
- Android: the UIAutomator dump listed the permission controller dialog. `pm revoke` alone let the app ask again; revoking and setting `user-set user-fixed` gave "Location denied" without a dialog; clearing those flags brought the dialog back. `pm grant` of an undeclared permission (`CAMERA`) exited 0 and changed nothing, which is why Android reads `dumpsys package` back. The deny button's ID changed from `permission_deny_button` to `permission_deny_and_dont_ask_again_button` after a first refusal; its text stayed `Don’t allow`.

Live step times: iOS `permission_dialog_ios` tapped `Allow While Using App` in 1.0 s and `Don’t Allow` in 0.5 s; Android `permission_dialog_android` tapped `permission_allow_foreground_only_button` and `Don’t allow` in 2.8 s and 2.4 s.

Findings fixed during verification:
- The first Android run failed `permission_dialog_android` at `launch_app` with `location: ask`: "does not request ACCESS_FINE_LOCATION". On a fresh install, a requested permission in its default state is not in the `runtime permissions` list. Declaration is now read from `requested permissions`, and a missing runtime entry counts as not granted. A unit test covers it, and treating a missing entry as granted makes that test fail.
- A first iOS live run overlapped with mutation builds of `sim-cli`, which the live test runs per scenario, so its result was discarded and the test was run again with no builds alongside.

One Claude code-reviewer found no blocking defect. Fixed from its findings:
- `location` required both fine and coarse names, so an app requesting only coarse location would fail. Android now sets only the names the app requests (unit test with a coarse-only dump), and `contacts` and `calendar` include their write permissions on the same terms.
- The `dumpsys` section parser ended a list at the first line not starting with a lowercase letter. It now ends at a line indented no deeper than the heading; a test adds a capitalised permission name.
- Two doc comments had moved to the wrong functions, and a loader check duplicated the schema's non-empty rule and could never fail; the check was removed.
- Selector text starting with `$` is read as a variable; SWS.md says so.

Left as documented limits: Android permissions on emulators with several users, and whether `deny` stops a dialog for an app that requests write permissions too.

Mutations caught: dropping the iOS camera/notifications check, the runtime-section bound in the `dumpsys` parser, the widened selector text, the runner's `permit` call, and the fake's undeclared-permission error.

Not verified: permissions other than `location` on devices (the mappings follow each platform's documented names); notifications on Android API 32 and earlier, where `POST_NOTIFICATIONS` does not exist; dialog labels in other OS versions or languages. A pre-existing Simee unit test, `no_matching_serial_at_deadline_is_a_lookup_error`, failed 4 of 20 runs on `main` and 1 of 20 here; it is unrelated to this change.


# MVP · A real Flutter app · 21 December 2026

The owner's first real-app trial: a private Flutter shop app (Flutter 3.47.9, debug builds) against its local Supabase stack, with phone sign-in through the stack's fixed test number. The scenarios stay outside this public repo. Each fix below came from a step that failed on a device; ADR 0009 lists them.

| Check | Result |
|---|---|
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo test --workspace --locked` | 129 passed, 0 failed, 4 ignored (live device tests) |
| Shop `sign_in` | PASS on an iOS 27.0 simulator and on Android API 36.1 through Simee |
| Shop `sign_in_wrong_code_negative` | Fails as expected on both: the app shows its wrong-code message and no profile |
| Shop `order_ios`, `order_android` | PASS on both: three beads, save, checkout, place order, confirmation shown. Each run added one order to the local database (RM 44.00, `pending_payment`, the typed delivery details) |
| `ios_greeter_end_to_end` | Passed in the final run. An earlier run failed once in `clear`: `clear_name` took 20.0 s against its 20 s limit |
| `android_greeter_end_to_end` through Simee | Passed |

Mutations caught by the new tests: tapping without waiting for a still frame (tap at `y` 55 instead of 25), tapping an empty frame (tap at 0, 0), and treating an empty frame as visible.

Measured cost: each tap reads the tree once more. The iOS Greeter's `clear_name`, run alternately on `main` and this branch on the same loaded host, took 9.3 s and 12.9 s on `main`, and 11.0 s and 16.2 s here.

Found outside Worldspindle:
- The Godot game tried first exposes no accessibility elements at all, so it cannot be driven by selectors.
- A debug Flutter build rendering with Impeller (OpenGLES) never drew a frame on Simee's emulator GPU. With Impeller off in the test build's manifest it drew in 5.4 s. The app's own repository was not changed.
- On iOS, typed text was not autocorrected in the cases tried, so the simulator's autocorrect setting is left alone.

Not verified: iOS native multi-line fields (idb may call them `TextArea`, which is not treated as a text field), the keyboard covering a field (scenarios close it first), and the Android dump retry against a dump that stays empty.

After rebasing onto `main` with #10 (permissions), 21 December 2026: `cargo fmt`, `clippy -D warnings` passed; `cargo test --workspace --locked` gave 136 passed, 0 failed, 4 ignored. Android through Simee (`ws_simee_golden`): `permission_preset` and `permission_dialog_android` PASS, so settled taps work on the permission dialog; `greet`, `scroll`, `clear` and `back` PASS in one run, whose log check then failed on missing Greeter lines (the logcat limit noted under #10). Earlier runs on the same host failed in UIAutomator timeouts at different steps, while one `main` run passed. `clear_name` took 19.1 s against its 20 s limit (17.0 s on `main`). iOS was not run: `simctl` hung on this host, which needs `xcodebuild -runFirstLaunch`.

# MVP · Parallel boots · 21 December 2026

A run now boots all its app actors at the same time and records them in actor order. SDK emulator ports are reserved process-wide, so two concurrent SDK boots cannot pick the same port.

`cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` passed. `cargo test --workspace --locked` gave 150 passed, 0 failed, 4 ignored. `boots_overlap` counts how many of three 300 ms fake boots are in flight at once and expects 3; when `join_boots` was changed to await the boots one by one, the peak was 1 and the test failed. An earlier wall-clock version of the test failed on the hosted runner, so the test no longer measures time.

Live, macOS with Simee (`ws_simee_golden`) and an iOS simulator, alternating `main` and this branch on `both_platforms_in_one_world`, each run started at load under 15:

| Run | Status | Run time | Steps | Boot and teardown |
| --- | --- | --- | --- | --- |
| main | TIMEOUT at `i_greet` | 130.4 s | 90.9 s | 39.5 s |
| branch | PASS | 142.4 s | 89.7 s | 52.7 s |
| main | PASS | 146.2 s | 99.8 s | 46.5 s |
| branch | PASS | 116.2 s | 82.4 s | 33.8 s |

`android_greeter_end_to_end` on the branch passed. The live runs were measured before the rebase onto `main` with #13 and #14; the boot code did not change in the rebase. Load rose to between 300 and 530 during every run, so the timings are noisy and show no reliable boot speedup on this host. Earlier runs, while other sessions' simulators and builds kept the load above 300, failed on both `main` and this branch.

Limits: a failed boot does not cancel the other boots of the run. An SDK emulator and a Simee clone booting together can still race for a port, because Simee picks its own.

# MVP · Acceptance run on `main` · 21 December 2026

The first MVP is end-to-end scenarios on the user's own app builds, on an Android emulator and an iOS simulator. This run checked it on `main` at `b545b75` (after #10, #13, #14 and #15), on macOS with an iOS 27.0 simulator and Android API 36.1 through Simee (`ws_simee_golden`). Each step started at a host load under 20 with no other emulator running.

The real app is the owner's private Flutter shop app (debug builds) against its local Supabase stack, as in the earlier trial; its scenarios stay outside this repo. Both builds were checked to point only at the local stack (`127.0.0.1:54321` on iOS, `10.0.2.2:54321` on Android).

| Check | iOS | Android (Simee) |
| --- | --- | --- |
| Shop `sign_in` | PASS, 99 s | PASS, 60 s |
| Shop `sign_in_wrong_code_negative` | As expected: `rejected` PASS, then `profile_shown` TIMEOUT (exit 2), 75 s | As expected on the rerun, 59 s |
| Shop `order_ios` / `order_android` | PASS, 128 s | PASS twice on the rerun, 138 s each; first run TIMEOUT |
| `ios_greeter_end_to_end` / `android_greeter_end_to_end` | PASS, 424 s | PASS, 263 s |
| `both_platforms_in_one_world` | PASS twice on the rerun; first run TIMEOUT at `a_wait` | |

Each order run added one order to the local database. No simulator or emulator clone was left behind.

The failures in the first pass, and what they were:
- Android `sign_in_wrong_code_negative` stopped at `type_code`: the app showed its "couldn't send the code" message. The local auth server's log shows `429` for a code request 55 s after the previous one; it allows one request per phone number per 60 s. Runs that sign in must be at least 60 s apart.
- Android `order_android` stopped at `name_design`: the `Save and order` tap reported `ok` and the screenshot shows the settled design screen, but the app did not open its next screen. Not reproduced in two reruns. Worldspindle cannot tell a tap the app ignored from one it handled; a step that waits for the next screen catches it, as here.
- `both_platforms_in_one_world` timed out on the Android `a_wait` once and passed twice on the rerun.

Not covered: physical devices, Godot or other games without accessibility elements, and hosts other than macOS on Apple Silicon.

# MVP · Boot cancel and port split · 22 December 2026

A boot that fails now cancels its sibling boots, and SDK emulators (console ports 5554 to 5616) and Simee clones (`SIMEE_EMU_PORTS=5618-5680`) use separate ranges. Codex (`gpt-6.3-astra`) implemented both slices at the owner's request; Claude merged, reviewed and verified them.

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean. `cargo test --workspace --locked`: 156 passed, 0 failed, 4 ignored.
- Runner tests on the fake device cover: siblings cancelled after a failure, with `cancelled after <actor> failed to boot` in the journal; a run cancel; all boots succeeding; a leak that triggers the cancel; and a sibling that leaks while being cancelled. The last one failed before its fix (the run blamed the sibling).
- Live on macOS, Simee 0.5.1: a throwaway clone booted with `SIMEE_EMU_PORTS=5618-5680` came up as `emulator-5618`. `android_greeter_end_to_end` PASS (256 s) and `both_platforms_in_one_world` PASS (114 s), both on `emulator-5618`.
- Not covered live: a world mixing an SDK actor with a Simee actor (the SDK emulator cannot boot on this host), and a real device boot failing while a sibling boots.

# MVP · Ignored taps, the iOS keyboard, multi-line text and load-scaled live timeouts · 22 December 2026

Three slices, implemented in parallel by Codex (`gpt-6.3-astra`) at the owner's request; Claude probed the iOS keyboard live, merged, fixed the review findings and verified.

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean. `cargo test --workspace --locked`: 178 passed, 0 failed, 4 ignored.
- Live probe (iOS 27.0, idb `describe-all`): with the keyboard open, keys carry the `KeyboardKey` trait and suggestions `AutoCorrectCandidate`; the keyboard's top was y=546 of 874. A live run then showed that iOS also drops the elements the keyboard hides from the tree, so the first version, which looked for a covered element, timed out at `type_city`. The runner now also scrolls for a target that stays missing while the keyboard is up, and the fake device hides covered elements the same way.
- `ios_greeter_end_to_end`: PASS (711 s, timeout factor 2.4 at load 24 on 10 CPUs). It ran all eight scenarios, including `greet` with `expect_change`, `multiline_ios` (the notes field reads `first line\nsecond line`) and `keyboard_ios` (`type_city` 11.2 s; city `Paris`, `From Paris`, name still `Ada`). An earlier run had read `first line\nsecond li` straight after typing; `type_text` now ends once the field reads the same twice.
- `android_greeter_end_to_end`: PASS (282 s) and `both_platforms_in_one_world`: PASS (134 s) on the same branch before the last keyboard change, which touches only the iOS path. Load was 22 to 500 during those runs, with timeout factors of 2.2 to 4.
- Unit tests cover a tap the app ignores once (retapped) or always (outcome `error`), the loader rules for `expect_change`, a field under the keyboard, a pinned one (error after three swipes), an overshooting scroll (fails without its fix), newline typing on Android (`input keyevent 66` between lines), and the load parsing and scaling.
- Not covered: an app that ignores a tap on a real device (only the fake), the keyboard on Android (its UI dump has no IME window), and iPad or landscape keyboards.

# MVP · CI suite, JUnit and secrets · 22 December 2026

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed. `cargo test --workspace --locked`: 191 passed, 0 failed, 4 ignored (the live device tests).
- `apps/cli/tests/suite.rs`: `run --all --junit` on the restaurant example exits 1 with `SUITE restaurant_lab_v01: 2 run, 1 passed, 1 failed, 0 other`, and the JUnit file has `tests="2" failures="1" errors="0" skipped="0"`. Neither `--scenario` nor `--all`, or both, exits 2. A `{secret_env}` order ID that is not set exits 2 with `is not set`. Once it is set, the run passes, no file of the run and nothing on stdout holds the secret, and `[secret:1]` is written. A load error that would quote the secret shows `[secret]`.
- The runner tests use a secret with `"` and `\` and check every non-PNG artifact (report, lock, both journals, UI dump, device log) for the raw and the JSON-escaped form. A first version masked UI dumps after JSON escaping, so this secret got through (found in review). Waits and journal `count_equals` and `equals` assertions still match through the mask.
- Mutation checks: with masking removed from the journal, from device artifacts, from wait filters or from journal assertions, a test fails each time.
- The loader tests cover a secret that starts with `$` (used as written, not as a reference), a value with a trailing newline (rejected), one shorter than 4 characters and an unset variable. A `/bin/sh` test types injection strings through the Android shell quoting as literal text.
- `android_greeter_end_to_end`: PASS (355 s, timeout factor 1.0) with the new `symbols` scenario, which types `P@ss w0rd!#&'"`;|<>(){}[]*?~^=+%$HOME\` and reads it back unchanged.
- `ios_greeter_end_to_end`: the first two runs failed at `password_shown`, because iOS smart punctuation typed `'"` as `’”`. Writing `SmartQuotesEnabled` and `SmartDashesEnabled` under `com.apple.Preferences` had no effect. Under `com.apple.keyboard.preferences` it worked: PASS (814 s, timeout factor 4 at load 57 to 182).
- Not covered: a secret the app transforms or truncates (stored as the app wrote it), secrets in screenshots, and a CI host running a suite on real devices.

# MVP · Backend outcome checks · 22 December 2026

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed. `cargo test --workspace --locked`: 201 passed, 0 failed, 4 ignored (the live device tests).
- The built CLI ran the restaurant recovery scenario with two added `http-json` resources, against servers not written for this project's tests: Python's `http.server` (a static JSON file, on `127.0.0.1`) and Node's `http` module (chunked replies, on `::1` only, behind a bearer token, with the row present from the fourth read). Both assertions passed, the Node one after 862 ms. The server echoed the token, which was stored as `Bearer [secret:1]` and found in no file of the run. With a wrong token the run ended `ERROR`, exit 2, with `HTTP status 401, expected 200`.
- Tests cover all three body framings, split replies, truncated, oversized, malformed and non-JSON replies, redirects, a wrong value (`FAIL`), a duplicate (`FAIL`), a missing row (`INCONCLUSIVE`), a server that never answers (`TIMEOUT`), and the loader's refusal of hosts, URLs, other methods, header injection and client-set headers.
- An independent review reproduced six defects, now fixed. Five have a test: a secret returned as a JSON number was stored unmasked, a filter on `status` matched `payload.status`, the last read came up to 250 ms early, a corrupt chunk line and conflicting `Content-Length` values were accepted, and `2450.00` did not equal `2450`. The sixth, an error that quoted a reply header, was a one-line change.
- Not covered: a device run whose app writes to the backend being read. The Greeter fixture has no backend.

# MVP · Greeter orders reach a backend on real devices · 22 December 2026

This closes the gap left by the backend outcome checks entry: the app now writes to the backend that the scenario reads.

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed. `cargo test --workspace --locked`: 201 passed, 0 failed, 6 ignored (the live device tests, two of them new).
- `ios_orders_reach_the_backend`: PASS (172 s, iOS 27.0, load 217, timeout factor 4). `android_orders_reach_the_backend`: PASS (93 s, Simee, load 498, timeout factor 4). In `order`, the app posted the order and the backend held exactly `{"customer":"Ada","total_minor":2450}`. No file of that run holds the backend's token. In `order_lost_negative`, the screen check passed on `Order received` and the backend check failed with 0 orders, exit 1.
- The Send button changed the fixture's layout, so the existing live tests ran again: `ios_greeter_end_to_end` PASS (1164 s), `android_greeter_end_to_end` PASS (339 s), `both_platforms_in_one_world` PASS (135 s). The changes after those runs were a stricter negative check, timeout scaling for assertions and `mkdir -p` in the build scripts. Only the two orders tests ran again after them.
- An independent review found that a mistyped name could have passed as a lost order. The live test now also checks that only Ada's order is stored.
- Not covered: the orders tests on the SDK emulator (Simee only) and in hosted CI.

## MVP · A private shop app's orders reach its backend · 22 December 2026

The owner's private Flutter shop app ran against its local Supabase: sign in with a one-time code, design a product, check out. `http-json` checks then read the orders table. The worlds stay outside this public repository.

- **iOS 27.0 simulator and Android through Simee: PASS on the final code.** No order for the run's unique recipient before checkout; exactly one after it, with the expected total, item total, status, address and phone. A direct database query showed the same rows. The service key did not appear in the run directories.
- **Defect found and fixed:** `type_text` timed out when a one-time-code page submitted itself on the last digit, because it waited for a field that had gone. It now also ends when no text field matches the selector and the remaining fields have settled. Two new runner tests fail without the fix.
- **Seven earlier attempts:** one more iOS pass, before the review fixes, and six that did not pass. One iOS timeout was the defect above. Two iOS timeouts and one Android timeout came at a 10 s limit while the number was typed; the two iOS runs ended with the host CPU at 0% to 2% idle. Two Android runs ended with `UIAutomator: command timed out`, one of them with the host about 55% idle, so that cause is not settled.
- Android step limits were raised to 30 s: each UI read takes about 2 s on Simee, and typing took up to 14 s.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked`: 203 passed, 0 failed, 6 ignored.
- Not covered: the Greeter live tests on this change, the Android SDK emulator, and hosted CI for the shop app.

## MVP · Stalled Android screen reads are repeated and reported · 23 December 2026

- **Frozen reads, Simee: PASS** (sign-in on the private shop app, host load 2.84 at start, 3.09 at end). A test `adb` wrapper froze the 4th and 9th copy of the UI tree for 60 s. The run passed, and `screen_read_retries` listed `read UI hierarchy timed out` twice.
- **Shop order with backend checks, Simee: PASS** (load 3.15 at start, 2.72 at end), against a disposable local Supabase, not the owner's database. Exactly one order stored with the expected total, item total, status, address and phone. No retries were needed.
- **Earlier failures:** the first frozen-read attempt failed at launch with `am start: launch not confirmed`. The cause was the test build, not this change: the rebuilt shop app had lost its Impeller opt-out, and with Impeller it draws no frame on the Simee emulator, so UIAutomator returns `null root node`. On 22 December an order run failed with empty screen reads on an overloaded host (load around 900). That cause is not confirmed and this change does not address it.
- **Not proven:** the cause of the original `UIAutomator: command timed out` hang. The live run shows recovery from an injected stall only.
- An independent review found that a cancelled read whose cleanup failed was repeated, which hid the leaked directory. Fixed and tested; the live runs above came before that fix, which only changes the cancelled path.
- The Greeter Android live test passed on 22 December on this branch, before today's review fix.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked`: 208 passed, 0 failed, 6 ignored.

## MVP · Android screen reads leave no files on the device · 23 December 2026

- **Change:** UIAutomator prints the tree over one ADB command instead of saving it, so a read that a step deadline or Ctrl+C drops has nothing to leave behind.
- **Same tree, Simee, API 36:** seven rounds of the old and new reads on Android Settings gave byte-identical trees (median 2.08 s and 1.98 s).
- **Killed reads, Simee, API 36:** `adb` was killed 0.3 s or 0.9 s into eight reads. The next read worked each time, and no file or UIAutomator process was left.
- **Live capture test, Simee, API 36: PASS.** Greeter Android end-to-end test, Simee: **PASS** (321 s, host load 4.8 at start, 5.3 at end). Only documentation changed after these runs.
- `cargo fmt --all` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked`: 207 passed, 0 failed, 6 ignored. An independent review found no code defects and three outdated lines in `docs/ANDROID.md`, now fixed.
- **Not covered at the time of writing:** API 35, which the CI emulator jobs run, and the private shop app on this change.

## MVP · Slim iOS simulators · 23 December 2026

M1 Max, 64 GB, macOS 27.3, Xcode 27.3, iOS 27.0 (24A434), iPhone 18 Pro, Greeter. Other agents were building and booting devices on the same Mac, so the times below are not a speed comparison.

- **Greeter iOS end-to-end test, `services: slim`: PASS**, three runs of nine scenarios each, every one on a fresh simulator (833 s, 502 s and 507 s; 1-minute load at start 257, 138 and 80). They cover install, launch, taps, typing, scrolling, clearing, the keyboard, preset permissions, both answers to the permission dialog, app restarts, screenshots and app logs. All 27 reports record `services_off: 102`. The first run, and the first orders run below, came before a small cleanup of the code that writes the file.
- **Orders reach the backend, `services: slim`: PASS** twice (193 s and 129 s, load 115 and 201 at start).
- **Greeter iOS end-to-end test, `services: full`: PASS** (940 s, load 80 at start, 552 at end), one run.
- **Two simulators in one run, slim and full: PASS**, two runs each. Both apps were driven in parallel and each showed its own greeting.
- **Memory** is the physical footprint from `top`, summed over the simulator's `launchd_sim` process tree and its idb companion, read about 35 s and 55 s after the greeting appeared. Host helpers are the CoreSimulator processes shared by all simulators; they used 57 to 70 MB with none running.

| Run | Slim | Slim host helpers | Full | Full host helpers |
| --- | --- | --- | --- | --- |
| One simulator, run 1 | 836, 840 MB | 233, 233 MB | 2,424, 2,537 MB | 371, 371 MB |
| One simulator, run 2 | 835, 833 MB | 235, 233 MB | 2,368, 2,395 MB | 373, 371 MB |
| Two simulators, run 1 | 1,575, 1,626 MB | 402, 403 MB | 5,227, 4,274 MB | 1,015, 696 MB |
| Two simulators, run 2 | 1,576, 1,621 MB | 401, 401 MB | 4,320, 4,550 MB | 715, 695 MB |

- **What else works in slim mode.** A throwaway probe app, not in this repository, was driven by hand in one slim and one full simulator, with the same result in both. Keychain, pasteboard, HTTPS through a test root certificate, a web view, web sign-in, a location update, contacts, calendar, a local notification, `simctl push`, the photo picker and the share sheet all worked.
- `simctl boot --disabledJob` had no effect on iOS 27.0, so the list goes into `disabled.plist`. Each of the 102 services was seen running in a full simulator's launchd log.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked`: 216 passed, 0 failed, 6 ignored.
- **Independent checks.** A second agent repeated the memory measurement on fresh simulators: one slim simulator 687 to 850 MB in two runs, one full 2,217 to 2,918 MB in two runs (2.2 to 2.4 GB once settled), two slim at once 1,386 to 1,426 MB in one run. A code review found a fixed 30 s limit on the first command in a new simulator, a missing cancellation test and an omission in this entry. All are fixed. On the fixed code, in slim mode, the end-to-end test (538 s, load 44 at start) and the orders test (113 s, load 14 at start) passed once each.
- **Not settled:** in the quietest of those runs the whole Mac's memory use rose by 2.0 to 2.3 GB for one slim simulator, while its processes and helpers added up to about 1.0 GB. Other work on the Mac may explain it. Measure again on an idle Mac before promising how many simulators fit.
- **Not covered:** other iOS runtimes, iPads, 8 and 16 GB Macs, Flutter or React Native apps, remote push, background tasks and universal links.

## MVP · A proxy that loses one chosen reply · 23 December 2026

- **Change:** `http-fault-proxy` passes an app's HTTP traffic to its local backend and can lose the reply to the next request with a given method and path ([ADR 0012](docs/adr/0012-lose-a-chosen-reply.md)).
- **End to end, no device:** a test client that repeats an unanswered order leaves two rows in a test shop. The scenario sees the lost reply, then `count_equals: 1` fails and `count_equals: 2` passes. The fault is restored, the port is free again and the evidence holds no header or query.
- **Negative tests:** other methods and paths, an unreachable backend, a reply cut short, an app that hangs up first, tunnels, a busy port, and worlds with shared, chained or non-loopback targets.
- **New dependencies:** `hyper`, `hyper-util`, `http-body-util` and seven crates they need, all MIT or MIT/Apache-2.0, with no advisory in OSV on this date. No existing crate changed version.
- An independent review found no blocking defect. It found that optional `Upgrade: h2c` offers got a 501 and that a chunked GET body was lost; both are fixed and tested. A rare miscounted hang-up is documented as a limit.
- A second independent review found three low-severity defects, all fixed with tests that fail on the old code: trailers were lost, `gzip, chunked` reached the backend as plain `chunked`, and a client that half-closed lost its reply without being counted. Half-closing clients are now documented as a limit.
- `cargo fmt --all` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace` in two parts: 220 passed, 0 failed, 6 ignored. After the review fixes and merging the slim iOS change: `cargo fmt`, `clippy` and `cargo deny` clean, `cargo test --workspace --locked` 231 passed, 0 failed, 6 ignored.
- **Not covered:** any real app, emulator or simulator through the proxy.

## MVP · Smaller Android devices and doubled letters · 24 December 2026

M1 Max, 64 GB, macOS 27.3, Simee 0.5.1, API 36, Google Play image, Greeter. Memory is the emulator process's physical footprint without its untagged part, which counts some guest pages twice; Activity Monitor shows the figure in brackets.

| Golden | Peak memory | Live Android tests | `type_text`, median |
| --- | --- | --- | --- |
| 2,048 MB, as before | 2,373 MB (4,207) | 0 of 1: a doubled letter, see below | 13 s |
| 1,536 MB, Play services updated first | 1,887 MB (3,232) | **3 of 3** | 12.5 s |
| 1,024 MB | 1,356 MB (about 2,250) | 0 of 3: timeouts, most of them while typing | 24 s |
| 1,024 MB, 58 packages off | 1,339 MB (2,235) | 0 of 1: a tap timed out with "Gboard keeps stopping" on screen | 16 s |

- **1,536 MB: PASS.** Each run is the Greeter end-to-end test and the orders test, 10 scenarios on fresh clones: 382 s, 385 s and 385 s, load 5 to 6. No step timed out, and no clone updated Play services. These runs are on the final code. The other rows ran before the typing fix, at load 8 to 34.
- **1,024 MB is too small for this image.** A screen read takes 3.2 s instead of 2.2 s, and Android restarted the keyboard as the app opened in five of five runs.
- **The guide's steps, followed on a new AVD:** Play services had updated 55 s after boot, then the same live tests **passed** in one more run (398 s, peak 1,877 MB).
- **Doubled letter.** At 2,048 MB `Ada` was typed as `AAda` and the step passed. Freezing the keyboard for 4 or 7 seconds while typing `ada` gave `aada` five times out of five, and none in five with no freeze or 1 second. The greet scenario alone then passed six times out of six at 2,048 MB, so it is occasional. Without a freeze, on a device kept busy, it happened in 2 of 15 tries. Android logged its keyboard timeout in exactly those two.
- **With the fix, live.** `main` and this change ran the same scenario with the keyboard frozen for 7 seconds. In the round where the letter doubled, `main` timed out on `AAda`, and this change typed again and passed. In four more rounds with the log recorded live, `keyboard_stalled` matched Android's log each time: one stall, repaired, and three rounds without a timeout.
- An independent review found five defects in the first version of the fix, three of which could still pass wrong text. All are fixed, and a second check confirmed it.
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked`: 239 passed, 0 failed, 6 ignored.
- **Not covered:** apps other than Greeter, API 35, and a second device at the same time. After a stall, a step can be an error although the text is right: when an empty field's placeholder can't be told from a value (a native field with both a content description and a hint, or a Flutter field with a label and a hint text), or on a very slow device where the first stall is still in the log when the second typing is checked. A stalled Back press isn't handled.

## Hosted mirror check · Stalled device reads are retried · 24 December 2026

- **The failure.** Three hosted `Android 35 / pixel_tablet` jobs (runs 50634073882, 50754799345 and 51556630367, each on attempt 1) ended the same way: the mirror matched Settings, the check clicked Home, and one `adb exec-out screencap -p` passed its 12-second limit. That ended the check, although its wait had up to 35 seconds.
- **The change.** In `apps/cli/tests/android_mirror.py`, a screenshot or window-focus read that times out inside that wait now means "not ready yet". The wait is still 35 seconds, and reads are cut short near its end. The error counts the reads that got no answer. Other errors still fail at once.
- **Offline: PASS.** `python3 apps/cli/tests/android_mirror.py`: 5 passed, on macOS and in both hosted jobs. Four deliberate breaks (no retry, retrying every error, no cut-off at the deadline, skipping the frame comparison) each made the tests fail.
- **Hosted: PASS, but no stall occurred.** The tablet job passed six times out of six and the phone job once (run 51562184408), all with 0 stalled reads. So recovery from a stall is shown only by the offline tests. After Home, the tablet took 7 to 21 seconds to match and the phone 7. After those runs, only the wording of the deadline error changed.
- **Not proven:** why Android stalls there. The job logs hold no device log for that moment.
- An independent review found no blocking defects. It noted that a slow read cut off by the deadline was reported as timed out, so the message now says both.
