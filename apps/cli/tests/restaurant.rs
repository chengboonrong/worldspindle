use serde_json::{Value, json};
use sim_spec::sha256;
use std::{fs, process::Command};

#[test]
fn original_packages_through_cli() {
    let cli = || Command::new(env!("CARGO_BIN_EXE_sim-cli"));
    // The protocol world runs the same story over loopback sockets.
    for (example, cleanup) in [
        ("restaurant", &["cashier", "printer", "payment"][..]),
        (
            "restaurant-protocol",
            &["cashier", "payment_link", "printer", "payment"],
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let world = format!(
            "{}/../../examples/{example}/world.yaml",
            env!("CARGO_MANIFEST_DIR")
        );
        let world = world.as_str();
        check(cli, world, root.path(), cleanup);
    }
}

fn check(cli: impl Fn() -> Command, world: &str, root: &std::path::Path, cleanup: &[&str]) {
    assert!(
        cli()
            .args(["validate", world])
            .output()
            .unwrap()
            .status
            .success()
    );
    for (name, code, status, count, total, keys) in [
        (
            "payment_recovery",
            0,
            "PASS",
            1,
            2450,
            &["ord-1001-pay-1"][..],
        ),
        (
            "payment_duplicate_negative",
            1,
            "FAIL",
            2,
            4900,
            &["ord-1002-pay-1", "ord-1002-pay-2"],
        ),
    ] {
        let out = root.join(name);
        let output = cli()
            .args(["run", world, "--scenario", name, "--out"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let dir = fs::read_dir(out).unwrap().next().unwrap().unwrap().path();
        let read = |file: &str| fs::read(dir.join(file)).unwrap();
        let report: Value = serde_json::from_slice(&read("report.json")).unwrap();
        assert_eq!(report["status"], status);
        assert_eq!(report["steps"][1]["outcome"], "outcome_unknown");
        assert_eq!(report["steps"][3]["outcome"], "ok");
        assert_eq!(
            report["observations"]["payment"]["captures"]
                .as_array()
                .unwrap()
                .len(),
            count
        );
        assert_eq!(report["observations"]["payment"]["total_minor"], total);
        assert_eq!(report["assertions"][0]["actual"], count);
        assert_eq!(report["faults"][0]["state"], "activated");
        assert_eq!(report["faults"][1]["verified"], true);
        assert_eq!(report["cleanup"].as_array().unwrap().len(), cleanup.len());
        for (i, id) in cleanup.iter().enumerate() {
            assert_eq!(report["cleanup"][i]["id"], *id);
            assert_eq!(report["cleanup"][i]["ok"], true);
        }
        for (file, digest) in report["artifacts"].as_object().unwrap() {
            assert_eq!(sha256(&read(file)), digest.as_str().unwrap());
        }
        // Idempotency keys cross the wire in the protocol world but no artifact keeps them.
        for file in fs::read_dir(&dir).unwrap() {
            let bytes = fs::read(file.unwrap().path()).unwrap();
            for key in keys {
                assert!(!bytes.windows(key.len()).any(|w| w == key.as_bytes()));
            }
        }
        let data = String::from_utf8(read("events.jsonl")).unwrap();
        let events: Vec<Value> = data
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        for (i, e) in events.iter().enumerate() {
            assert_eq!(e["sequence"], i + 1)
        }
        let event = |name: &str| events.iter().find(|e| e["type"] == name).unwrap();
        assert_eq!(
            event("action.completed")["payload"]["outcome"],
            "outcome_unknown"
        );
        assert_eq!(event("fault.restored")["payload"]["verified"], true);
        assert_eq!(event("run.finished")["payload"]["status"], status);
        if code == 0 {
            assert_eq!(
                event("payment.reconciled")["payload"]["transaction_id"],
                event("payment.captured")["payload"]["transaction_id"]
            );
            assert_eq!(
                read("receipt-1.bin"),
                b"\x1b@ORDER ORD-1001\nMYR 24.50\n\n\x1dV\x00"
            );
            assert_eq!(
                report["observations"]["printer"]["receipts"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
        }
    }
    assert_eq!(
        cli()
            .args(["run", world, "--scenario", "missing", "--out"])
            .arg(root)
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn two_tills_through_cli() {
    let cli = || Command::new(env!("CARGO_BIN_EXE_sim-cli"));
    let root = tempfile::tempdir().unwrap();
    let world = format!(
        "{}/../../examples/restaurant-tills/world.yaml",
        env!("CARGO_MANIFEST_DIR")
    );
    assert!(
        cli()
            .args(["validate", &world])
            .output()
            .unwrap()
            .status
            .success()
    );
    for (name, code, status, captures, total) in [
        ("payment_recovery", 0, "PASS", 2, 4250),
        ("payment_duplicate_negative", 1, "FAIL", 3, 6700),
    ] {
        let out = root.path().join(name);
        let output = cli()
            .args(["run", &world, "--scenario", name, "--out"])
            .arg(&out)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let dir = fs::read_dir(out).unwrap().next().unwrap().unwrap().path();
        let read = |file: &str| fs::read(dir.join(file)).unwrap();
        let report: Value = serde_json::from_slice(&read("report.json")).unwrap();
        assert_eq!(report["status"], status);
        let steps = report["steps"].as_array().unwrap();
        let block = steps.iter().find(|s| s["id"] == "both_tills_take_payment");
        assert_eq!(
            block.unwrap()["branches"],
            json!({"till_a":"PASS","till_b":"PASS"})
        );
        let seen = &report["observations"];
        assert_eq!(
            seen["payment"]["captures"].as_array().unwrap().len(),
            captures
        );
        assert_eq!(seen["payment"]["total_minor"], total);
        assert_eq!(seen["printer"]["receipts"].as_array().unwrap().len(), 2);
        let cleanup: Vec<_> = (report["cleanup"].as_array().unwrap().iter())
            .map(|c| (c["id"].as_str().unwrap(), c["ok"].as_bool().unwrap()))
            .collect();
        let order = ["till_b", "till_a", "link_b", "link_a", "printer", "payment"];
        assert_eq!(cleanup, order.map(|id| (id, true)));
        for (file, digest) in report["artifacts"].as_object().unwrap() {
            assert_eq!(sha256(&read(file)), digest.as_str().unwrap());
        }
        for file in fs::read_dir(&dir).unwrap() {
            let bytes = fs::read(file.unwrap().path()).unwrap();
            for key in ["ord-2001-pay-1", "ord-2001-pay-2", "ord-2002-pay-1"] {
                assert!(!bytes.windows(key.len()).any(|w| w == key.as_bytes()));
            }
        }
    }
}
