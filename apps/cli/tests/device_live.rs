//! Live app-actor runs on real runtimes. Ignored by default; see docs/DEVICES.md.
//! Each test copies examples/greeter to a temporary package, builds the fixture
//! app from source, runs the scenarios, and checks that
//! the device was released.
//!
//! - `ios_*` needs macOS, Xcode and idb. `WORLDSPINDLE_IOS_DEVICE` overrides the
//!   simulator device type.
//! - `android_*` needs ANDROID_HOME with build-tools 35.0.0, platform 35 and an
//!   AVD. `WORLDSPINDLE_AVD` overrides its name (default `worldspindle_phone`).
//!   Set `WORLDSPINDLE_ANDROID_RUNNER=simee` to clone a Simee golden AVD.
//! - `WORLDSPINDLE_BOOT_TIMEOUT_MS` raises the boot limit for slow hosts.
//! - `WORLDSPINDLE_RUNS_DIR` keeps run directories there instead of in the
//!   temporary package, so CI can upload them.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/greeter")
}

/// The example's worlds and scenarios in a fresh directory, with the fixture
/// app built into its `apps/` folder.
fn package(app_src: &str, app: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let src = example();
    fs::create_dir(tmp.path().join("scenarios")).unwrap();
    for entry in fs::read_dir(src.join("scenarios")).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(
            &path,
            tmp.path().join("scenarios").join(path.file_name().unwrap()),
        )
        .unwrap();
    }
    for world in ["world-android.yaml", "world-ios.yaml", "world-both.yaml"] {
        let mut text = fs::read_to_string(src.join(world)).unwrap();
        if env::var("WORLDSPINDLE_ANDROID_RUNNER").as_deref() == Ok("simee") {
            text = text.replace(
                "avd: worldspindle_phone",
                "runner: simee\n      avd: worldspindle_phone",
            );
        }
        if let Ok(avd) = env::var("WORLDSPINDLE_AVD") {
            text = text.replace("avd: worldspindle_phone", &format!("avd: {avd}"));
        }
        if let Ok(ms) = env::var("WORLDSPINDLE_BOOT_TIMEOUT_MS") {
            for app in [
                "package: dev.worldspindle.greeter",
                "bundle_id: dev.worldspindle.greeter",
            ] {
                text = text.replace(app, &format!("{app}\n      boot_timeout_ms: {ms}"));
            }
        }
        if let Ok(device) = env::var("WORLDSPINDLE_IOS_DEVICE") {
            text = text.replace(
                "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro",
                &device,
            );
        }
        fs::write(tmp.path().join(world), text).unwrap();
    }
    fs::create_dir(tmp.path().join("apps")).unwrap();
    let script = src.join("app-src").join(app_src).join("build.sh");
    let built = Command::new(&script)
        .arg(tmp.path().join("apps").join(app))
        .status()
        .expect("run the fixture build script");
    assert!(built.success(), "{} failed", script.display());
    tmp
}

