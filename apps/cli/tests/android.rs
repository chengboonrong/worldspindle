//! Fake SDK programs verify command construction and failure behavior without a device.
#![cfg(unix)]
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

const ADB: &str = r#"#!/bin/sh
set -eu
echo "$*" >> "$STUB/calls"
case "$*" in
 "version") echo 'Android Debug Bridge version 1.0.41';;
 "devices -l")
    echo "List of devices attached"
    echo "emulator-5554 ${STATE:-device} model:Test"
    if test -n "${DUPLICATE:-}"; then echo "emulator-5554 device"; fi
    echo "physical-test device";;
 "-s emulator-5554 shell getprop sys.boot_completed") echo "${BOOT:-1}";;
 "-s emulator-5554 exec-out screencap -p") /bin/cat "$STUB/frame";;
 "-s emulator-5554 shell mkdir /data/local/tmp/worldspindle-"*) exit "${MKDIR:-0}";;
 "-s emulator-5554 shell uiautomator dump /data/local/tmp/worldspindle-"*) exit "${DUMP:-0}";;
 "-s emulator-5554 exec-out cat /data/local/tmp/worldspindle-"*) echo '<hierarchy><node text="Pay"/></hierarchy>';;
 "-s emulator-5554 shell rm -f /data/local/tmp/worldspindle-"*) exit "${RM:-0}";;
 "-s emulator-5554 shell rmdir /data/local/tmp/worldspindle-"*) exit 0;;
 "-s emulator-5554 logcat -d -t 200 --pid=123") echo "test log line";;
 *) exit 11;;
esac
"#;
/// `cp` writes the script, so this process never holds it open for writing:
/// a child forked by another test thread would inherit that descriptor, and
/// Linux then refuses to run the file ("Text file busy").
fn executable(path: &Path, script: &str) {
    let source = path.with_extension("script");
    fs::write(&source, script).unwrap();
    assert!(
        Command::new("cp")
            .arg(&source)
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn setup() -> (TempDir, Command) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("platform-tools");
    fs::create_dir(&bin).unwrap();
    executable(&bin.join("adb"), ADB);
    // Minimal opaque grayscale PNG.
    fs::write(
        root.join("frame"),
        [
            137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 0, 0, 0, 0, 58, 126, 155, 85, 0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 96, 0, 0,
            0, 2, 0, 1, 72, 175, 164, 113, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ],
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sim-cli"));
    cmd.env_clear()
        .current_dir(root)
        .env("STUB", root)
        .env("ANDROID_HOME", root)
        .env("PATH", root)
        .arg("android");
    (dir, cmd)
}
fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
}
fn calls(tmp: &TempDir) -> String {
    fs::read_to_string(tmp.path().join("calls")).unwrap_or_default()
}
const CAPTURE: [&str; 3] = ["capture", "--serial", "emulator-5554"];
const MIRROR: [&str; 5] = ["mirror", "--serial", "emulator-5554", "--seconds", "4"];

#[test]
fn missing_sdk_and_no_implicit_phone() {
    let (dir, mut cmd) = setup();
    let out = cmd.arg("devices").output().unwrap();
    assert!(out.status.success());
    assert_eq!(json(&out)["emulators"].as_array().unwrap().len(), 1);
    assert_eq!(json(&out)["scrcpy"]["status"], "missing");
    let out = cmd.env_remove("ANDROID_HOME").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("UNSUPPORTED"));
    assert!(!dir.path().join("runs").exists());
}
#[test]
fn target_must_be_unique_online_and_booted() {
    for (key, value) in [
        ("STATE", "offline"),
        ("STATE", "unauthorized"),
        ("DUPLICATE", "yes"),
        ("BOOT", "0"),
    ] {
        let (dir, mut cmd) = setup();
        let out = cmd.args(CAPTURE).env(key, value).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!calls(&dir).contains("screencap"));
    }
    let (dir, mut cmd) = setup();
    assert!(
        !cmd.args(["capture", "--serial", "physical-test"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(calls(&dir).is_empty());
}
#[test]
fn capture_hashes_and_opt_in_logs() {
    for logs in [false, true] {
        let (dir, mut cmd) = setup();
        cmd.args(CAPTURE);
        if logs {
            cmd.args(["--pid", "123"]);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let report = json(&out);
        let root = dir.path().join(report["directory"].as_str().unwrap());
        let manifest: Value =
            serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
        for (name, hash) in manifest["artifacts_sha256"].as_object().unwrap() {
            assert_eq!(
                hash.as_str().unwrap(),
                sim_spec::sha256(&fs::read(root.join(name)).unwrap())
            );
        }
        assert_eq!(root.join("logcat.txt").exists(), logs);
        assert_eq!(calls(&dir).contains("logcat"), logs);
        assert!(calls(&dir).contains("shell rmdir"));
        assert!(root.join("ui.xml").exists() && root.join("screen.png").exists());
    }
}
#[test]
fn cleanup_after_failure_and_only_when_owned() {
    for key in ["MKDIR", "DUMP", "RM"] {
        let (dir, mut cmd) = setup();
        let out = cmd.args(CAPTURE).env(key, "3").output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!dir.path().join("runs").exists());
        assert!(calls(&dir).contains("shell mkdir"), "{out:?}");
        assert_eq!(calls(&dir).contains("shell rmdir"), key != "MKDIR");
        if key == "RM" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("failed to remove"))
        }
    }
}
#[test]
fn mirror_fallback_never_claims_interactive_success() {
    for state in ["missing", "failed", "ok"] {
        let (dir, mut cmd) = setup();
        if state != "missing" {
            executable(
                &dir.path().join("scrcpy"),
                "#!/bin/sh\necho \"$*\" >> \"$STUB/calls\"\nexit \"$RESULT\"\n",
            );
            cmd.env("RESULT", if state == "ok" { "0" } else { "1" });
        }
        let out = cmd.args(MIRROR).output().unwrap();
        if state == "ok" {
            assert!(out.status.success());
            assert_eq!(json(&out)["mode"], "scrcpy");
            assert!(calls(&dir).contains(
                "--serial=emulator-5554 --time-limit=4 --no-audio --no-clipboard-autosync"
            ));
            assert!(!calls(&dir).contains("screencap"));
        } else {
            assert_eq!(out.status.code(), Some(2));
            assert_eq!(json(&out)["mode"], "screenshot_only");
            assert!(calls(&dir).contains("screencap"));
        }
    }
}
