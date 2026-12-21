//! Run explicitly on a disposable, unlocked AVD. See docs/ANDROID.md.
//! Never print UI contents, screenshots, or raw logcat output in CI.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn cli(args: &[&str], out: &Path) -> Output {
    // Keep scrcpy off PATH to test the static fallback even on developer machines.
    Command::new(env!("CARGO_BIN_EXE_sim-cli"))
        .arg("android")
        .args(args)
        .current_dir(out)
        .env("PATH", out)
        .output()
        .expect("launch sim-cli")
}

fn report(output: Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "CLI error: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("CLI returned invalid JSON")
}

fn adb(serial: &str, args: &[&str]) -> String {
    let sdk = PathBuf::from(
        env::var_os("ANDROID_HOME").expect("set ANDROID_HOME to an absolute SDK path"),
    );
    assert!(sdk.is_absolute());
    let binary = sdk
        .join("platform-tools")
        .join(format!("adb{}", env::consts::EXE_SUFFIX));
    let mut command = tokio::process::Command::new(binary);
    command
        .kill_on_drop(true)
        .args(["-s", serial])
        .args(args)
        .env_remove("ADB_SERVER_SOCKET")
        .env_remove("ANDROID_ADB_SERVER_ADDRESS")
        .env_remove("ANDROID_ADB_SERVER_PORT");
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(30), command.output()).await
        })
        .expect("ADB helper timed out")
        .expect("start SDK adb");
    assert!(result.status.success(), "ADB command failed: {args:?}");
    String::from_utf8(result.stdout).expect("ADB text")
}

fn scratch(serial: &str) -> Vec<String> {
    let mut paths: Vec<String> = adb(serial, &["shell", "ls", "-1", "/data/local/tmp"])
        .lines()
        .filter(|name| name.starts_with("worldspindle-"))
        .map(str::to_owned)
        .collect();
    paths.sort();
    paths
}

fn check_files(out: &Path, record: &Value, names: &[&str]) -> PathBuf {
    let dir = out.join(record["directory"].as_str().expect("missing directory"));
    assert_eq!(dir.parent().unwrap(), out.join("runs"));
    let bytes = fs::read(dir.join("manifest.json")).unwrap();
    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
    let mut expected = record.clone();
    expected.as_object_mut().unwrap().remove("directory");
    assert_eq!(manifest, expected);
    assert_eq!(manifest["source"], "adb");
    let hashes = manifest["artifacts_sha256"].as_object().unwrap();
    assert_eq!(hashes.len(), names.len());
    for name in names {
        let raw = fs::read(dir.join(name)).unwrap();
        assert_eq!(hashes[*name], sim_spec::sha256(&raw));
    }
    let png = fs::read(dir.join("screen.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert!(width > 0 && height > 0);
    println!(
        "Verified {width}x{height} screenshot and {} artifact hashes",
        names.len()
    );
    dir
}

/// The app named by a focused "Application Not Responding" dialog. On a
/// cold AVD the launcher can hang long enough to raise one, and the dialog
/// then keeps focus over Settings however often Settings is relaunched.
fn anr_package(windows: &str) -> Option<&str> {
    windows.lines().find_map(|line| {
        let rest = line
            .trim_start()
            .strip_prefix("mCurrentFocus=Window{")?
            .split_once("Application Not Responding: ")?
            .1;
        // The title names the process; `pkg:name` runs in package `pkg`.
        let process = rest.split(|c: char| c == '}' || c.is_whitespace()).next()?;
        Some(process.split(':').next()?).filter(|p| !p.is_empty())
    })
}

fn settings_focused(windows: &str) -> bool {
    windows.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("mCurrentFocus=Window{") && line.contains(" com.android.settings/")
    })
}

#[test]
fn focus_requires_the_current_settings_window() {
    assert!(settings_focused(
        "  mCurrentFocus=Window{abc u0 com.android.settings/.Settings}"
    ));
    for other in [
        "",
        "mCurrentFocus=null",
        "mFocusedApp=ActivityRecord{abc u0 com.android.settings/.Settings}",
        "mCurrentFocus=Window{abc u0 com.android.settings.other/.Settings}",
        "mCurrentFocus=Window{abc u0 com.android.systemui/.Dialog}\nmLastFocus=Window{abc u0 com.android.settings/.Settings}",
    ] {
        assert!(!settings_focused(other));
        assert_eq!(anr_package(other), None);
    }
    assert_eq!(
        anr_package(
            "  mCurrentFocus=Window{9f2 u0 Application Not Responding: com.google.android.apps.nexuslauncher}"
        ),
        Some("com.google.android.apps.nexuslauncher")
    );
    assert_eq!(
        anr_package("mCurrentFocus=Window{9f2 u0 Application Not Responding: com.x:remote}"),
        Some("com.x")
    );
    for none in [
        "mFocusedApp=Window{9f2 u0 Application Not Responding: x}",
        "mCurrentFocus=Window{9f2 u0 Application Not Responding: }",
    ] {
        assert_eq!(anr_package(none), None);
    }
}

