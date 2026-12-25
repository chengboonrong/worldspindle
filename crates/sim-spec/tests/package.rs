use serde_json::{Value, json};
use sim_spec::{Grant, OnFailure, Permission, Primitive, SpecError, load};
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
    assert_eq!(a.args().amount_minor, 2450);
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

const APP_WORLD: &str = r#"sws_version: "0.1.0"
metadata: {id: apps, name: Apps, version: "0.1.0"}
world: {seed: 1, clock: monotonic, isolation: local}
actors:
  droid:
    adapter: android-app
    config: {avd: worldspindle_phone, apk: apps/app.apk, package: dev.app}
  iphone:
    adapter: ios-app
    config: {device_type: com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro, app: apps/App.app, bundle_id: dev.app}
resources: {}
scenarios: [case.yaml]
"#;
const APP_CASE: &str = r#"sws_version: "0.1.0"
id: case
variables: {who: Ada}
steps:
  - {id: launch, action: {actor: droid, operation: launch_app}}
  - {id: type_name, action: {actor: iphone, operation: type_text, selector: {id: name}, text: $who}}
  - {id: press, action: {actor: droid, operation: tap, selector: {text: Greet}}}
  - {id: seen, action: {actor: iphone, operation: wait_for_element, selector: {text: "Hello, Ada"}}}
  - {id: check, assert: {source: "ui:droid", query: elements, filter: {id: greeting}, field: text, operator: equals, expected: "Hello, Ada"}}
"#;
fn app_package(world: &str, case: &str) -> Result<sim_spec::Package, SpecError> {
    let tmp = tempfile::tempdir().unwrap();
    let apps = tmp.path().join("apps");
    fs::create_dir_all(apps.join("App.app/Frameworks")).unwrap();
    fs::write(apps.join("app.apk"), b"apk").unwrap();
    fs::write(apps.join("App.app/App"), b"binary").unwrap();
    fs::write(apps.join("App.app/Frameworks/lib"), b"lib").unwrap();
    fs::write(tmp.path().join("outside.apk"), b"apk").unwrap();
    fs::write(tmp.path().join("world.yaml"), world).unwrap();
    fs::write(tmp.path().join("case.yaml"), case).unwrap();
    load(tmp.path().join("world.yaml"))
}

#[test]
fn android_runner_defaults_to_sdk_and_only_serializes_overrides() {
    use sim_spec::{Actor, ActorId, AndroidRunner};

    for (field, expected) in [
        ("", AndroidRunner::Sdk),
        ("runner: sdk, ", AndroidRunner::Sdk),
        ("runner: simee, ", AndroidRunner::Simee),
    ] {
        let world = APP_WORLD.replace("avd:", &format!("{field}avd:"));
        let p = app_package(&world, APP_CASE).unwrap();
        let Actor::AndroidApp(app) = &p.world.actors[&ActorId("droid".into())] else {
            panic!()
        };
        assert_eq!(app.runner, expected);
        let config = json!(app);
        if expected == AndroidRunner::Sdk {
            assert!(config.get("runner").is_none());
        } else {
            assert_eq!(config["runner"], "simee");
        }
    }
    assert!(serde_json::from_value::<AndroidRunner>(json!("qemu")).is_err());
}

#[test]
fn ios_services_default_to_full_and_only_serialize_slim() {
    use sim_spec::{Actor, ActorId, IosServices};
    for (field, expected) in [
        ("", IosServices::Full),
        ("services: full, ", IosServices::Full),
        ("services: slim, ", IosServices::Slim),
    ] {
        let world = APP_WORLD.replace("device_type:", &format!("{field}device_type:"));
        let p = app_package(&world, APP_CASE).unwrap();
        let Actor::IosApp(app) = &p.world.actors[&ActorId("iphone".into())] else {
            panic!()
        };
        assert_eq!(app.services, expected);
        let slim = (expected == IosServices::Slim).then(|| json!("slim"));
        assert_eq!(json!(app).get("services"), slim.as_ref());
    }
}
#[test]
fn app_actors_hash_their_builds() {
    let p = app_package(APP_WORLD, APP_CASE).unwrap();
    assert_eq!(p.hashes["apps/app.apk"], sim_spec::sha256(b"apk"));
    let bundle = p.hashes["apps/App.app"].clone();
    // Any file in the bundle changes the digest.
    let changed = {
        let tmp = tempfile::tempdir().unwrap();
        let apps = tmp.path().join("apps");
        fs::create_dir_all(apps.join("App.app/Frameworks")).unwrap();
        fs::write(apps.join("app.apk"), b"apk").unwrap();
        fs::write(apps.join("App.app/App"), b"binary").unwrap();
        fs::write(apps.join("App.app/Frameworks/lib"), b"lib2").unwrap();
        fs::write(tmp.path().join("world.yaml"), APP_WORLD).unwrap();
        fs::write(tmp.path().join("case.yaml"), APP_CASE).unwrap();
        load(tmp.path().join("world.yaml")).unwrap().hashes["apps/App.app"].clone()
    };
    assert_ne!(bundle, changed);
    let Primitive::Action(a) = &p.scenarios["case"].steps[1].primitive else {
        panic!()
    };
    assert_eq!(a.text.as_deref(), Some("Ada"));
}

