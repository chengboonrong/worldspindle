use serde_json::Value;
use sim_spec::sha256;
use std::{fs, process::Command};

#[test]
fn original_packages_through_cli() {
    let root = tempfile::tempdir().unwrap();
    let cli = || Command::new(env!("CARGO_BIN_EXE_sim-cli"));
    let world = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/restaurant/world.yaml"
    );
    assert!(
        cli()
            .args(["validate", world])
            .output()
            .unwrap()
            .status
            .success()
    );
    for (name, code, status, count, total) in [
        ("payment_recovery", 0, "PASS", 1, 2450),
        ("payment_duplicate_negative", 1, "FAIL", 2, 4900),
    ] {
        let out = root.path().join(name);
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
        for (i, id) in ["cashier", "printer", "payment"].iter().enumerate() {
            assert_eq!(report["cleanup"][i]["id"], *id);
            assert_eq!(report["cleanup"][i]["ok"], true);
        }
        for (file, digest) in report["artifacts"].as_object().unwrap() {
            assert_eq!(sha256(&read(file)), digest.as_str().unwrap());
        }
        let data = String::from_utf8(read("events.jsonl")).unwrap();
        assert!(!data.contains("ord-1001-pay-1"));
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
            .arg(root.path())
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}