// A cold AVD may replace the foreground window while accessibility starts.
// Require four consecutive focus samples before the first UIAutomator dump.
// Avoid logging window contents. A capture error still fails immediately.
enum Focus {
    Settings,
    NotResponding(String),
    Unstable,
}

fn wait_for_settings(target: &str) -> Focus {
    let mut consecutive = 0;
    for _ in 0..10 {
        let windows = adb(target, &["shell", "dumpsys", "window"]);
        if let Some(package) = anr_package(&windows) {
            return Focus::NotResponding(package.to_owned());
        }
        if settings_focused(&windows) {
            consecutive += 1;
            if consecutive == 4 {
                return Focus::Settings;
            }
        } else {
            consecutive = 0;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Focus::Unstable
}

fn capture_settings(target: &str, out: &Path, before: &[String]) -> PathBuf {
    for attempt in 1..=3 {
        adb(target, &["shell", "input", "keyevent", "KEYCODE_WAKEUP"]);
        adb(target, &["shell", "wm", "dismiss-keyguard"]);
        let launch = adb(
            target,
            &[
                "shell",
                "am",
                "start",
                "-W",
                "-a",
                "android.settings.SETTINGS",
            ],
        );
        assert!(launch.contains("Status: ok"), "Settings did not open");
        match wait_for_settings(target) {
            Focus::Settings => {}
            Focus::NotResponding(package) => {
                // The dialog closes when the hung process dies.
                eprintln!("{package} not responding on attempt {attempt}; stopping it");
                adb(target, &["shell", "am", "force-stop", &package]);
                continue;
            }
            Focus::Unstable => {
                eprintln!("Settings focus not stable on attempt {attempt}");
                continue;
            }
        }
        let pid = adb(target, &["shell", "pidof", "com.android.settings"]);
        let pid = pid
            .trim()
            .parse::<std::num::NonZeroU32>()
            .expect("one Settings process");
        let capture = report(
            cli(
                &["capture", "--serial", target, "--pid", &pid.to_string()],
                out,
            ),
            0,
        );
        assert_eq!(capture["mode"], "capture");
        assert_eq!(capture["serial"], target);
        assert_eq!(capture["logcat_pid"], pid.get());
        let dir = check_files(out, &capture, &["screen.png", "ui.xml", "logcat.txt"]);
        let xml = fs::read_to_string(dir.join("ui.xml")).unwrap();
        assert_eq!(scratch(target), before, "UI dump left a scratch directory");
        if xml.contains(r#"package="com.android.settings""#) {
            return dir;
        }
        let foreground = if xml.contains(r#"package="com.android.systemui""#) {
            "system UI"
        } else if xml.contains("launcher") {
            "launcher"
        } else if xml.contains(r#"package="android""#) {
            "system dialog"
        } else {
            "other"
        };
        eprintln!("Settings missing on attempt {attempt} (observed {foreground})");
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
    panic!("Settings did not stabilize in the foreground and hierarchy after three launches");
}

#[test]
#[ignore = "requires ANDROID_HOME and ANDROID_SERIAL for a disposable running AVD"]
fn live_emulator() {
    let target = env::var("ANDROID_SERIAL").expect("set ANDROID_SERIAL to an emulator serial");
    assert!(target.strip_prefix("emulator-").is_some_and(|port| {
        port.parse::<u16>()
            .is_ok_and(|n| n > 0 && n.to_string() == port)
    }));
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path();
    let inventory = report(cli(&["devices"], out), 0);
    assert_eq!(
        inventory["emulators"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["serial"] == target && row["state"] == "device")
            .count(),
        1,
        "expected exactly one matching online AVD"
    );
    assert!(
        ["ro.boot.qemu", "ro.kernel.qemu"].iter().any(|key| adb(
            &target,
            &["shell", "getprop", key]
        )
        .trim()
            == "1"),
        "expected an emulator"
    );
    let api = adb(&target, &["shell", "getprop", "ro.build.version.sdk"]);
    if let Ok(expected) = env::var("WORLDSPINDLE_TEST_API") {
        assert_eq!(api.trim(), expected);
    }
    println!("Testing {target} on Android API {}", api.trim());
    let before = scratch(&target);

    let dir = capture_settings(&target, out, &before);

    let fallback = report(
        cli(&["mirror", "--serial", &target, "--seconds", "1"], out),
        2,
    );
    assert_eq!(fallback["mode"], "screenshot_only");
    assert_eq!(fallback["interactive"], false);
    assert_eq!(fallback["serial"], target);
    assert_ne!(dir, check_files(out, &fallback, &["screen.png"]));
    println!(
        "Verified Settings hierarchy, PID-scoped log capture, cleanup and screenshot fallback"
    );
}
