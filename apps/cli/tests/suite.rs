//! `run --all`, `--junit` and secret variables through the CLI, on the
//! synthetic restaurant world (no devices).
use std::{fs, path::Path, process::Command};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_sim-cli"))
}

/// The restaurant example copied, so a test can change its scenarios.
fn restaurant() -> tempfile::TempDir {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/restaurant");
    let tmp = tempfile::tempdir().unwrap();
    fs::copy(src.join("world.yaml"), tmp.path().join("world.yaml")).unwrap();
    fs::create_dir(tmp.path().join("scenarios")).unwrap();
    for entry in fs::read_dir(src.join("scenarios")).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(
            &path,
            tmp.path().join("scenarios").join(path.file_name().unwrap()),
        )
        .unwrap();
    }
    tmp
}

#[test]
fn all_runs_every_scenario_and_writes_junit() {
    let pkg = restaurant();
    let junit = pkg.path().join("junit.xml");
    let out = cli()
        .arg("run")
        .arg(pkg.path().join("world.yaml"))
        .args(["--all", "--out"])
        .arg(pkg.path().join("runs"))
        .arg("--junit")
        .arg(&junit)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    // The duplicate-charge scenario fails by design, so the suite exits 1.
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(stdout.contains("PASS payment_recovery"), "{stdout}");
    assert!(
        stdout.contains("FAIL payment_duplicate_negative"),
        "{stdout}"
    );
    assert!(
        stdout.contains("SUITE restaurant_lab_v01: 2 run, 1 passed, 1 failed, 0 other"),
        "{stdout}"
    );
    assert_eq!(fs::read_dir(pkg.path().join("runs")).unwrap().count(), 2);
    let xml = fs::read_to_string(&junit).unwrap();
    assert!(
        xml.contains(r#"tests="2" failures="1" errors="0" skipped="0""#),
        "{xml}"
    );
    assert!(xml.contains(r#"name="payment_recovery""#));
    assert!(
        xml.contains(r#"<failure message="FAIL" type="FAIL">"#),
        "{xml}"
    );
}

#[test]
fn run_needs_exactly_one_of_scenario_and_all() {
    let pkg = restaurant();
    let world = pkg.path().join("world.yaml");
    for args in [&[][..], &["--all", "--scenario", "payment_recovery"]] {
        let out = cli().arg("run").arg(&world).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(!pkg.path().join("runs").exists());
    }
}

#[test]
fn secret_variables_come_from_the_environment_and_never_reach_disk() {
    const SECRET: &str = "ORD-SEKRIT-1001";
    let pkg = restaurant();
    let path = pkg.path().join("scenarios/payment_recovery.yaml");
    let text = fs::read_to_string(&path).unwrap();
    let text = text.replace(
        r#"order_id: "ORD-1001""#,
        "order_id: {secret_env: WS_TEST_ORDER_ID}",
    );
    fs::write(&path, text).unwrap();
    let world = pkg.path().join("world.yaml");
    let run = |env: Option<&str>| {
        let mut cmd = cli();
        cmd.arg("run")
            .arg(&world)
            .args(["--scenario", "payment_recovery", "--out"])
            .arg(pkg.path().join("runs"))
            .env_remove("WS_TEST_ORDER_ID");
        if let Some(v) = env {
            cmd.env("WS_TEST_ORDER_ID", v);
        }
        cmd.output().unwrap()
    };

    let missing = run(None);
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("WS_TEST_ORDER_ID is not set"), "{stderr}");

    let out = run(Some(SECRET));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains(SECRET), "{stdout}");
    let dir = fs::read_dir(pkg.path().join("runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut masked = false;
    for entry in fs::read_dir(&dir).unwrap() {
        let file = entry.unwrap().path();
        let bytes = fs::read(&file).unwrap();
        let found = bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes());
        assert!(!found, "{} holds the secret", file.display());
        masked |= bytes.windows(10).any(|w| w == b"[secret:1]");
    }
    // The order ID is in the journal and the report, so it was masked there.
    assert!(masked, "the order ID was written and masked");

    // A load error that would quote the value names the secret instead.
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replacen("timeout_ms: 2000", "timeout_ms: $order_id", 1),
    )
    .unwrap();
    let bad = run(Some(SECRET));
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        !stderr.contains("SEK") && stderr.contains("[secret]"),
        "{stderr}"
    );
}