#[test]
fn invalid_app_worlds() {
    for (old, new) in [
        ("apk: apps/app.apk", "apk: ../app.apk"),
        ("apk: apps/app.apk", "apk: /tmp/app.apk"),
        ("apk: apps/app.apk", "apk: apps/missing.apk"),
        ("apk: apps/app.apk", "apk: apps/App.app"),
        ("app: apps/App.app", "app: apps/app.apk"),
        ("apk: apps/app.apk", "apk: apps/.hidden.apk"),
        ("avd: worldspindle_phone", "avd: 'my phone'"),
        ("avd:", "runner: qemu, avd:"),
        ("package: dev.app}", "package: 'dev.app;reboot'}"),
        ("bundle_id: dev.app", "bundle_id: dev/app"),
        ("bundle_id: dev.app", "bundle_id: -dev.app"),
        ("package: dev.app}", "package: -dev.app}"),
        ("device_type:", "services: none, device_type:"),
        ("avd:", "services: slim, avd:"),
        (
            "device_type: com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro",
            "device_type: 'iPhone 18 Pro'",
        ),
        (
            "bundle_id: dev.app}",
            "bundle_id: dev.app, runtime: 'iOS 27'}",
        ),
        (
            "package: dev.app}",
            "package: dev.app, boot_timeout_ms: 5000}",
        ),
        ("package: dev.app}", "package: dev.app, shell: x}"),
        ("adapter: ios-app", "adapter: ios-device"),
    ] {
        let world = APP_WORLD.replace(old, new);
        assert_ne!(world, APP_WORLD, "{old}");
        assert!(app_package(&world, APP_CASE).is_err(), "{new}")
    }
}

#[cfg(unix)]
#[test]
fn app_paths_reject_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let apps = tmp.path().join("apps");
    fs::create_dir_all(apps.join("App.app")).unwrap();
    fs::write(tmp.path().join("real.apk"), b"apk").unwrap();
    std::os::unix::fs::symlink(tmp.path().join("real.apk"), apps.join("app.apk")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", apps.join("App.app/link")).unwrap();
    fs::write(tmp.path().join("world.yaml"), APP_WORLD).unwrap();
    fs::write(tmp.path().join("case.yaml"), APP_CASE).unwrap();
    let err = load(tmp.path().join("world.yaml")).unwrap_err().to_string();
    assert!(err.contains("symlinks"), "{err}");
    fs::remove_file(apps.join("app.apk")).unwrap();
    fs::write(apps.join("app.apk"), b"apk").unwrap();
    let err = load(tmp.path().join("world.yaml")).unwrap_err().to_string();
    assert!(err.contains("links"), "{err}");
}

