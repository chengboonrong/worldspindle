//! The SDK boots an AVD read-only. Simee boots a disposable clone of a golden
//! AVD. Once the serial is known both runners use the same ADB commands.
#[cfg(test)]
mod port_tests;
#[cfg(all(test, unix))]
mod simee_tests;

use super::{DeviceError as Error, Element, Frame, Result, Snapshot, on_path};
use crate::{
    android::{Android, AndroidError},
    process::output,
};
use serde_json::{Value, json};
use sim_spec::{AndroidApp, AndroidRunner, Grant, Permission};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    net::TcpListener,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    time::{Instant, sleep},
};

const SMALL: u64 = 64 * 1024;
const SDK_PORTS: RangeInclusive<u16> = 5554..=5616;
const SIMEE_PORTS: &str = "5618-5680";

/// One word for a POSIX shell: single quotes, with each `'` closed, escaped
/// and reopened.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn adb_err(step: &'static str) -> impl FnOnce(AndroidError) -> Error {
    move |e| match e {
        AndroidError::Cancelled => Error::Cancelled,
        e => Error::Tool(step, e.to_string()),
    }
}

pub(super) struct Apk<'a> {
    pub path: &'a Path,
    pub sha256: &'a str,
}

pub(crate) struct App {
    android: Android,
    serial: String,
    component: String,
    instance: RefCell<Option<Instance>>,
    /// Why each repeated screen read was repeated. The cleanup record lists them.
    retries: RefCell<Vec<String>>,
}

enum Instance {
    Sdk { child: Child, port: ReservedPort },
    Simee(Simee),
}

struct Simee {
    exe: PathBuf,
    name: String,
}

impl App {
    pub(super) async fn boot(
        spec: &AndroidApp,
        apk: Apk<'_>,
        name: &str,
        log: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        let simee = match spec.runner {
            AndroidRunner::Sdk => None,
            AndroidRunner::Simee => {
                Some(on_path("simee", &env::var_os("PATH").unwrap_or_default())?)
            }
        };
        let android = Android::discover(cancel.clone()).map_err(|_| Error::Missing("adb"))?;
        Self::boot_with_tools(spec, apk, name, log, cancel, android, simee).await
    }

    async fn boot_with_tools(
        spec: &AndroidApp,
        apk: Apk<'_>,
        name: &str,
        log: &Path,
        cancel: watch::Receiver<bool>,
        android: Android,
        simee: Option<PathBuf>,
    ) -> Result<(Self, Value)> {
        let (serial, instance) = match simee {
            None => Self::start_sdk(&android, spec, log).await?,
            Some(exe) => {
                let clone = Simee {
                    exe,
                    name: name.into(),
                };
                let serial = clone.start(&android, spec, cancel.clone()).await?;
                (serial, Instance::Simee(clone))
            }
        };
        let app = Self {
            android,
            serial,
            component: String::new(),
            instance: RefCell::new(Some(instance)),
            retries: RefCell::default(),
        };
        match app.prepare(spec, apk, log, cancel).await {
            Ok((component, mut info)) => {
                if spec.runner == AndroidRunner::Simee {
                    info["runner"] = json!(spec.runner);
                    info["golden"] = json!(spec.avd);
                    info["clone"] = json!(name);
                }
                Ok((Self { component, ..app }, info))
            }
            Err(e) => Err(e.after_cleanup(app.shutdown().await)),
        }
    }

