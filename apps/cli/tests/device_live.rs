//! Live app-actor runs on real runtimes. Ignored by default; see docs/DEVICES.md.
//! Each test copies examples/greeter to a temporary package, builds the fixture
//! app from source, runs the scenarios, and checks that
//! the device was released.
//!
//! - `ios_*` needs macOS, Xcode and idb. `WORLDSPINDLE_IOS_DEVICE` overrides the
//!   simulator device type.
//!   `WORLDSPINDLE_IOS_SERVICES=slim` trims the simulator's services.
//! - `android_*` needs ANDROID_HOME with build-tools 35.0.0, platform 35 and an
//!   AVD. `WORLDSPINDLE_AVD` overrides its name (default `worldspindle_phone`).
//!   Set `WORLDSPINDLE_ANDROID_RUNNER=simee` to clone a Simee golden AVD.
//! - `WORLDSPINDLE_TIMEOUT_SCALE` overrides load-based timeout scaling (>= 1).
//! - `WORLDSPINDLE_BOOT_TIMEOUT_MS` sets an absolute boot limit.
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

fn parse_loadavg(text: &str) -> Option<f64> {
    let text = text.trim();
    let values = match text.strip_prefix('{') {
        Some(rest) => rest.strip_suffix('}')?,
        None => text,
    };
    let load = values.split_whitespace().next()?.parse::<f64>().ok()?;
    (load.is_finite() && load >= 0.0).then_some(load)
}

fn host_load() -> Option<f64> {
    let text = if cfg!(target_os = "macos") {
        let output = Command::new("/usr/sbin/sysctl")
            .args(["-n", "vm.loadavg"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()?
    } else if cfg!(target_os = "linux") {
        fs::read_to_string("/proc/loadavg").ok()?
    } else {
        return None;
    };
    parse_loadavg(&text)
}

fn scale_from(load: f64, cpus: usize) -> f64 {
    (load / cpus as f64).clamp(1.0, 4.0)
}

fn parse_scale(value: &std::ffi::OsStr) -> f64 {
    value
        .to_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 1.0)
        .expect("WORLDSPINDLE_TIMEOUT_SCALE must be a finite number >= 1")
}

fn timeout_scale() -> f64 {
    if let Some(value) = env::var_os("WORLDSPINDLE_TIMEOUT_SCALE") {
        let scale = parse_scale(&value);
        eprintln!("timeout scale {scale} (env WORLDSPINDLE_TIMEOUT_SCALE)");
        scale
    } else if let (Some(load), Ok(cpus)) = (host_load(), std::thread::available_parallelism()) {
        let scale = scale_from(load, cpus.get());
        eprintln!("timeout scale {scale} (load {load} on {cpus} CPUs)");
        scale
    } else {
        eprintln!("timeout scale 1 (load or CPU count unavailable)");
        1.0
    }
}

// sim-spec rejects higher values, including a scaled 60 s launch or a 4x boot.
fn scaled_ms(ms: u64, scale: f64, limit: u64) -> u64 {
    ((ms as f64 * scale).ceil() as u64).min(limit)
}

fn boot_timeout(explicit: Option<String>, scale: f64) -> Option<String> {
    // Both platforms use default_boot() in crates/sim-spec/src/lib.rs.
    explicit.or_else(|| (scale > 1.0).then(|| scaled_ms(180_000, scale, 600_000).to_string()))
}

fn timeout_digits(line: &str) -> Option<&str> {
    let body = line.split_once(" #").map_or(line, |(body, _)| body).trim();
    if let Some(value) = body.strip_prefix("timeout_ms: ") {
        return Some(value);
    }
    // Greeter writes actions, assertions and parallel branch steps as inline maps.
    if !["action: {", "assert: {", "- {id: "]
        .iter()
        .any(|start| body.starts_with(start))
    {
        return None;
    }
    let (_, tail) = body.rsplit_once(", timeout_ms: ")?;
    let tail = tail.strip_suffix('}')?.trim_end_matches('}');
    if tail.contains(['"', '\'']) {
        return None;
    }
    Some(
        tail.split_once(", expect_outcome: ")
            .map_or(tail, |(ms, _)| ms),
    )
}

// Steps without an explicit timeout_ms keep the loader's default.
fn scale_timeouts(text: &str, scale: f64) -> String {
    if scale == 1.0 {
        return text.to_owned();
    }
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if let Some(digits) = timeout_digits(line)
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Ok(ms) = digits.parse::<u64>()
        {
            let range = line.substr_range(digits).unwrap();
            result.push_str(&line[..range.start]);
            result.push_str(&scaled_ms(ms, scale, 60_000).to_string());
            result.push_str(&line[range.end..]);
        } else {
            result.push_str(line);
        }
    }
    result
}