#[test]
fn invalid_ui_steps() {
    for (old, new) in [
        // Each UI operation takes exactly the fields it needs.
        (
            "operation: launch_app}",
            "operation: launch_app, selector: {id: x}}",
        ),
        ("operation: tap, selector: {text: Greet}", "operation: tap"),
        (
            "selector: {text: Greet}",
            "selector: {id: greet, text: Greet}",
        ),
        ("selector: {text: Greet}", "selector: {}"),
        ("selector: {text: Greet}", "selector: {xpath: '//x'}"),
        // Shell characters are typed literally (the Android driver quotes
        // them); control characters and `input`'s `%s` are refused.
        ("text: $who", "text: \"Ada\\tB\""),
        ("text: $who", "text: 'a%sb'"),
        ("text: $who", "text: ''"),
        (", text: $who", ""),
        (
            "operation: tap, selector: {text: Greet}",
            "operation: tap, selector: {text: Greet}, text: x",
        ),
        ("selector: {id: name}", "selector: {id: 'a b'}"),
        ("text: $who", "text: '--help'"),
        // Payment operations and arguments belong to cashiers.
        (
            "operation: launch_app}",
            "operation: submit_payment, args: {order_id: o, amount_minor: 1, currency: MYR, idempotency_key: k}}",
        ),
        (
            "operation: launch_app}",
            "operation: launch_app, args: {order_id: o, amount_minor: 1, currency: MYR}}",
        ),
        // UI sources name an app actor and the elements query.
        ("source: \"ui:droid\"", "source: \"ui:nobody\""),
        ("query: elements", "query: captures"),
        ("source: \"ui:droid\"", "source: \"resource:droid\""),
        (
            "actor: droid, operation: launch_app",
            "actor: ghost, operation: launch_app",
        ),
    ] {
        let case = APP_CASE.replace(old, new);
        assert_ne!(case, APP_CASE, "{old}");
        assert!(app_package(APP_WORLD, &case).is_err(), "{new}")
    }
}

#[test]
fn tap_expect_change_defaults_to_false_and_accepts_booleans() {
    for (field, expected) in [
        ("", false),
        (", expect_change: false", false),
        (", expect_change: true", true),
        (", expect_change: $check", true),
    ] {
        let case = APP_CASE
            .replace("{who: Ada}", "{who: Ada, check: true}")
            .replace(
                "operation: tap",
                &format!("operation: tap, timeout_ms: 5000{field}"),
            );
        let p = app_package(APP_WORLD, &case).unwrap();
        let Primitive::Action(a) = &p.scenarios["case"].steps[2].primitive else {
            panic!("action")
        };
        assert_eq!(a.expect_change, expected, "{field}");
    }
}

#[test]
fn expect_change_needs_room_for_both_change_windows() {
    for timeout in ["", ", timeout_ms: 4999"] {
        let case = APP_CASE.replace(
            "operation: tap",
            &format!("operation: tap, expect_change: true{timeout}"),
        );
        let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
        assert!(err.contains("at least 5000"), "{timeout:?}: {err}");
    }
}

#[test]
fn invalid_expect_change() {
    for action in [
        "type_text, selector: {id: name}, text: Ada, expect_change: true",
        "swipe, direction: up, expect_change: true",
        "wait_for_element, selector: {id: greet}, expect_change: true",
    ] {
        let case = APP_CASE.replace("operation: launch_app", &format!("operation: {action}"));
        let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
        assert!(
            err.contains("expect_change is only for tap"),
            "{action}: {err}"
        );
    }
    // The schema checks literals, and the typed pass checks resolved variables.
    for (value, reason) in [("'true'", "/action/expect_change"), ("$who", "boolean")] {
        let case = APP_CASE.replace(
            "operation: tap",
            &format!("operation: tap, expect_change: {value}"),
        );
        let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
        assert!(err.contains(reason), "{value}: {err}");
    }
}

#[test]
fn swipe_and_scroll_steps() {
    let case = r#"sws_version: "0.1.0"
id: case
variables: {travel: down}
steps:
  - {id: screen, action: {actor: droid, operation: swipe, direction: up}}
  - {id: carousel, action: {actor: iphone, operation: swipe, direction: left, selector: {id: carousel}}}
  - {id: scroll, action: {actor: droid, operation: scroll_to, selector: {id: row-40}, direction: $travel}}
  - {id: clear, action: {actor: iphone, operation: clear_text, selector: {text: Ada}}}
  - {id: back, action: {actor: droid, operation: press_back}}
"#;
    app_package(APP_WORLD, case).unwrap();
}