    async fn start_sdk(
        android: &Android,
        spec: &AndroidApp,
        log: &Path,
    ) -> Result<(String, Instance)> {
        let emulator = android.emulator().map_err(|_| Error::Missing("emulator"))?;
        let taken = android
            .serials(true)
            .await
            .map_err(adb_err("adb devices"))?;
        let port = free_port(&taken)?;
        let serial = format!("emulator-{}", port.0);
        let mut command = android.command(&emulator);
        command
            .args(["-avd", &spec.avd, "-port", &port.0.to_string()])
            .args(["-read-only", "-no-snapshot", "-no-boot-anim", "-no-audio"])
            .arg("-no-window")
            .stdin(Stdio::null())
            .stdout(Stdio::from(open_log(log)?))
            .stderr(Stdio::from(open_log(log)?))
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|e| Error::Tool("start emulator", e.to_string()))?;
        Ok((serial, Instance::Sdk { child, port }))
    }

    async fn prepare(
        &self,
        spec: &AndroidApp,
        apk: Apk<'_>,
        log: &Path,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<(String, Value)> {
        let deadline = Instant::now() + Duration::from_millis(spec.boot_timeout_ms);
        loop {
            if let Some(Instance::Sdk { child, .. }) = self.instance.borrow_mut().as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                return Err(Error::Exited(status.code(), last_line(log)));
            }
            // An emulator that is still starting is not yet an ADB device.
            if let Ok(out) = self.shell(&["getprop", "sys.boot_completed"]).await
                && out.trim() == "1"
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(Error::BootTimeout);
            }
            tokio::select! {
                Ok(_) = cancel.wait_for(|c| *c) => return Err(Error::Cancelled),
                _ = sleep(Duration::from_secs(1)) => {}
            }
        }
        let args = ["-s", &self.serial, "logcat", "-c"];
        (self.android)
            .adb_run(&args, SMALL, Duration::from_secs(15), true)
            .await
            .map_err(adb_err("adb logcat -c"))?;
        for key in [
            "window_animation_scale",
            "transition_animation_scale",
            "animator_duration_scale",
        ] {
            self.shell(&["settings", "put", "global", key, "0"]).await?;
        }
        let path = apk.path.to_str().ok_or(Error::Invalid("APK path"))?;
        let args = ["-s", &self.serial, "install", "-r", "-t", path];
        (self.android)
            .adb_run(&args, SMALL, Duration::from_secs(120), true)
            .await
            .map_err(adb_err("adb install"))?;
        // Resolving a launcher alone could select an unrelated preinstalled
        // app. This actor installs one APK, so require one matching file.
        let installed = self.shell(&["pm", "path", &spec.package]).await?;
        let path = installed
            .trim()
            .strip_prefix("package:")
            .filter(|p| p.starts_with('/') && p.ends_with(".apk") && !p.contains(['\n', '\r']))
            .ok_or(Error::Invalid("pm path"))?;
        let digest = self.shell(&["sha256sum", &sh_quote(path)]).await?;
        if digest.split_whitespace().next() != Some(apk.sha256) {
            return Err(Error::Invalid("installed APK"));
        }
        let resolved = self
            .shell(&[
                "cmd",
                "package",
                "resolve-activity",
                "--brief",
                "-c",
                "android.intent.category.LAUNCHER",
                &spec.package,
            ])
            .await?;
        let component = launcher(&resolved, &spec.package)?;
        let api = self.shell(&["getprop", "ro.build.version.sdk"]).await?;
        let info = json!({
            "platform": "android", "avd": spec.avd, "serial": self.serial,
            "api_level": api.trim(), "component": component, "read_only": true,
        });
        Ok((component, info))
    }

    /// `adb shell` joins its arguments into one device shell command. Callers
    /// pass validated tokens or loader-checked text only.
    async fn shell(&self, args: &[&str]) -> Result<String> {
        let mut full = vec!["-s", &self.serial, "shell"];
        full.extend(args);
        let out = (self.android)
            .adb_run(&full, SMALL, Duration::from_secs(30), true)
            .await
            .map_err(adb_err("adb shell"))?;
        String::from_utf8(out).map_err(|_| Error::Invalid("adb shell"))
    }

    /// Sets each permission with `pm`, then reads it back, because `pm grant`
    /// succeeds silently for a permission the app does not request. Only the
    /// names the app requests are set, so an app asking only for coarse
    /// location works. `deny` also marks them user-fixed so the app cannot
    /// ask again, as on iOS.
    pub async fn permit(&self, permissions: &BTreeMap<Permission, Grant>) -> Result<()> {
        let package = self.component.split('/').next().unwrap_or_default();
        let before = self.dumpsys(package).await?;
        let mut set = Vec::new();
        for (&permission, &grant) in permissions {
            let names = requested(&before, permission);
            let (first, flags) = match grant {
                Grant::Allow => ("grant", "clear-permission-flags"),
                Grant::Deny => ("revoke", "set-permission-flags"),
                Grant::Ask => ("revoke", "clear-permission-flags"),
            };
            let start = set.len();
            for name in names {
                self.shell(&["pm", flags, package, name, "user-set", "user-fixed"])
                    .await?;
                self.shell(&["pm", first, package, name]).await?;
                set.push((name, grant));
            }
            if set.len() == start {
                return Err(Error::Tool(
                    "permissions",
                    format!("{package} requests no {permission:?} permission"),
                ));
            }
        }
        let after = self.dumpsys(package).await?;
        for (name, grant) in set {
            if granted(&after, name) != Some(grant == Grant::Allow) {
                return Err(Error::Tool("permissions", format!("{name} did not change")));
            }
        }
        Ok(())
    }

    async fn dumpsys(&self, package: &str) -> Result<String> {
        let args = ["-s", &self.serial, "shell", "dumpsys", "package", package];
        let out = (self.android)
            .adb_run(&args, 4 * 1024 * 1024, Duration::from_secs(30), true)
            .await
            .map_err(adb_err("dumpsys package"))?;
        String::from_utf8(out).map_err(|_| Error::Invalid("dumpsys package"))
    }

    pub async fn launch(&self) -> Result<()> {
        let out = self
            .shell(&["am", "start", "-S", "-W", "-n", &self.component])
            .await?;
        let invalid = || Error::Tool("am start", "launch not confirmed".into());
        if !out.lines().any(|l| l.trim() == "Status: ok") {
            return Err(invalid());
        }
        let (owner, activity) = out
            .lines()
            .find_map(|l| l.trim().strip_prefix("Activity: "))
            .and_then(|a| a.split_once('/'))
            .filter(|(_, activity)| !activity.is_empty())
            .ok_or_else(invalid)?;
        if owner == self.package()? {
            return Ok(());
        }
        // A request in onCreate can make -W report the permission activity.
        // A successful read of some other window cannot confirm this launch.
        if Self::permission_controller(owner) && activity.ends_with(".GrantPermissionsActivity") {
            self.checked_snapshot(Some(owner)).await?;
            return Ok(());
        }
        Err(invalid())
    }

    fn package(&self) -> Result<&str> {
        self.component
            .split_once('/')
            .map(|(p, _)| p)
            .ok_or(Error::Invalid("component"))
    }

    fn permission_controller(owner: &str) -> bool {
        matches!(
            owner,
            "com.android.permissioncontroller"
                | "com.google.android.permissioncontroller"
                | "com.android.packageinstaller"
                | "com.google.android.packageinstaller"
        )
    }

    pub async fn snapshot(&self) -> Result<Snapshot> {
        self.checked_snapshot(None).await
    }

    async fn checked_snapshot(&self, controller: Option<&str>) -> Result<Snapshot> {
        let package = self.package()?;
        let activities = ["dumpsys", "activity", "activities"];
        let invalid = || Error::Invalid("foreground application");
        for attempt in 0..3 {
            if attempt > 0 {
                // Android can omit topResumedActivity while a prompt opens.
                // Never reuse a tree from an incomplete pair of samples.
                let _ = super::FOREGROUND_PENDING.try_with(|pending| pending.set(true));
                self.retries
                    .borrow_mut()
                    .push("foreground application unsettled".into());
                sleep(Duration::from_millis(150)).await;
            }
            let before = self.shell(&activities).await?;
            let Some((record, current)) = Self::resumed(&before, package)? else {
                continue;
            };
            let (owner, snapshot) = self.read_window().await?;
            if controller.is_some_and(|expected| expected != owner) {
                return Err(invalid());
            }
            if owner != current {
                // The prompt opened or closed during the dump.
                if (current == package && Self::permission_controller(&owner)) || owner == package {
                    continue;
                }
                return Err(invalid());
            }
            if owner != package {
                let after = self.shell(&activities).await?;
                let Some((confirmed, _)) = Self::resumed(&after, package)? else {
                    continue;
                };
                if confirmed != record {
                    return Err(invalid());
                }
            }
            let _ = super::FOREGROUND_PENDING.try_with(|pending| pending.set(false));
            return Ok(snapshot);
        }
        Err(invalid())
    }

    /// Only an absent record is transient. A present record must identify
    /// this app or a permission activity it opened.
    fn resumed<'a>(dump: &'a str, package: &str) -> Result<Option<(&'a str, &'a str)>> {
        let invalid = || Error::Invalid("resumed activity");
        let Some(resumed) = dump
            .lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix("topResumedActivity="))
        else {
            return Ok(None);
        };
        if !resumed.starts_with("ActivityRecord{") {
            return Err(invalid());
        }
        let (owner, activity) = resumed
            .split_whitespace()
            .find_map(|word| word.split_once('/'))
            .ok_or_else(invalid)?;
        if owner == package {
            return Ok(Some((resumed, owner)));
        }
        if !Self::permission_controller(owner) {
            return Err(Error::Invalid("foreground application"));
        }
        let invalid = || Error::Invalid("permission dialog owner");
        if !activity.ends_with(".GrantPermissionsActivity") {
            return Err(invalid());
        }
        let caller = dump
            .lines()
            .map(str::trim)
            .skip_while(|line| !(line.starts_with("* Hist") && line.ends_with(resumed)))
            .skip(1)
            .take_while(|line| !line.starts_with('*'))
            .flat_map(str::split_whitespace)
            .find_map(|word| word.strip_prefix("launchedFromPackage="));
        if caller != Some(package) {
            return Err(invalid());
        }
        Ok(Some((resumed, owner)))
    }

    async fn read_window(&self) -> Result<(String, Snapshot)> {
        // While a window changes, UIAutomator can print "null root node" and
        // no tree, and an ADB command can stall on a healthy emulator.
        // Reading changes nothing, so read up to three times before giving up.
        let mut tries = 1;
        loop {
            match self.android.ui(&self.serial).await {
                Err(e @ (AndroidError::Invalid("XML") | AndroidError::Timeout(_)))
                    if tries < 3 && !self.android.cancelled() =>
                {
                    tries += 1;
                    self.retries.borrow_mut().push(e.to_string());
                    sleep(Duration::from_millis(250)).await;
                }
                xml => return parse_window(&xml.map_err(adb_err("read screen"))?),
            }
        }
    }

    pub async fn tap(&self, x: i64, y: i64) -> Result<()> {
        self.shell(&["input", "tap", &x.to_string(), &y.to_string()])
            .await
            .map(drop)
    }

    pub async fn swipe(&self, (x1, y1): (i64, i64), (x2, y2): (i64, i64)) -> Result<()> {
        self.shell(&[
            "input",
            "swipe",
            &x1.to_string(),
            &y1.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            "500",
        ])
        .await
        .map(drop)
    }

    pub async fn logs(&self) -> Result<Vec<u8>> {
        let args = [
            "-s",
            &self.serial,
            "logcat",
            "-d",
            "-v",
            "threadtime",
            "-t",
            // Per buffer (main, system, crash): 20,000 gave 31,000 lines and
            // 4.7 MB in one live run, too close to the 8 MiB limit.
            "6000",
        ];
        (self.android)
            .adb_run(&args, 8 * 1024 * 1024, Duration::from_secs(30), true)
            .await
            .map_err(adb_err("adb logcat"))
    }

    pub async fn press_back(&self) -> Result<()> {
        // KEYCODE_BACK.
        self.shell(&["input", "keyevent", "4"]).await.map(drop)
    }

    pub async fn clear_text(&self, n: usize) -> Result<()> {
        // KEYCODE_DEL deletes before the cursor, KEYCODE_FORWARD_DEL after it.
        self.press("67", n).await?;
        self.press("112", n).await
    }

    async fn press(&self, code: &str, n: usize) -> Result<()> {
        let mut left = n;
        while left > 0 {
            let k = left.min(100);
            let mut args = vec!["input", "keyevent"];
            args.extend(std::iter::repeat_n(code, k));
            self.shell(&args).await?;
            left -= k;
        }
        Ok(())
    }

    /// Types `text`. True when the keyboard stalled, so the caller must check
    /// the field: an app that waits 2.5 s for the keyboard handles the key
    /// itself, and the keyboard then types the same letter again.
    pub async fn type_text(&self, text: &str) -> Result<bool> {
        // A Flutter field drops keys sent before its first focus has reached
        // the keyboard. Wait up to 5 s for the keyboard, then type anyway.
        // `|| true`: grep exits 1 when the dump has no such line, and that
        // must not fail the step.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            // The full dump is about 800 KB, so filter it on the device.
            let state = self
                .shell(&[
                    "dumpsys",
                    "input_method",
                    "|",
                    "grep",
                    "-m",
                    "1",
                    "mInputShown=",
                    "||",
                    "true",
                ])
                .await?;
            if input_shown(&state) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let stalls = self.send_text(text).await?;
        // An Enter may have submitted the field, so only a single line is
        // typed again.
        if stalls > 0 && !text.contains('\n') {
            // ponytail: a stalled Shift or key release doubles nothing but
            // counts too, so this can also delete text from before. The
            // caller's check then fails the step.
            let again = async {
                self.press("67", text.chars().count() + stalls).await?;
                self.send_text(text).await
            };
            match again.await {
                Ok(0) => {}
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                // A keyboard that is still stalled can type a letter later.
                Ok(_) | Err(_) => return Err(Error::KeyboardStalled),
            }
        }
        Ok(stalls > 0)
    }

    /// Sends the keys and returns how many of them the keyboard left waiting.
    async fn send_text(&self, text: &str) -> Result<usize> {
        let start = Instant::now();
        // A newline never reaches the shell: it is sent as KEYCODE_ENTER (66)
        // between lines. Each line is quoted for the device shell, which
        // `adb shell` hands its arguments to, and `input text` reads %s as a
        // space.
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                self.shell(&["input", "keyevent", "66"]).await?;
            }
            if !line.is_empty() {
                self.shell(&["input", "text", &sh_quote(&line.replace(' ', "%s"))])
                    .await?;
            }
        }
        // `input` waits for the app to finish each key, so faster typing than
        // one wait had no stall.
        if start.elapsed() < IME_WAIT {
            return Ok(0);
        }
        let log = self
            .shell(&[
                "date",
                "+%s",
                ";",
                "logcat",
                "-d",
                "-v",
                "epoch",
                "-s",
                "InputMethodManager:W",
            ])
            .await?;
        // Measured after the read, so a slow read cannot hide a stall.
        ime_stalls(&log, start.elapsed())
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        (self.android)
            .screenshot(&self.serial)
            .await
            .map_err(adb_err("screencap"))
    }

    pub async fn shutdown(&self) -> Result<Value> {
        let instance = self.instance.borrow_mut().take();
        match instance {
            None => Ok(json!({"emulator":"not running"})),
            Some(Instance::Simee(clone)) => clone.shutdown(&self.android, Some(&self.serial)).await,
            Some(Instance::Sdk { child, port }) => {
                let result = self.stop_sdk(child).await;
                if result.is_err() {
                    port.quarantine();
                }
                result
            }
        }
    }

    pub fn read_retries(&self) -> Vec<String> {
        self.retries.borrow().clone()
    }

    async fn stop_sdk(&self, mut child: Child) -> Result<Value> {
        // An emulator that already exited may have lost its port to another
        // instance, which now owns the serial. Never send that one `emu kill`.
        if let Some(status) = child
            .try_wait()
            .map_err(|e| Error::Tool("check emulator", e.to_string()))?
        {
            confirm_disconnected(&self.android, &self.serial).await?;
            return Ok(json!({"serial": self.serial, "exited_early": status.code()}));
        }
        let args = ["-s", &self.serial, "emu", "kill"];
        let asked = (self.android)
            .adb_run(&args, SMALL, Duration::from_secs(15), false)
            .await
            .is_ok();
        let exited = tokio::time::timeout(Duration::from_secs(30), child.wait()).await;
        let forced = !matches!(exited, Ok(Ok(_)));
        if forced {
            child
                .kill()
                .await
                .map_err(|e| Error::Tool("kill emulator", e.to_string()))?;
        }
        // The launcher may not own the QEMU process, so check ADB lets go of it.
        wait_for_disconnect(&self.android, &self.serial).await?;
        Ok(json!({"serial": self.serial, "graceful": asked && !forced}))
    }
}