#[test]
fn parses_host_load() {
    assert_eq!(parse_loadavg("{ 3.80 3.64 3.59 }\n"), Some(3.8));
    assert_eq!(parse_loadavg("0.42 0.39 0.40 2/512 123\n"), Some(0.42));
    for bad in ["", "garbage", "{ }", "{ 1", "-1", "NaN", "inf"] {
        assert_eq!(parse_loadavg(bad), None);
    }
}

#[test]
fn clamps_only_load_based_scales() {
    assert_eq!(scale_from(1.0, 4), 1.0);
    assert_eq!(scale_from(6.0, 4), 1.5);
    assert_eq!(scale_from(32.0, 4), 4.0);
    assert_eq!(parse_scale("5.5".as_ref()), 5.5);
    for bad in ["", "bad", "0.99", "NaN", "inf"] {
        assert!(std::panic::catch_unwind(|| parse_scale(bad.as_ref())).is_err());
    }
}

#[test]
fn rewrites_only_explicit_integer_timeouts() {
    let text = "  timeout_ms: 3   # keep 3\r\n\ntimeout_ms: 8";
    assert_eq!(scale_timeouts(text, 1.0), text);
    assert_eq!(
        scale_timeouts(text, 1.5),
        "  timeout_ms: 5   # keep 3\r\n\ntimeout_ms: 12"
    );
    let other = r#"boot_timeout_ms: 20
  x_timeout_ms: 30
  text: "timeout_ms: 40"
  action: {text: "name, timeout_ms: 40"}
  # timeout_ms: 50
  timeout_ms: "60"
  timeout_ms: -70
  timeout_ms: 80.0
  timeout_ms: 90ms
  timeout_ms: 100#bad
"#;
    assert_eq!(scale_timeouts(other, 2.0), other);
}

#[test]
fn scales_greeter_inline_steps_within_loader_limits() {
    let cases = [
        (
            "clear",
            "operation: clear_text, selector: {id: name}, timeout_ms: 45000}",
        ),
        ("scroll", "timeout_ms: 45000, expect_outcome: error}"),
        ("greet_both", "text: Grace, timeout_ms: 30000}}"),
        ("order", "expected: 1, timeout_ms: 15000}"),
    ];
    for (scenario, expected) in cases {
        let text =
            fs::read_to_string(example().join(format!("scenarios/{scenario}.yaml"))).unwrap();
        let scaled = scale_timeouts(&text, 1.5);
        assert!(scaled.contains(expected), "{scenario}");
        assert!(scaled.contains("operation: launch_app, timeout_ms: 60000}"));
    }
}

#[test]
fn boot_override_takes_precedence_over_scaling() {
    assert_eq!(boot_timeout(None, 1.0), None);
    assert_eq!(boot_timeout(None, 1.5).as_deref(), Some("270000"));
    assert_eq!(boot_timeout(None, 4.0).as_deref(), Some("600000"));
    assert_eq!(
        boot_timeout(Some("90000".into()), 2.0).as_deref(),
        Some("90000")
    );
}

