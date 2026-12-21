# Running scenarios in CI

## A whole suite

`run --all` runs every scenario a world lists, one after another in ID order, each in a fresh run directory under `--out`. `--junit <file>` also writes a JUnit XML report, which Jenkins, GitLab, GitHub Actions and Azure DevOps read as test results.

```sh
sim-cli run world-ios.yaml --all --out runs --junit runs/junit.xml
```

Each scenario prints its status and report path, then the suite prints one line:

```text
SUITE shop_ios: 4 run, 3 passed, 1 failed, 0 other
```

The exit code is the worst run's: `0` when every scenario passed, `1` when an assertion failed and nothing worse happened, `2` for an error, a timeout, an inconclusive run or a cancel. In the JUnit file, `FAIL` is a `failure`; `ERROR`, `TIMEOUT`, `INCONCLUSIVE` and `UNSUPPORTED` are an `error`; `CANCELLED` is `skipped`. Each `testcase` names its report in `system-out`, and a failure lists the failed assertions and the run's errors. After Ctrl+C the running scenario is cancelled and cleaned up, and the ones not started are reported as `SKIPPED`.

## Secrets

Test-account passwords, API tokens and one-time codes stay out of the scenario file. Declare them as variables read from the environment:

```yaml
variables:
  password: {secret_env: STAGING_PASSWORD}
steps:
  - id: type_password
    action: {actor: phone, operation: type_text, selector: {id: password}, text: $password, timeout_ms: 20000}
```

The name must be upper case (`A-Z`, `0-9`, `_`). Loading fails, for `validate` too, if the variable is not set or its value is shorter than 4 characters, because a shorter value would be masked all over the evidence. Set it from your CI system's secret store.

Worldspindle masks each secret value as `[secret:1]`, `[secret:2]` and so on in everything a run writes: the journal (`events.sqlite`, `events.jsonl`), `report.json`, `run.lock.json`, the CLI output and JUnit file, UI dumps, device logs and receipts. Waits and `journal` assertions compare masked with masked, so they still match on a secret. Screenshots are kept as taken: a secure text field is masked on screen by the OS, but a secret in a plain field shows in `<actor>-screen.png`.

Typed text may hold any printable ASCII and `\n` (Return), up to 128 characters. The Android driver quotes it for the device shell, so `'; reboot; '` is typed as those characters. No line of it may start with `-`, and it may not contain `%s`, which Android's `input text` reads as a space.

Never point a world at production or a live payment service. Use a staging or local backend and test accounts.