/// Teardown only, so never cancelled: a cancelled run must still confirm that
/// ADB let go of the emulator rather than report it as leaked.
async fn wait_for_disconnect(android: &Android, serial: &str) -> Result<()> {
    for _ in 1..20 {
        if confirm_disconnected(android, serial).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(500)).await;
    }
    confirm_disconnected(android, serial).await
}

// A serial without a known owner may be checked but never signalled.
async fn confirm_disconnected(android: &Android, serial: &str) -> Result<()> {
    let list = android
        .serials(false)
        .await
        .map_err(adb_err("adb devices"))?;
    if !list.iter().any(|s| s == serial) {
        return Ok(());
    }
    Err(Error::Tool(
        "stop emulator",
        format!("{serial} is still listed by adb"),
    ))
}

fn simee_ports(user: Option<OsString>) -> OsString {
    // ponytail: A user range overlapping 5554-5616 can still race an SDK boot.
    user.unwrap_or_else(|| SIMEE_PORTS.into())
}

impl Simee {
    fn command(&self, android: &Android) -> Command {
        let mut cmd = android.command(&self.exe);
        let ports = simee_ports(env::var_os("SIMEE_EMU_PORTS"));
        cmd.env("SIMEE_EMU_PORTS", ports);
        cmd
    }

    // Clone and cleanup must finish even when the run is cancelled.
    async fn run_uncancelled(
        &self,
        android: &Android,
        step: &'static str,
        args: &[&str],
    ) -> Result<Vec<u8>> {
        let mut cmd = self.command(android);
        cmd.args(args);
        output(cmd, 4 * 1024 * 1024, Duration::from_secs(60), None)
            .await
            .map_err(Error::tool(step))
    }