/// The example's worlds and scenarios in a fresh directory, with the fixture
/// app built into its `apps/` folder.
fn package(app_src: &str, app: &str) -> tempfile::TempDir {
    let scale = timeout_scale();
    let boot = boot_timeout(env::var("WORLDSPINDLE_BOOT_TIMEOUT_MS").ok(), scale);
    let tmp = tempfile::tempdir().unwrap();
    let src = example();
    fs::create_dir(tmp.path().join("scenarios")).unwrap();
    for entry in fs::read_dir(src.join("scenarios")).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            tmp.path().join("scenarios").join(path.file_name().unwrap()),
            scale_timeouts(&text, scale),
        )
        .unwrap();
    }
    for world in [
        "world-android.yaml",
        "world-ios.yaml",
        "world-both.yaml",
        "world-orders-android.yaml",
        "world-orders-ios.yaml",
    ] {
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
        if let Some(ms) = &boot {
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
        if env::var("WORLDSPINDLE_IOS_SERVICES").as_deref() == Ok("slim") {
            text = text.replace("bundle_id:", "services: slim\n      bundle_id:");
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
        .env("GREETER_TOKEN", TOKEN)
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
        if runtime["platform"] == "ios" {
            let slim = env::var("WORLDSPINDLE_IOS_SERVICES").as_deref() == Ok("slim");
            assert_eq!(runtime["services"] == "slim", slim);
            assert_eq!(runtime["services_off"].is_u64(), slim);
            // CoreSimulator keeps the folder of a deleted simulator.
            let folder = format!(
                "/private/var/tmp/com.apple.CoreSimulator.SimDevice.{}",
                runtime["udid"].as_str().unwrap()
            );
            assert!(!Path::new(&folder).join("disabled.plist").exists());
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
        "symbols",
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
        "symbols",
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

const TOKEN: &str = "greeter-live-token";

/// `backend.py` on its fixed port, stopped when dropped.
struct Shop(std::process::Child);
impl Shop {
    fn start() -> Self {
        let mut child = Command::new("python3")
            .arg(example().join("backend.py"))
            .env("GREETER_TOKEN", TOKEN)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("run python3");
        let mut line = String::new();
        let out = child.stdout.take().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line).unwrap();
        let shop = Self(child);
        assert!(line.starts_with("listening"), "is port 18473 taken?");
        shop
    }
}
impl Drop for Shop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The app writes to the backend and the scenario reads what was stored.
fn orders(pkg: &Path, world: &str, no_device_left: fn(&Value)) {
    let _shop = Shop::start();
    let (code, report) = run(pkg, world, "order");
    assert_eq!(code, 0, "{}", summary(&report));
    check_pass(&report, &["phone"]);
    no_device_left(&report);
    let row = serde_json::json!([{"customer": "Ada", "total_minor": 2450}]);
    for assertion in report["assertions"].as_array().unwrap() {
        assert_eq!(assertion["rows"], row);
    }
    for entry in fs::read_dir(report["directory"].as_str().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        let leaked = bytes.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes());
        assert!(!leaked, "{} holds the token", path.display());
    }

    let (code, report) = run(pkg, world, "order_lost_negative");
    assert_eq!(code, 1, "{}", summary(&report));
    assert_eq!(report["assertions"][0]["status"], "PASS", "the screen");
    assert_eq!(report["assertions"][1]["status"], "FAIL", "the backend");
    assert_eq!(report["assertions"][1]["actual"], 0);
    // A mistyped name would be stored as someone else's order, not lost.
    assert_eq!(report["assertions"][1]["read"], 1, "only Ada's order");
    check_released(&report);
    no_device_left(&report);
}

#[test]
#[ignore = "needs macOS, Xcode, idb and python3"]
fn ios_orders_reach_the_backend() {
    let pkg = package("ios", "Greeter.app");
    orders(pkg.path(), "world-orders-ios.yaml", no_simulator_left);
}

#[test]
#[ignore = "needs ANDROID_HOME, an AVD, hardware acceleration and python3"]
fn android_orders_reach_the_backend() {
    let pkg = package("android", "greeter.apk");
    orders(pkg.path(), "world-orders-android.yaml", no_emulator_left);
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
