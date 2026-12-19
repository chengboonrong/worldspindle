use serde_json::{Value, json};
use sim_spec::{OnFailure, Primitive, SpecError, load};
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
#[test]
fn protocol_wiring() {
    const WORLD: &str = include_str!("../../../examples/restaurant-protocol/world.yaml");
    const CASE: &str =
        include_str!("../../../examples/restaurant-protocol/scenarios/payment_recovery.yaml");
    assert!(validate(WORLD, CASE).is_ok());
    for (old, new) in [
        ("upstream: payment", "upstream: printer"),
        ("upstream: payment", "upstream: payment_link"),
        ("upstream: payment", "upstream: missing"),
        (
            "payment_resource: payment_link",
            "payment_resource: printer",
        ),
        (
            "printer_resource: printer",
            "printer_resource: payment_link",
        ),
        ("config: {}", "config: {port: 9100}"),
    ] {
        assert!(validate(&WORLD.replace(old, new), CASE).is_err(), "{new}")
    }
    for (old, new) in [
        (
            "effect: drop_response",
            "effect: capture_then_drop_response",
        ),
        ("resource: payment_link", "resource: payment"),
        ("resource: payment_link", "resource: printer"),
        ("source: resource:printer", "source: resource:payment_link"),
        ("query: captures", "query: receipts"),
    ] {
        assert!(validate(WORLD, &CASE.replace(old, new)).is_err(), "{new}")
    }
    // The sandbox keeps its service-level fault behind the network link.
    let direct = CASE.replace(
        "resource: payment_link\n      effect: drop_response",
        "resource: payment\n      effect: capture_then_drop_response",
    );
    assert!(validate(WORLD, &direct).is_ok());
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

const TILLS: &str = include_str!("../../../examples/restaurant-tills/world.yaml");
fn pay(id: &str, actor: &str) -> Value {
    json!({"id":id,"action":{"actor":actor,"operation":"submit_payment",
        "args":{"order_id":"ORD-1","idempotency_key":format!("{id}-key"),"amount_minor":100,"currency":"MYR"}}})
}
fn gate(id: &str, name: &str) -> Value {
    json!({"id":id,"barrier":{"name":name,"timeout_ms":1000}})
}
fn wait(id: &str) -> Value {
    json!({"id":id,"wait_for":{"event":"printer.job_received","timeout_ms":1}})
}
fn fault(id: &str) -> Value {
    json!({"id":id,"inject_fault":{"id":id,"resource":"link_a","effect":"drop_response"}})
}
fn restore(id: &str, fault: &str) -> Value {
    json!({"id":id,"restore":{"fault":fault}})
}
fn block(branches: Value) -> Value {
    json!({"id":"block","parallel":{"on_failure":"wait_all","branches":branches}})
}
fn lanes(steps: &[Vec<Value>]) -> Value {
    (steps.iter().enumerate())
        .map(|(i, s)| json!({"id":format!("b{i}"),"steps":s}))
        .collect()
}
fn case(steps: Value) -> String {
    json!({"sws_version":"0.1.0","id":"payment_recovery","steps":steps}).to_string()
}

#[test]
fn parallel_blocks() {
    let p = validate(
        TILLS,
        include_str!("../../../examples/restaurant-tills/scenarios/payment_recovery.yaml"),
    )
    .unwrap();
    let Primitive::Parallel(par) = &p.scenarios["payment_recovery"].steps[1].primitive else {
        panic!()
    };
    assert_eq!(par.on_failure, OnFailure::WaitAll);
    assert!(
        matches!(&par.branches[1].steps[1].primitive, Primitive::Barrier(b) if b.name == "payments_sent")
    );

    let ok = |steps: Value| validate(TILLS, &case(steps)).map(|_| ());
    let bad = |steps: Value| assert!(ok(steps.clone()).is_err(), "{steps}");
    let (a, b) = (pay("a1", "till_a"), pay("b1", "till_b"));
    ok(json!([block(lanes(&[
        vec![a.clone(), gate("ga", "x")],
        vec![gate("gb", "x"), b.clone()]
    ]))]))
    .unwrap();
    bad(json!([block(lanes(&[vec![a.clone()]]))]));
    bad(json!([block(lanes(&vec![vec![wait("w")]; 9]))]));
    bad(json!([block(lanes(&[vec![a.clone()], vec![]]))]));
    let mut inner = block(lanes(&[vec![wait("w1")], vec![wait("w2")]]));
    inner["id"] = json!("inner");
    bad(json!([block(lanes(&[vec![inner], vec![b.clone()]]))]));
    bad(json!([
        gate("g", "x"),
        block(lanes(&[vec![a.clone()], vec![b.clone()]]))
    ]));
    bad(json!([block(lanes(&[
        vec![gate("ga", "x")],
        vec![b.clone()]
    ]))]));
    bad(json!([block(lanes(&[
        vec![gate("ga", "x"), gate("ga2", "x")],
        vec![gate("gb", "x")]
    ]))]));
    bad(json!([block(
        json!([{"id":"a","steps":[a]},{"id":"a","steps":[b.clone()]}])
    )]));
    bad(json!([block(lanes(&[
        vec![pay("same", "till_a")],
        vec![pay("same", "till_b")]
    ]))]));
    bad(json!([block(lanes(&[
        vec![pay("a1", "nobody")],
        vec![b.clone()]
    ]))]));
    for barrier in [
        json!({"name":"x","timeout_ms":0}),
        json!({"name":"x","timeout_ms":60001}),
        json!({"name":"x y","timeout_ms":1000}),
        json!({"name":"x","timeout_ms":1000,"parties":2}),
    ] {
        let step = json!({"id":"ga","barrier":barrier});
        bad(json!([block(lanes(&[vec![step], vec![gate("gb", "x")]]))]));
    }
    let mut parallel = block(lanes(&[vec![wait("w1")], vec![wait("w2")]]));
    parallel["parallel"]["on_failure"] = json!("maybe");
    bad(json!([parallel]));

    // Barriers that wait on each other in a cycle can never release.
    let order = |names: &[&[&str]]| {
        let steps: Vec<Vec<Value>> = (names.iter().enumerate())
            .map(|(i, ns)| ns.iter().map(|n| gate(&format!("g{i}{n}"), n)).collect())
            .collect();
        ok(json!([block(lanes(&steps))]))
    };
    order(&[&["x", "y"], &["x", "y"]]).unwrap();
    order(&[&["x", "y"], &["y", "z"], &["x", "z"]]).unwrap();
    assert!(order(&[&["x", "y"], &["y", "x"]]).is_err());
    assert!(order(&[&["x", "y"], &["y", "z"], &["z", "x"]]).is_err());

    // Only one branch may touch faults; the fault state threads through it.
    ok(json!([block(lanes(&[
        vec![fault("f"), restore("r", "f")],
        vec![b.clone()]
    ]))]))
    .unwrap();
    ok(json!([
        fault("f"),
        block(lanes(&[vec![restore("r", "f")], vec![b.clone()]])),
        fault("g")
    ]))
    .unwrap();
    bad(json!([block(lanes(&[
        vec![fault("f")],
        vec![restore("r", "f")]
    ]))]));
    bad(json!([block(lanes(&[
        vec![fault("f"), restore("r", "f")],
        vec![fault("g")]
    ]))]));
    bad(json!([
        fault("f"),
        block(lanes(&[vec![fault("g")], vec![b.clone()]]))
    ]));
    bad(json!([
        block(lanes(&[vec![fault("f")], vec![b.clone()]])),
        fault("g")
    ]));

    // Steps inside branches count toward the 256-step limit.
    let full: Vec<Vec<Value>> = (0..8)
        .map(|i| (0..31).map(|j| wait(&format!("w{i}_{j}"))).collect())
        .collect();
    let top: Vec<Value> = (0..7).map(|k| wait(&format!("t{k}"))).collect();
    let steps = |extra: usize| {
        let mut steps = vec![block(lanes(&full))];
        steps.extend(top.iter().cloned());
        steps.extend((0..extra).map(|k| wait(&format!("x{k}"))));
        Value::Array(steps)
    };
    ok(steps(0)).unwrap();
    bad(steps(1));
}

#[test]
fn every_actor_is_wired() {
    let only_a = case(json!([pay("a1", "till_a")]));
    assert!(validate(TILLS, &only_a).is_ok());
    for (old, new) in [
        ("payment_resource: link_b", "payment_resource: printer"),
        (
            "printer_resource: printer\nresources",
            "printer_resource: missing\nresources",
        ),
        ("  till_b:\n", "  link_b:\n"),
    ] {
        assert!(
            validate(&TILLS.replace(old, new), &only_a).is_err(),
            "{new}"
        );
    }
    let nine: String = (0..9)
        .map(|i| format!("  t{i}:\n    adapter: synthetic-cashier\n    config:\n      payment_resource: payment\n      printer_resource: printer\n"))
        .collect();
    let (head, tail) = TILLS.split_once("actors:\n").unwrap();
    let (_, tail) = tail.split_once("resources:\n").unwrap();
    let world = format!("{head}actors:\n{nine}resources:\n{tail}");
    assert!(validate(&world, &only_a).is_err());
    let eight = world.replacen("  t0:", "  t0x:", 1).replace("  t8:\n    adapter: synthetic-cashier\n    config:\n      payment_resource: payment\n      printer_resource: printer\n", "");
    assert!(validate(&eight, &case(json!([pay("a1", "t1")]))).is_ok());
}