    async fn start(
        &self,
        android: &Android,
        spec: &AndroidApp,
        cancel: watch::Receiver<bool>,
    ) -> Result<String> {
        if *cancel.borrow() {
            return Err(Error::Cancelled);
        }
        let args = [
            "clone",
            &spec.avd,
            &self.name,
            "--created-by",
            "worldspindle",
        ];
        if let Err(e) = self.run_uncancelled(android, "simee clone", &args).await {
            // A timed-out clone may already have created this run's AVD.
            return Err(match self.state(android).await {
                Ok(None) => e,
                Ok(Some(_)) => e.after_cleanup(self.delete(android).await),
                Err(check) => e.after_cleanup(Err(check)),
            });
        }
        if *cancel.borrow() {
            return Err(Error::Cancelled.after_cleanup(self.delete(android).await));
        }
        // Even a cancelled boot may already have started the emulator.
        match self.boot(android, spec.boot_timeout_ms, cancel).await {
            Ok(serial) => Ok(serial),
            Err(e) => Err(e.after_cleanup(self.shutdown(android, None).await)),
        }
    }

    async fn boot(
        &self,
        android: &Android,
        timeout_ms: u64,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<String> {
        let timeout = Duration::from_millis(timeout_ms);
        let deadline = Instant::now() + timeout;
        let seconds = timeout_ms.div_ceil(1000).to_string();
        let mut cmd = self.command(android);
        cmd.args(["boot", &self.name, "--timeout", &seconds]);
        output(cmd, SMALL, timeout, Some(cancel.clone()))
            .await
            .map_err(Error::tool("simee boot"))?;

        // ADB can lag behind Simee. Bound even an in-flight lookup by the
        // time left from boot, and never retry an ambiguous result.
        let poll = async {
            loop {
                if let Some(serial) = self.find_serial(android).await? {
                    return Ok(serial);
                }
                sleep(Duration::from_millis(500)).await;
            }
        };
        tokio::select! {
            biased;
            Ok(_) = cancel.wait_for(|c| *c) => Err(Error::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(self.serial_error()),
            result = poll => result,
        }
    }

    fn serial_error(&self) -> Error {
        Error::Tool(
            "adb emu avd name",
            format!("expected exactly one emulator named {}", self.name),
        )
    }

    async fn find_serial(&self, android: &Android) -> Result<Option<String>> {
        let mut found = None;
        for serial in android
            .serials(true)
            .await
            .map_err(adb_err("adb devices"))?
        {
            let args = ["-s", &serial, "emu", "avd", "name"];
            // Another emulator, offline or not ours, must not fail this boot.
            let out = match android
                .adb_run(&args, SMALL, Duration::from_secs(15), true)
                .await
            {
                Ok(out) => out,
                Err(AndroidError::Cancelled) => return Err(Error::Cancelled),
                Err(_) => continue,
            };
            if avd_name(&out) == Some(&self.name) && found.replace(serial).is_some() {
                return Err(self.serial_error());
            }
        }
        Ok(found)
    }

    async fn list(&self, android: &Android) -> Result<Vec<u8>> {
        let args = ["list", "--platform", "android", "--json"];
        self.run_uncancelled(android, "simee list", &args).await
    }

    async fn state(&self, android: &Android) -> Result<Option<String>> {
        clone_state(&self.list(android).await?, &self.name)
    }

    async fn shutdown(&self, android: &Android, serial: Option<&str>) -> Result<Value> {
        let Some(state) = self.state(android).await? else {
            if let Some(serial) = serial {
                confirm_disconnected(android, serial).await?;
            }
            return Ok(json!({"clone": self.name, "serial": serial, "deleted": true}));
        };
        let stopped = if state == "Shutdown" {
            Ok(())
        } else {
            self.run_uncancelled(android, "simee shutdown", &["shutdown", &self.name])
                .await
                .map(drop)
        };

        // Even a failed shutdown may have stopped the emulator. Verify that
        // independently before deleting, and report both failures if needed.
        let cleanup = self.verify_stopped_and_delete(android, serial).await;
        match (stopped, cleanup) {
            (Err(stop), Err(later)) => {
                Err(Error::Tool("simee cleanup", format!("{stop}; {later}")))
            }
            (Err(stop), _) => Err(stop),
            (Ok(()), result) => result,
        }
    }

    async fn verify_stopped_and_delete(
        &self,
        android: &Android,
        serial: Option<&str>,
    ) -> Result<Value> {
        if let Some(serial) = serial {
            wait_for_disconnect(android, serial).await?;
        } else if self.state(android).await?.as_deref() != Some("Shutdown") {
            return Err(Error::Tool(
                "simee list",
                format!("could not confirm Shutdown state for clone {}", self.name),
            ));
        }
        let mut info = self.delete(android).await?;
        info["serial"] = json!(serial);
        Ok(info)
    }

    async fn delete(&self, android: &Android) -> Result<Value> {
        self.run_uncancelled(android, "simee delete", &["delete", &self.name])
            .await?;
        let list = self.list(android).await?;
        verify_deleted(&list, &self.name)?;
        Ok(json!({"clone": self.name, "deleted": true}))
    }
}

/// The console replies with the AVD name on the first line and OK on the second.
pub(super) fn avd_name(out: &[u8]) -> Option<&str> {
    let name = std::str::from_utf8(out).ok()?.lines().next()?.trim();
    (!name.is_empty() && name != "OK").then_some(name)
}

fn clone_state(list: &[u8], name: &str) -> Result<Option<String>> {
    let rows: Vec<Value> =
        serde_json::from_slice(list).map_err(|_| Error::Invalid("simee list"))?;
    let mut state = None;
    for row in rows {
        if row["name"].as_str().ok_or(Error::Invalid("simee list"))? == name {
            let value = row["state"].as_str().ok_or(Error::Invalid("simee list"))?;
            if state.replace(value.to_owned()).is_some() {
                return Err(Error::Invalid("simee list"));
            }
        }
    }
    Ok(state)
}

pub(super) fn verify_deleted(list: &[u8], name: &str) -> Result<()> {
    if clone_state(list, name)?.is_some() {
        return Err(Error::Tool(
            "simee delete",
            format!("clone {name} is still listed"),
        ));
    }
    Ok(())
}

/// The emulator's own output, kept in the run directory for diagnosis.
fn open_log(path: &Path) -> Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| Error::Tool("emulator log", e.to_string()))
}
fn last_line(path: &Path) -> String {
    let text = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty());
    line.unwrap_or("no output").chars().take(300).collect()
}