#[test]
fn permission_steps_and_dialog_selectors() {
    let case = r#"sws_version: "0.1.0"
id: case
variables: {answer: deny}
steps:
  - {id: droid_launch, action: {actor: droid, operation: launch_app, permissions: {location: allow, camera: deny, notifications: ask}}}
  - {id: iphone_launch, action: {actor: iphone, operation: launch_app, permissions: {location: $answer, microphone: ask}}}
  - {id: refuse, action: {actor: iphone, operation: tap, selector: {text: "Don’t Allow"}}}
  - {id: asked, action: {actor: droid, operation: wait_for_element, selector: {text: "Allow Greeter to access this device’s location?"}}}
"#;
    let p = app_package(APP_WORLD, case).unwrap();
    let Primitive::Action(a) = &p.scenarios["case"].steps[1].primitive else {
        panic!("action")
    };
    let permissions = a.permissions.as_ref().unwrap();
    assert_eq!(permissions[&Permission::Location], Grant::Deny);
    assert_eq!(permissions[&Permission::Microphone], Grant::Ask);
}

#[test]
fn invalid_permission_steps() {
    let only = "permissions are for launch_app";
    for (old, new, reason) in [
        (
            "operation: launch_app}",
            "operation: launch_app, permissions: {}}",
            "/action/permissions",
        ),
        (
            "operation: launch_app}",
            "operation: launch_app, permissions: {location: maybe}}",
            "/action/permissions/location",
        ),
        (
            "operation: launch_app}",
            "operation: launch_app, permissions: {bluetooth: allow}}",
            "/action/permissions",
        ),
        (
            "operation: tap, selector: {text: Greet}",
            "operation: tap, selector: {text: Greet}, permissions: {location: allow}",
            only,
        ),
        (
            "operation: wait_for_element, selector: {text: \"Hello, Ada\"}",
            "operation: launch_app, permissions: {camera: allow}",
            only,
        ),
        (
            "operation: wait_for_element, selector: {text: \"Hello, Ada\"}",
            "operation: launch_app, permissions: {notifications: deny}",
            only,
        ),
        // Selector text may hold dialog punctuation, but not control characters.
        (
            "selector: {text: Greet}",
            "selector: {text: \"Gre\\u0007et\"}",
            "invalid selector",
        ),
        // Typed text keeps the shell-safe alphabet.
        ("text: $who", "text: \"Don’t\"", "invalid text"),
    ] {
        let case = APP_CASE.replace(old, new);
        assert_ne!(case, APP_CASE, "{old}");
        let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
        assert!(err.contains(reason), "{new}: {err}");
    }
    let long = "x".repeat(129);
    let case = APP_CASE.replace(
        "selector: {text: Greet}",
        &format!("selector: {{text: {long}}}"),
    );
    let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
    assert!(err.contains("invalid selector"), "{err}");
    // A variable passes the schema; the typed pass rejects its value.
    let case = APP_CASE
        .replace("{who: Ada}", "{who: Ada, answer: maybe}")
        .replace(
            "operation: launch_app}",
            "operation: launch_app, permissions: {location: $answer}}",
        );
    let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
    assert!(err.contains("maybe"), "{err}");
    let case = CASE.replace(
        "operation: submit_payment",
        "operation: submit_payment\n      permissions: {location: allow}",
    );
    let err = validate(WORLD, &case).unwrap_err().to_string();
    assert!(err.contains(only), "{err}");
}

