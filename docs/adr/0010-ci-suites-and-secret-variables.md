# ADR 0010 · CI suites, JUnit and secret variables

## Context
Business apps are tested in CI against staging backends with test accounts. A run took one scenario, so a pipeline had to loop over scenarios itself and read `report.json` to show results. Test-account passwords and tokens had to be written into scenario files, and every value a run saw went into the journal, the report, UI dumps and device logs as is. Typed text allowed only letters, digits, space and `_.,@-`, which rules out most real passwords.

## Decision
- `sim-cli run <world> --all` runs every scenario of the world, one at a time in ID order, each in its own run directory. The exit code is the worst run's. `--junit <file>` writes JUnit XML: `FAIL` is a failure, `CANCELLED` and scenarios left after Ctrl+C are skipped, and every other non-pass status is an error. The JUnit file is written by the CLI from the reports; the engine is unchanged.
- A variable may be `{secret_env: NAME}`. The loader reads `NAME` from the environment and fails if it is unset, shorter than 4 characters or holds a control character. Loading reads every scenario of the world, so `validate` and a single `run --scenario` need all of the world's secrets, because typed values are checked at load time. A secret's value is never read as a `$` reference, and load errors show `[secret]` for it.
- The runner masks each secret value as `[secret:N]` in the whole journal event before it is stored, in the report and lock before they are written, and in UI dumps, device logs and receipts. Byte artifacts are masked for the raw value and for its JSON-escaped form. Each secret gets its own number, longest first, so two secrets stay distinguishable and one that contains another is masked whole.
- The journal is also the event bus. Waits and `journal` assertions mask their filter keys and values, event type, field and expected value the same way before comparing, so a scenario can still wait on or assert an event that holds a secret. UI assertions read the live tree and compare unmasked; only what is written is masked.
- Screenshots are not masked. Secure fields are masked on screen by the OS, and editing pixels is out of scope.
- The iOS simulator boots with smart quotes and dashes off (`com.apple.keyboard.preferences`), so typed quotes stay straight. Verified on iOS 27.0: with them on, `'"` were typed as `’”`.
- Typed text may be any printable ASCII and newline. The Android driver single-quotes each line for the device shell, so shell characters are typed, not run. `%s` stays rejected because Android's `input text` reads it as a space, and no line may start with `-`.

## Consequences
- A secret shorter than 4 characters cannot be used: masking it would hide ordinary text across the evidence.
- A secret that the app transforms (hashed, base64, split across events) is not recognised and is stored as the app wrote it.
- A secret on a plain text field is visible in screenshots.
- Suites run scenarios one after another. Running scenarios of one world in parallel is not supported.

## Amendment · Exact journal matching

A mask can also occur as literal text, and a secret can coincide with an event key. SQLite still determines committed event order and supplies the wait cursor. The runner masks events before inserting them, keeping a private in-memory copy only of rows changed by masking. Waits and journal assertions read those originals for exact comparisons. Export reads only SQLite. This costs memory proportional to changed rows for the duration of a run.

Synthetic receipt bytes used to appear twice. Only the masked binary artifact is exported now, since a JSON array of byte values can reveal the original text even after string redaction.