struct ReservedPort(u16);

fn reserved_ports() -> MutexGuard<'static, BTreeSet<u16>> {
    static PORTS: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    PORTS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for ReservedPort {
    fn drop(&mut self) {
        reserved_ports().remove(&self.0);
    }
}

impl ReservedPort {
    fn quarantine(self) {
        // An unconfirmed emulator could still bind later. Keep its number
        // unavailable for this process's lifetime, even if ADB loses sight of it.
        std::mem::forget(self);
    }
}

/// Reserve before spawning: another SDK boot can see the same ADB list and
/// probe both sockets before the first emulator binds. Other processes can
/// still race us, so keep checking ADB and both ports.
fn free_port(taken: &[String]) -> Result<ReservedPort> {
    reserve_port(taken, |p| TcpListener::bind(("127.0.0.1", p)).is_ok())
}

fn reserve_port(taken: &[String], can_bind: impl Fn(u16) -> bool) -> Result<ReservedPort> {
    let mut reserved = reserved_ports();
    let port = SDK_PORTS
        .step_by(2)
        .find(|&p| {
            !reserved.contains(&p)
                && !taken.contains(&format!("emulator-{p}"))
                && can_bind(p)
                && can_bind(p + 1)
        })
        .ok_or(Error::NoPort)?;
    reserved.insert(port);
    Ok(ReservedPort(port))
}