#[test]
fn invalid_swipe_and_scroll_steps() {
    for (action, reason) in [
        ("swipe", "direction is required"),
        ("clear_text", "invalid selector"),
        ("press_back, selector: {id: x}", "invalid selector"),
        ("press_back, text: Ada", "invalid text"),
        ("press_back, direction: up", "direction is only for"),
        (
            "press_back, args: {order_id: o, amount_minor: 1, currency: MYR}",
            "do not take args",
        ),
        ("clear_text, selector: {}", "invalid selector"),
        ("clear_text, selector: {id: x}, text: Ada", "invalid text"),
        (
            "clear_text, selector: {id: x}, direction: up",
            "direction is only for",
        ),
        (
            "clear_text, selector: {id: x}, args: {order_id: o, amount_minor: 1, currency: MYR}",
            "do not take args",
        ),
        ("swipe, direction: diagonal", "/action/direction"),
        ("launch_app, direction: up", "direction is only for"),
        (
            "tap, selector: {id: x}, direction: up",
            "direction is only for",
        ),
        (
            "type_text, selector: {id: x}, text: Ada, direction: up",
            "direction is only for",
        ),
        (
            "wait_for_element, selector: {id: x}, direction: up",
            "direction is only for",
        ),
        ("scroll_to, direction: down", "invalid selector"),
        ("scroll_to, selector: {id: x}", "direction is required"),
        (
            "scroll_to, selector: {id: x}, direction: down, text: Ada",
            "invalid text",
        ),
        ("swipe, direction: up, text: Ada", "invalid text"),
        ("swipe, direction: up, selector: {}", "invalid selector"),
        (
            "swipe, direction: up, args: {order_id: o, amount_minor: 1, currency: MYR}",
            "do not take args",
        ),
    ] {
        let case = APP_CASE.replace("operation: launch_app", &format!("operation: {action}"));
        let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
        assert!(err.contains(reason), "{action}: {err}");
    }
    // The schema sees only `$travel`; the typed pass rejects what it resolves to.
    let case = APP_CASE
        .replace("{who: Ada}", "{who: Ada, travel: diagonal}")
        .replace(
            "operation: launch_app",
            "operation: swipe, direction: $travel",
        );
    let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
    assert!(err.contains("diagonal"), "{err}");
    let case = CASE.replace(
        "operation: submit_payment",
        "operation: submit_payment\n      direction: up",
    );
    let err = validate(WORLD, &case).unwrap_err().to_string();
    assert!(
        err.contains("selector, text and direction are for UI operations"),
        "{err}"
    );
}

#[test]
fn ui_and_payment_operations_stay_with_their_actor_kinds() {
    // A restaurant world with an app actor next to the cashier. Each added step
    // is valid in every respect except the actor kind it targets.
    let tmp = tempfile::tempdir().unwrap();
    let world = WORLD
        .replace("  - scenarios/payment_duplicate_negative.yaml", "")
        .replace("scenarios/", "")
        .replace(
            "resources:",
            "  phone:\n    adapter: android-app\n    config: {avd: worldspindle_phone, apk: app.apk, package: dev.app}\nresources:",
        );
    fs::write(tmp.path().join("world.yaml"), &world).unwrap();
    fs::write(tmp.path().join("app.apk"), b"apk").unwrap();
    let check = |extra: &str| {
        let case = format!("{}\n{extra}", CASE.trim_end());
        fs::write(tmp.path().join("payment_recovery.yaml"), case).unwrap();
        load(tmp.path().join("world.yaml"))
    };
    check("").expect("the mixed world itself is valid");
    check("  - {id: phone_ok, action: {actor: phone, operation: tap, selector: {id: x}}}")
        .expect("a UI step on the app actor is valid");
    for extra in [
        "  - {id: x1, action: {actor: cashier, operation: tap, selector: {id: x}}}",
        "  - {id: x2, action: {actor: cashier, operation: launch_app}}",
        "  - {id: x5, action: {actor: cashier, operation: swipe, direction: left}}",
        "  - {id: x6, action: {actor: cashier, operation: scroll_to, direction: down, selector: {id: x}}}",
        "  - {id: x7, action: {actor: cashier, operation: clear_text, selector: {id: x}}}",
        "  - {id: x8, action: {actor: cashier, operation: press_back}}",
        "  - {id: x3, action: {actor: phone, operation: print_receipt, args: {order_id: ORD-1, amount_minor: 1, currency: MYR}}}",
        "  - {id: x4, assert: {source: \"ui:cashier\", query: elements, operator: count_equals, expected: 1}}",
    ] {
        let err = check(extra).unwrap_err().to_string();
        assert!(
            err.contains("UI operations need") || err.contains("assertion source"),
            "{extra}: {err}"
        );
    }
}

#[test]
fn press_back_is_android_only() {
    let case = APP_CASE.replace(
        "{id: launch, action: {actor: droid, operation: launch_app}}",
        "{id: launch, action: {actor: iphone, operation: press_back}}",
    );
    let err = app_package(APP_WORLD, &case).unwrap_err().to_string();
    assert!(
        err.contains("press_back needs an android-app actor"),
        "{err}"
    );
}