/// Runs one scenario and returns the exit code and report.
fn run(pkg: &Path, world: &str, scenario: &str) -> (i32, Value) {
    let out = env::var_os("WORLDSPINDLE_RUNS_DIR").map_or_else(|| pkg.join("runs"), PathBuf::from);
    let output = Command::new(env!("CARGO_BIN_EXE_sim-cli"))
        .args(["run", world, "--scenario", scenario, "--out"])
        .arg(&out)
        .current_dir(pkg)
        .output()
        .expect("launch sim-cli");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = stdout
        .lines()
        .find(|l| l.ends_with("report.json"))
        .unwrap_or_else(|| {
            panic!(
                "no report: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let mut value: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    // The report does not serialize its directory; checks read artifacts from it.
    let dir = Path::new(report).parent().unwrap();
    value["directory"] = Value::from(dir.to_str().unwrap());
    (output.status.code().unwrap(), value)
}

/// Status, errors and each step's result, for failure messages.
fn summary(report: &Value) -> String {
    let steps: Vec<String> = (report["steps"].as_array().into_iter().flatten())
        .map(|s| format!("{} {} {}", s["id"], s["status"], s["outcome"]))
        .collect();
    format!(
        "status {} errors {} steps [{}]",
        report["status"],
        report["errors"],
        steps.join(", ")
    )
}

fn check_pass(report: &Value, actors: &[&str]) {
    assert_eq!(report["status"], "PASS", "{}", summary(report));
    assert_eq!(report["manifest"]["fidelity"], "real-runtime");
    for actor in actors {
        let runtime = &report["manifest"]["runtimes"][actor];
        assert!(runtime.is_object(), "{actor}");
        if runtime["platform"] == "android"
            && env::var("WORLDSPINDLE_ANDROID_RUNNER").as_deref() == Ok("simee")
        {
            let run = report["run_id"].as_str().unwrap();
            assert_eq!(runtime["runner"], "simee");
            assert_eq!(runtime["golden"], runtime["avd"]);
            assert_eq!(runtime["clone"], format!("worldspindle-{run}-{actor}"));
            assert_eq!(runtime["read_only"], true);
        }
        assert!(report["artifacts"][format!("{actor}-screen.png")].is_string());
        assert!(report["artifacts"][format!("{actor}-ui.json")].is_string());
        // The log must hold the app's own lines: `log show` prints a header
        // even when its process filter matches nothing.
        let log = format!("{actor}-device.log");
        assert!(report["artifacts"][&log].is_string(), "{log}");
        let dir = PathBuf::from(report["directory"].as_str().unwrap());
        let text = String::from_utf8_lossy(&fs::read(dir.join(&log)).unwrap()).into_owned();
        let app = if runtime["platform"] == "android" {
            "dev.worldspindle.greeter"
        } else {
            "Greeter["
        };
        assert!(text.contains(app), "{log} has no {app} lines");
    }
    check_released(report);
}

fn check_released(report: &Value) {
    let cleanup = report["cleanup"].as_array().unwrap();
    assert!(!cleanup.is_empty());
    for record in cleanup {
        assert_eq!(record["ok"], true, "{record}");
    }
}

fn no_simulator_left(report: &Value) {
    let list = Command::new("/usr/bin/xcrun")
        .args(["simctl", "list", "devices"])
        .output()
        .unwrap();
    let run = report["run_id"].as_str().unwrap();
    assert!(!String::from_utf8_lossy(&list.stdout).contains(run));
    let companions = Command::new("/usr/bin/pgrep")
        .args(["-fl", "idb_companion"])
        .output()
        .unwrap();
    let udid = report["manifest"]["runtimes"]["phone"]["udid"]
        .as_str()
        .or(report["manifest"]["runtimes"]["ios"]["udid"].as_str())
        .unwrap();
    assert!(!String::from_utf8_lossy(&companions.stdout).contains(udid));
}

#[test]
#[ignore = "needs macOS, Xcode and idb"]
fn ios_greeter_end_to_end() {
    let pkg = package("ios", "Greeter.app");
    for scenario in [
        "greet",
        "scroll",
        "clear",
        "permission_preset",
        "permission_dialog_ios",
        "multiline_ios",
        "keyboard_ios",
    ] {
        let (code, report) = run(pkg.path(), "world-ios.yaml", scenario);
        assert_eq!(code, 0, "{}", summary(&report));
        check_pass(&report, &["phone"]);
        no_simulator_left(&report);
    }
    let (code, report) = run(pkg.path(), "world-ios.yaml", "greet_wrong_name_negative");
    assert_eq!(code, 1, "the negative scenario must fail");
    assert_eq!(report["assertions"][0]["actual"], "Hello, Ada");
    check_released(&report);
    no_simulator_left(&report);
}

#[test]
#[ignore = "needs ANDROID_HOME, an AVD and hardware acceleration"]
fn android_greeter_end_to_end() {
    let pkg = package("android", "greeter.apk");
    for scenario in [
        "greet",
        "scroll",
        "clear",
        "back",
        "permission_preset",
        "permission_dialog_android",
    ] {
        let (code, report) = run(pkg.path(), "world-android.yaml", scenario);
        assert_eq!(code, 0, "{}", summary(&report));
        check_pass(&report, &["phone"]);
        no_emulator_left(&report);
    }
    let (code, report) = run(
        pkg.path(),
        "world-android.yaml",
        "greet_wrong_name_negative",
    );
    assert_eq!(code, 1, "the negative scenario must fail");
    assert_eq!(report["assertions"][0]["actual"], "Hello, Ada");
    check_released(&report);
    no_emulator_left(&report);
}

fn no_emulator_left(report: &Value) {
    let serial = report["manifest"]["runtimes"]["phone"]["serial"]
        .as_str()
        .unwrap();
    let adb = PathBuf::from(env::var_os("ANDROID_HOME").expect("ANDROID_HOME"))
        .join("platform-tools/adb");
    let devices = Command::new(adb).arg("devices").output().unwrap();
    assert!(!String::from_utf8_lossy(&devices.stdout).contains(serial));
}

#[test]
#[ignore = "needs everything the iOS and Android tests need"]
fn both_platforms_in_one_world() {
    let pkg = package("ios", "Greeter.app");
    let android = package("android", "greeter.apk");
    fs::copy(
        android.path().join("apps/greeter.apk"),
        pkg.path().join("apps/greeter.apk"),
    )
    .unwrap();
    let (code, report) = run(pkg.path(), "world-both.yaml", "greet_both");
    assert_eq!(code, 0, "{}", summary(&report));
    check_pass(&report, &["android", "ios"]);
    no_simulator_left(&report);
}