pub(super) fn permission_names(p: Permission) -> &'static [&'static str] {
    match p {
        Permission::Location => &[
            "android.permission.ACCESS_FINE_LOCATION",
            "android.permission.ACCESS_COARSE_LOCATION",
        ],
        Permission::Microphone => &["android.permission.RECORD_AUDIO"],
        Permission::Contacts => &[
            "android.permission.READ_CONTACTS",
            "android.permission.WRITE_CONTACTS",
        ],
        Permission::Calendar => &[
            "android.permission.READ_CALENDAR",
            "android.permission.WRITE_CALENDAR",
        ],
        Permission::Camera => &["android.permission.CAMERA"],
        Permission::Notifications => &["android.permission.POST_NOTIFICATIONS"],
    }
}

/// The platform names for `p` that the app requests.
pub(super) fn requested(dump: &str, p: Permission) -> Vec<&'static str> {
    (permission_names(p).iter().copied())
        .filter(|name| granted(dump, name).is_some())
        .collect()
}

/// Whether `dumpsys package` shows `name` as granted, or `None` when the app
/// does not request it. A requested permission in its default state is left
/// out of the runtime list, so missing there means not granted.
pub(super) fn granted(dump: &str, name: &str) -> Option<bool> {
    let is_name = |l: &&str| l.split([':', ',']).next() == Some(name);
    section(dump, "requested permissions:")
        .any(|l| is_name(&l))
        .then(|| {
            section(dump, "runtime permissions:")
                .find(is_name)
                .is_some_and(|l| l.contains(": granted=true"))
        })
}