#[test]
fn secret_variables_read_the_environment_and_reject_bad_shapes() {
    // HOME is set wherever the tests run, and longer than four characters.
    let home = std::env::var("HOME").unwrap();
    let case = APP_CASE.replace("{who: Ada}", "{who: {secret_env: HOME}}");
    let p = app_package(APP_WORLD, &case).unwrap();
    assert_eq!(p.scenarios["case"].secrets, [home]);
    for bad in [
        "{who: {secret_env: home}}",
        "{who: {secret_env: HOME, default: x}}",
        "{who: {env: HOME}}",
    ] {
        let case = APP_CASE.replace("{who: Ada}", bad);
        assert!(app_package(APP_WORLD, &case).is_err(), "{bad}");
    }
}

#[test]
fn http_json_reads_named_queries_on_this_host_only() {
    let tmp = tempfile::tempdir().unwrap();
    let load = |config: &str, assert: &str| {
        let world = format!(
            "sws_version: \"0.1.0\"\nmetadata: {{id: w, name: W, version: \"1\"}}\nworld: {{seed: 1, clock: monotonic, isolation: local}}\nactors: {{till: {{adapter: synthetic-cashier, config: {{payment_resource: pay, printer_resource: ink}}}}}}\nresources:\n  pay: {{adapter: payment-sandbox, config: {{currency: MYR}}}}\n  ink: {{adapter: synthetic-printer, config: {{encoding: escpos}}}}\n  shop: {{adapter: http-json, config: {{{config}}}}}\nscenarios: [case.yaml]\n"
        );
        fs::write(tmp.path().join("world.yaml"), world).unwrap();
        let case = format!(
            "sws_version: \"0.1.0\"\nid: c\nsteps:\n  - {{id: a, assert: {{{assert}, operator: count_equals, expected: 1}}}}\n"
        );
        fs::write(tmp.path().join("case.yaml"), case).unwrap();
        sim_spec::load(tmp.path().join("world.yaml"))
    };
    let queries = "queries: {orders: {path: \"/rest/v1/orders?select=*\", rows: data.items}}";
    let good = format!("port: 54321, {queries}");
    let orders = "source: \"resource:shop\", query: orders, timeout_ms: 5000";
    // HOME is set wherever the tests run.
    let secret = format!(
        "port: 1, headers: {{Accept: application/json, Authorization: {{secret_env: HOME, prefix: \"Bearer \"}}}}, {queries}"
    );
    let home = std::env::var("HOME").unwrap();
    let p = load(&secret, orders).unwrap();
    let sent = p.headers.values().next().unwrap();
    assert!(sent.contains(&("Authorization".into(), format!("Bearer {home}"))));
    assert_eq!(p.scenarios["c"].secrets, std::slice::from_ref(&home));
    let world = serde_json::to_string(&p.world).unwrap();
    assert!(
        !world.contains(&home),
        "the manifest names the variable only"
    );
    load(&good, orders).unwrap();

    for config in [
        format!("host: example.com, {good}"),
        format!("url: \"https://example.com\", {good}"),
        format!("port: 0, {queries}"),
        "port: 80, queries: {}".into(),
        "port: 80, queries: {orders: {path: \"http://example.com/\"}}".into(),
        "port: 80, queries: {orders: {path: \"/a b\"}}".into(),
        "port: 80, queries: {orders: {path: \"/a\\r\\nX: y\"}}".into(),
        "port: 80, queries: {orders: {path: /a, method: POST}}".into(),
        format!("headers: {{Host: example.com}}, {good}"),
        format!("headers: {{transfer-encoding: chunked}}, {good}"),
        format!("headers: {{A: \"b\\r\\nC: d\"}}, {good}"),
        format!("headers: {{A: {{secret_env: WS_TEST_NOT_SET}}}}, {good}"),
    ] {
        assert!(load(&config, orders).is_err(), "{config}");
    }
    for assert in [
        "source: \"resource:shop\", query: refunds",
        "source: \"resource:shop\"",
        "source: \"resource:shop\", query: orders, timeout_ms: 0",
        "source: \"resource:shop\", query: orders, timeout_ms: 60001",
        "source: \"resource:pay\", query: captures, timeout_ms: 5000",
        "source: journal, timeout_ms: 5000",
    ] {
        assert!(load(&good, assert).is_err(), "{assert}");
    }
}

