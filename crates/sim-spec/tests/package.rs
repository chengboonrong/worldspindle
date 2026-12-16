use sim_spec::{Primitive, SpecError, load};
use std::fs;
const WORLD: &str = include_str!("../../../examples/restaurant/world.yaml");
const CASE: &str = include_str!("../../../examples/restaurant/scenarios/payment_recovery.yaml");
fn validate(world: &str, case: &str) -> Result<sim_spec::Package, SpecError> {
    let tmp = tempfile::tempdir().unwrap();
    let world = world
        .replace("  - scenarios/payment_duplicate_negative.yaml", "")
        .replace("scenarios/", "");
    fs::write(tmp.path().join("world.yaml"), world).unwrap();
    fs::write(tmp.path().join("payment_recovery.yaml"), case).unwrap();
    load(tmp.path().join("world.yaml"))
}
#[test]
fn native_integer_and_allowed_outcomes() {
    let p = validate(
        WORLD,
        &CASE.replace(
            "expect_outcome: outcome_unknown",
            "expect_outcome: [ok, outcome_unknown]",
        ),
    )
    .unwrap();
    let Primitive::Action(a) = &p.scenarios["payment_recovery"].steps[1].primitive else {
        panic!()
    };
    assert_eq!(a.args.amount_minor, 2450);
    assert!(a.expect_outcome.allows(sim_spec::Outcome::OutcomeUnknown));
}
#[test]
fn invalid_worlds() {
    for (old, new) in [
        ("payment_resource: payment", "payment_resource: printer"),
        ("monotonic", "virtual"),
        ("escpos", "bogus"),
        ("currency: MYR", "currency: M"),
        ("payment_recovery.yaml", "../payment_recovery.yaml"),
        ("payment_recovery.yaml", "/tmp/x.yaml"),
        ("printer_resource: printer", "printer_resource: missing"),
        ("seed: 42", "seed: 42\n  seed: 43"),
        ("scenarios:", "requirements: [adb]\nscenarios:"),
        (
            "adapter: synthetic-printer",
            "adapter: synthetic-printer\n    depends_on: [cashier]",
        ),
    ] {
        assert!(validate(&WORLD.replace(old, new), CASE).is_err(), "{new}")
    }
}
#[test]
fn invalid_scenarios() {
    for (old, new) in [
        ("$amount_minor", "$missing"),
        ("amount_minor: 2450", "amount_minor: '$amount_minor'"),
        ("amount_minor: 2450", "amount_minor: '2450'"),
        ("amount_minor: 2450", "amount_minor: -1"),
        ("id: wait_receipt_event", "id: print_receipt"),
        ("actor: cashier", "actor: unknown"),
        ("resource:printer", "resource:absent"),
        ("query: receipts", "query: captures"),
        ("fault: fault_drop_pay_resp", "fault: stale"),
        ("timeout_ms: 2000", "timeout_ms: 0"),
        ("action:", "shell:"),
        ("operation: submit_payment", "operation: exec"),
        (
            "id: print_receipt",
            "id: print_receipt\n    restore: {fault: bad}",
        ),
        ("expect_outcome: ok", "expect_outcome: []"),
        ("count: 1", "count: 0"),
        ("id: print_receipt", "id: print_receipt\n    id: other"),
    ] {
        assert!(validate(WORLD, &CASE.replace(old, new)).is_err(), "{new}")
    }
}
#[cfg(unix)]
#[test]
fn symlink_escape() {
    let tmp = tempfile::tempdir().unwrap();
    let inner = tmp.path().join("inner");
    fs::create_dir(&inner).unwrap();
    fs::write(tmp.path().join("case.yaml"), CASE).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("case.yaml"), inner.join("case.yaml")).unwrap();
    fs::write(
        inner.join("world.yaml"),
        format!(
            "{}scenarios: [case.yaml]",
            WORLD.split("scenarios:").next().unwrap()
        ),
    )
    .unwrap();
    assert!(
        load(inner.join("world.yaml"))
            .unwrap_err()
            .to_string()
            .contains("symlink")
    );
}

#[test]
fn yaml_limits_and_unsupported_requirements() {
    let oversized = format!("{CASE}\n# {}", "x".repeat(131072));
    assert!(validate(WORLD, &oversized).is_err());
    assert!(
        validate(
            WORLD,
            &CASE.replace("amount_minor: 2450", "amount_minor: &a 2450")
        )
        .is_err()
    );
    let multi = format!("{CASE}\n---\n{CASE}");
    assert!(validate(WORLD, &multi).is_err());
    assert!(matches!(
        validate(&format!("{WORLD}\nrequirements: [live_payment]\n"), CASE),
        Err(SpecError::Unsupported(_))
    ));
    assert!(
        validate(
            &format!("{WORLD}\nrequirements: [captures, receipts]\n"),
            CASE
        )
        .is_ok()
    );
}