/// The entries indented under a `dumpsys` heading. A line indented no deeper
/// than the heading, or a blank one, ends the section.
fn section<'a>(dump: &'a str, heading: &'static str) -> impl Iterator<Item = &'a str> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut lines = dump.lines().skip_while(move |l| l.trim() != heading);
    let depth = lines.next().map(indent);
    lines
        .take_while(move |l| depth.is_some_and(|d| !l.trim().is_empty() && indent(l) > d))
        .map(str::trim)
}

/// The `package/activity` line of `cmd package resolve-activity --brief`.
/// It returns to the device shell later, so only plain name characters pass.
pub(super) fn launcher(out: &str, package: &str) -> Result<String> {
    let line = out
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default();
    let ok = line
        .strip_prefix(package)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|activity| {
            !activity.is_empty()
                && activity
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._".contains(&c))
        });
    if !ok {
        return Err(Error::Invalid(
            "launcher activity (is the package installed?)",
        ));
    }
    Ok(line.into())
}

/// Android's INPUT_METHOD_NOT_RESPONDING_TIMEOUT.
const IME_WAIT: Duration = Duration::from_millis(2500);

/// Counts the keys an app stopped waiting for within `took` of the first line,
/// which is the device's own time. The rest is `logcat -v epoch` output.
pub(super) fn ime_stalls(log: &str, took: Duration) -> Result<usize> {
    let mut lines = log.lines();
    let now: f64 = (lines.next())
        .and_then(|l| l.trim().parse().ok())
        .ok_or(Error::Invalid("device time"))?;
    let since = now - took.as_secs_f64();
    let stalled = |l: &&str| {
        l.contains("Timeout waiting for IME")
            && (l.split_whitespace().next())
                .and_then(|t| t.parse::<f64>().ok())
                .is_some_and(|t| t >= since)
    };
    Ok(lines.filter(stalled).count())
}