#[test]
fn http_fault_proxy_names_its_ports_and_the_request_to_lose() {
    let tmp = tempfile::tempdir().unwrap();
    let load = |proxies: &str, shop: u16, fault: &str| {
        let world = format!(
            "sws_version: \"0.1.0\"\nmetadata: {{id: w, name: W, version: \"1\"}}\nworld: {{seed: 1, clock: monotonic, isolation: local}}\nactors: {{till: {{adapter: synthetic-cashier, config: {{payment_resource: pay, printer_resource: ink}}}}}}\nresources:\n  pay: {{adapter: http-payment-sandbox, config: {{currency: MYR}}}}\n  tcp: {{adapter: tcp-fault-proxy, config: {{upstream: pay}}}}\n  ink: {{adapter: synthetic-printer, config: {{encoding: escpos}}}}\n  shop: {{adapter: http-json, config: {{port: {shop}, queries: {{orders: {{path: /orders}}}}}}}}\n{proxies}scenarios: [case.yaml]\n"
        );
        fs::write(tmp.path().join("world.yaml"), world).unwrap();
        let case = format!(
            "sws_version: \"0.1.0\"\nid: c\nsteps:\n  - {{id: a, inject_fault: {{id: lost, {fault}}}}}\n"
        );
        fs::write(tmp.path().join("case.yaml"), case).unwrap();
        sim_spec::load(tmp.path().join("world.yaml"))
    };
    let proxy = |id: &str, config: &str| {
        format!("  {id}: {{adapter: http-fault-proxy, config: {{{config}}}}}\n")
    };
    let net = proxy("net", "listen: 8080, upstream_port: 9090");
    let on = |params: &str| format!("resource: net, effect: drop_response, params: {{{params}}}");
    let good = on("method: POST, path: /orders");
    load(&net, 9090, &good).unwrap();
    load(&net, 9090, &on("method: POST, path: /orders, count: 2")).unwrap();
    let two = net.clone() + &proxy("other", "listen: 8081, upstream_port: 9090");
    load(&two, 9090, &good).unwrap();

    for config in [
        "listen: 8080",
        "upstream_port: 9090",
        "listen: 80, upstream_port: 9090",
        "listen: 0, upstream_port: 9090",
        "listen: 8080, upstream_port: 0",
        "listen: 8080, upstream_port: 70000",
        "listen: 8080, upstream_port: 9090, host: example.com",
        "listen: 8080, upstream_port: 8080",
    ] {
        assert!(
            load(&proxy("net", config), 9090, &good).is_err(),
            "{config}"
        );
    }
    for (other, shop) in [
        ("listen: 8080, upstream_port: 9091", 9090),
        ("listen: 8081, upstream_port: 8080", 9090),
        // Reading through the proxy could itself lose a reply.
        ("listen: 8081, upstream_port: 9090", 8080),
    ] {
        let both = net.clone() + &proxy("other", other);
        assert!(load(&both, shop, &good).is_err(), "{other} {shop}");
    }
    for fault in [
        "resource: net, effect: drop_response".into(),
        "resource: net, effect: capture_then_drop_response, params: {method: POST, path: /orders}"
            .into(),
        "resource: tcp, effect: drop_response, params: {method: POST, path: /orders}".into(),
        on("method: POST"),
        on("path: /orders"),
        on("method: post, path: /orders"),
        on("method: CONNECT, path: /orders"),
        on("method: POST, path: orders"),
        on("method: POST, path: \"/orders?a=1\""),
        on("method: POST, path: \"/a b\""),
        on("method: POST, path: /orders, count: 0"),
        on("method: POST, path: /orders, host: example.com"),
    ] {
        assert!(load(&net, 9090, &fault).is_err(), "{fault}");
    }
}

#[test]
fn unrelated_sandbox_cannot_supply_the_cashiers_currency() {
    for (world, case) in [
        (WORLD, CASE),
        (
            include_str!("../../../examples/restaurant-protocol/world.yaml"),
            include_str!("../../../examples/restaurant-protocol/scenarios/payment_recovery.yaml"),
        ),
    ] {
        let world = world.replace(
            "resources:",
            "resources:\n  other: {adapter: payment-sandbox, config: {currency: USD}}",
        );
        validate(&world, case).unwrap();
        let wrong = case.replace("currency: \"MYR\"", "currency: \"USD\"");
        assert!(validate(&world, &wrong).is_err());
    }
}