/// Whether `dumpsys input_method` says the soft keyboard is shown.
pub(super) fn input_shown(dump: &str) -> bool {
    dump.split_whitespace().any(|w| w == "mInputShown=true")
}

/// UIAutomator nodes that carry a resource ID name or visible text. Flutter
/// leaves a text field's label only in `hint`.
#[cfg(test)]
pub(super) fn parse(xml: &[u8]) -> Result<Snapshot> {
    Ok(parse_window(xml)?.1)
}

fn parse_window(xml: &[u8]) -> Result<(String, Snapshot)> {
    let text = std::str::from_utf8(xml).map_err(|_| Error::Invalid("UI hierarchy"))?;
    let opts = roxmltree::ParsingOptions {
        nodes_limit: 50000,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(text, opts)
        .map_err(|_| Error::Invalid("UI hierarchy"))?;
    let mut nodes = doc
        .descendants()
        .filter(|n| n.has_tag_name("node"))
        .peekable();
    let owner = nodes
        .peek()
        .and_then(|n| n.attribute("package"))
        .unwrap_or_default()
        .to_owned();
    let screen = nodes
        .peek()
        .and_then(|n| bounds(n.attribute("bounds")?))
        .filter(|f| f.width > 0.0 && f.height > 0.0);
    let mut out = Vec::new();
    for node in nodes {
        let attr = |k| node.attribute(k).filter(|v: &&str| !v.is_empty());
        let id = attr("resource-id").and_then(|r| Some(r.split_once(":id/")?.1.to_owned()));
        let text = attr("text").or(attr("content-desc")).or(attr("hint"));
        let label = [attr("content-desc"), attr("hint")]
            .into_iter()
            .flatten()
            .find(|l| Some(*l) != text);
        if id.is_none() && text.is_none() {
            continue;
        }
        let frame = bounds(node.attribute("bounds").unwrap_or_default())
            .ok_or(Error::Invalid("UI bounds"))?;
        let class = node.attribute("class").unwrap_or_default();
        out.push(Element {
            id,
            text: text.map(str::to_owned),
            label: label.map(str::to_owned),
            editable: class.ends_with("EditText") || class.ends_with("AutoCompleteTextView"),
            enabled: node.attribute("enabled") == Some("true"),
            frame,
        });
    }
    Ok((
        owner,
        Snapshot {
            screen,
            elements: out,
            ..Snapshot::default()
        },
    ))
}

/// `[x1,y1][x2,y2]` in screen pixels.
fn bounds(s: &str) -> Option<Frame> {
    let n: Vec<f64> = s
        .split(['[', ']', ','])
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [x1, y1, x2, y2] = n[..] else { return None };
    (x2 >= x1 && y2 >= y1).then_some(Frame {
        x: x1,
        y: y1,
        width: x2 - x1,
        height: y2 - y1,
    })
}
