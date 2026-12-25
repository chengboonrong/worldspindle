//! A simulator created for one run with `xcrun simctl`, driven through idb's
//! accessibility API, then deleted. idb starts one companion per simulator and
//! leaves it running, so shutdown stops the companion for this UDID.
mod slim;
#[cfg(test)]
mod slim_tests;

use super::{DeviceError as Error, Element, Frame, Result, Snapshot, on_path};
use crate::process::{ProcError, output};
use serde_json::{Value, json};
use sim_spec::{Grant, IosServices, Permission};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::watch};

const SMALL: u64 = 64 * 1024;
const MIB: u64 = 1024 * 1024;
/// A US keyboard and English locale, so typed text does not depend on the
/// host's input sources.
const PREFS: &[&[&str]] = &[
    &["NSGlobalDomain", "AppleLanguages", "-array", "en"],
    &["NSGlobalDomain", "AppleLocale", "-string", "en_US"],
    &[
        "NSGlobalDomain",
        "AppleKeyboards",
        "-array",
        "en_US@sw=QWERTY;hw=Automatic",
    ],
    &["NSGlobalDomain", "AppleKeyboardsExpanded", "-int", "1"],
    // Typed text is typed as written: no curly quotes or long dashes.
    &[
        "com.apple.keyboard.preferences",
        "SmartQuotesEnabled",
        "-bool",
        "NO",
    ],
    &[
        "com.apple.keyboard.preferences",
        "SmartDashesEnabled",
        "-bool",
        "NO",
    ],
];

/// The host tools, and the folder `launchd_sim` reads its overrides from.
/// Tests substitute their own.
struct Host {
    bin: PathBuf,
    idb: PathBuf,
    launchd: PathBuf,
}

pub(crate) struct App {
    host: Host,
    udid: String,
    bundle_id: String,
    executable: String,
    display_name: String,
    boot_started: Instant,
    cancel: watch::Receiver<bool>,
}

impl App {
    pub async fn boot(
        spec: &sim_spec::IosApp,
        app: &Path,
        name: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        if !cfg!(target_os = "macos") {
            return Err(Error::Missing("Xcode (iOS simulators need a macOS host)"));
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let idb = on_path("idb", &path)?;
        on_path("idb_companion", &path)?;
        let host = Host {
            bin: "/usr/bin".into(),
            idb,
            launchd: "/private/var/tmp".into(),
        };
        Self::boot_on(host, spec, app, name, cancel).await
    }

    async fn boot_on(
        host: Host,
        spec: &sim_spec::IosApp,
        app: &Path,
        name: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        let read = |key| host.plist(app, key, cancel.clone());
        let bundle = read("CFBundleIdentifier")
            .await
            .map_err(Error::tool("plutil CFBundleIdentifier"))?;
        if bundle.strip_suffix(b"\n").unwrap_or(&bundle) != spec.bundle_id.as_bytes() {
            return Err(Error::Invalid("CFBundleIdentifier"));
        }
        let out = read("CFBundleExecutable")
            .await
            .map_err(Error::tool("plutil CFBundleExecutable"))?;
        let executable = parse_executable(&out)?.to_owned();
        let mut display_name = executable.clone();
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            match read(key).await {
                Ok(out) => {
                    let name = std::str::from_utf8(&out)
                        .map_err(|_| Error::Invalid(key))?
                        .trim_end_matches('\n');
                    if !name.is_empty() {
                        display_name = name.to_owned();
                        break;
                    }
                }
                // Both name fields are optional.
                Err(ProcError::Exit(Some(1), _)) => continue,
                Err(e) => return Err(Error::tool("plutil")(e)),
            }
        }
        let mut args = vec!["create", name, &spec.device_type];
        args.extend(spec.runtime.as_deref());
        // Not cancellable: a create killed midway may still finish in
        // CoreSimulatorService, leaving a device with no recorded UDID.
        let out = host
            .simctl(&args, Duration::from_secs(60), None)
            .await
            .map_err(Error::tool("simctl create"))?;
        let udid = String::from_utf8_lossy(&out).trim().to_owned();
        if !udid_ok(&udid) {
            return Err(Error::Invalid("simctl create"));
        }
        let app_handle = Self {
            host,
            udid,
            bundle_id: spec.bundle_id.clone(),
            executable,
            display_name,
            boot_started: Instant::now(),
            cancel,
        };
        match app_handle.prepare(spec, app).await {
            Ok(info) => Ok((app_handle, info)),
            Err(e) => {
                // A hang may come from a service that is off, so say so.
                let e = match e {
                    Error::Tool(step, why) if spec.services == IosServices::Slim => {
                        Error::Tool(step, format!("{why} (services: slim)"))
                    }
                    e => e,
                };
                Err(e.after_cleanup(app_handle.shutdown().await))
            }
        }
    }

    async fn prepare(&self, spec: &sim_spec::IosApp, app: &Path) -> Result<Value> {
        let boot = Duration::from_millis(spec.boot_timeout_ms);
        let cancel = Some(self.cancel.clone());
        let trim = spec.services == IosServices::Slim;
        if trim {
            slim::turn_off(&self.host.launchd, &self.udid)
                .map_err(|e| Error::Tool("write disabled.plist", e.to_string()))?;
        }
        // `-b` boots the device and waits, so one deadline covers both.
        self.host
            .simctl(&["bootstatus", &self.udid, "-b"], boot, cancel.clone())
            .await
            .map_err(Error::tool("simctl bootstatus"))?;
        let services_off = if trim {
            // A runtime that ignores the file must not pass for a slim one. This is
            // the first process spawned, so it gets the boot deadline (see below).
            let args = [
                "spawn",
                &self.udid,
                "launchctl",
                "print-disabled",
                slim::DOMAIN,
            ];
            let out = self
                .host
                .simctl(&args, boot, cancel.clone())
                .await
                .map_err(Error::tool("simctl spawn launchctl"))?;
            Some(slim::confirm(&out)?)
        } else {
            None
        };
        // Preferences written before the first boot are overwritten by it, and
        // the first process spawned in a fresh device can be slow on CI hosts.
        for pref in PREFS {
            let mut args = vec!["spawn", &self.udid, "defaults", "write"];
            args.extend_from_slice(pref);
            self.host
                .simctl(&args, boot, cancel.clone())
                .await
                .map_err(Error::tool("simctl spawn defaults"))?;
        }
        let path = app.to_str().ok_or(Error::Invalid("app path"))?;
        self.host
            .simctl(
                &["install", &self.udid, path],
                Duration::from_secs(120),
                cancel.clone(),
            )
            .await
            .map_err(Error::tool("simctl install"))?;
        let list = self
            .host
            .simctl(&["list", "-j", "devices"], Duration::from_secs(30), cancel)
            .await
            .map_err(Error::tool("simctl list"))?;
        let runtime = runtime_of(&list, &self.udid)?.ok_or(Error::Invalid("simctl list"))?;
        let mut info = json!({
            "platform": "ios", "udid": self.udid, "device_type": spec.device_type,
            "runtime": runtime, "bundle_id": self.bundle_id,
        });
        if let Some(n) = services_off {
            info["services"] = json!(spec.services);
            info["services_off"] = json!(n);
        }
        Ok(info)
    }

    async fn idb(&self, args: &[&str], limit: u64) -> Result<Vec<u8>> {
        let mut cmd = Command::new(&self.host.idb);
        cmd.args(["ui"]).args(args).args(["--udid", &self.udid]);
        output(
            cmd,
            limit,
            Duration::from_secs(30),
            Some(self.cancel.clone()),
        )
        .await
        .map_err(Error::tool("idb"))
    }

    /// `simctl privacy` has no read-back, so its exit status is the check.
    pub async fn permit(&self, permissions: &BTreeMap<Permission, Grant>) -> Result<()> {
        for (&permission, &grant) in permissions {
            let action = match grant {
                Grant::Allow => "grant",
                Grant::Deny => "revoke",
                Grant::Ask => "reset",
            };
            let service = privacy_service(permission).ok_or(Error::Tool(
                "simctl privacy",
                format!("cannot set {permission:?}"),
            ))?;
            let args = ["privacy", &self.udid, action, service, &self.bundle_id];
            self.host
                .simctl(&args, Duration::from_secs(30), Some(self.cancel.clone()))
                .await
                .map_err(Error::tool("simctl privacy"))?;
        }
        Ok(())
    }

    pub async fn launch(&self) -> Result<()> {
        let args = [
            "launch",
            "--terminate-running-process",
            &self.udid,
            &self.bundle_id,
        ];
        let reply = self
            .host
            .simctl(&args, Duration::from_secs(30), Some(self.cancel.clone()))
            .await
            .map_err(Error::tool("simctl launch"))?;
        let reply = String::from_utf8_lossy(&reply);
        if !reply.trim().split_once(": ").is_some_and(|(id, pid)| {
            id == self.bundle_id && pid.parse::<u32>().is_ok_and(|n| n > 0)
        }) {
            return Err(Error::Invalid("simctl launch"));
        }
        // simctl returns before the app is frontmost. idb can still show
        // an empty tree or the launcher during the transition.
        let mut tries = 40;
        loop {
            match self.read_snapshot().await {
                Ok(_) => return Ok(()),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(e) if tries == 0 => return Err(e),
                Err(_) => tries -= 1,
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    pub async fn snapshot(&self) -> Result<Snapshot> {
        // Dismissing a system prompt may briefly leave neither tree. Bound
        // the entire retry window, including time spent waiting for idb.
        let mut read = self.read_snapshot().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while matches!(read, Err(Error::Invalid("idb foreground application"))) {
            let retry = async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                self.read_snapshot().await
            };
            match tokio::time::timeout_at(deadline, retry).await {
                Ok(next) => read = next,
                Err(_) => break,
            }
        }
        read
    }

    async fn read_snapshot(&self) -> Result<Snapshot> {
        let json = self.idb(&["describe-all", "--json"], 4 * MIB).await?;
        parse_for(&json, Some(&self.display_name))
    }

    pub async fn tap(&self, x: i64, y: i64) -> Result<()> {
        self.idb(&["tap", &x.to_string(), &y.to_string()], SMALL)
            .await
            .map(drop)
    }

    pub async fn swipe(&self, (x1, y1): (i64, i64), (x2, y2): (i64, i64)) -> Result<()> {
        self.idb(
            &[
                "swipe",
                "--duration",
                "0.5",
                &x1.to_string(),
                &y1.to_string(),
                &x2.to_string(),
                &y2.to_string(),
            ],
            SMALL,
        )
        .await
        .map(drop)
    }

    pub async fn logs(&self) -> Result<Vec<u8>> {
        let mut cmd = self.host.simctl_command();
        cmd.args(log_args(
            &self.udid,
            &self.executable,
            self.boot_started.elapsed(),
        )?);
        output(
            cmd,
            8 * MIB,
            Duration::from_secs(60),
            Some(self.cancel.clone()),
        )
        .await
        .map_err(Error::tool("simctl spawn log show"))
    }

    pub async fn clear_text(&self, n: usize) -> Result<()> {
        // HID usages: 42 is Backspace, 76 is Delete Forward.
        for code in ["42", "76"] {
            let mut left = n;
            while left > 0 {
                let k = left.min(100);
                let mut args = vec!["key-sequence"];
                args.extend(std::iter::repeat_n(code, k));
                self.idb(&args, SMALL).await?;
                left -= k;
            }
        }
        Ok(())
    }

    pub async fn type_text(&self, text: &str) -> Result<()> {
        self.idb(&text_args(text), SMALL).await.map(drop)
    }

    pub async fn screenshot(&self, scratch: &Path) -> Result<Vec<u8>> {
        let file = scratch.join(format!("screen-{}.png", self.udid));
        let path = file.to_str().ok_or(Error::Invalid("scratch path"))?;
        let args = ["io", &self.udid, "screenshot", "--type=png", path];
        // Slow on hosted macOS runners, where rendering is in software.
        self.host
            .simctl(&args, Duration::from_secs(120), Some(self.cancel.clone()))
            .await
            .map_err(Error::tool("simctl screenshot"))?;
        let bytes = std::fs::read(&file).map_err(|e| Error::Tool("read screenshot", e.to_string()));
        let _ = std::fs::remove_file(&file);
        let bytes = bytes?;
        crate::android::validate_png(&bytes).map_err(|_| Error::Invalid("screenshot PNG"))?;
        Ok(bytes)
    }

    /// Shuts down and deletes the simulator, stops its idb companion, and
    /// checks that neither remains.
    pub async fn shutdown(&self) -> Result<Value> {
        let wait = Duration::from_secs(60);
        // Fails harmlessly when the device never booted or already stopped.
        let _ = self
            .host
            .simctl(&["shutdown", &self.udid], wait, None)
            .await;
        let deleted = self.host.simctl(&["delete", &self.udid], wait, None).await;
        let mut pkill = Command::new(self.host.bin.join("pkill"));
        pkill.args([
            "-TERM",
            "-f",
            &format!("idb_companion --udid {}", self.udid),
        ]);
        // pkill exits 1 when nothing matched.
        let _ = output(pkill, SMALL, Duration::from_secs(10), None).await;
        // CoreSimulator deletes the device but leaves its launchd folder.
        let trimmed = slim::remove(&self.host.launchd, &self.udid);
        let list = self
            .host
            .simctl(&["list", "-j", "devices"], wait, None)
            .await
            .map_err(Error::tool("simctl list"))?;
        if runtime_of(&list, &self.udid)?.is_some() {
            let why = deleted.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(Error::Tool(
                "simctl delete",
                format!("simulator remains {why}"),
            ));
        }
        trimmed.map_err(|e| Error::Tool("remove disabled.plist", e.to_string()))?;
        let mut pgrep = Command::new(self.host.bin.join("pgrep"));
        pgrep.args(["-f", &format!("idb_companion --udid {}", self.udid)]);
        match output(pgrep, SMALL, Duration::from_secs(10), None).await {
            Err(ProcError::Exit(Some(1), _)) => {}
            Err(e) => return Err(Error::tool("pgrep")(e)),
            Ok(_) => {
                return Err(Error::Tool(
                    "stop idb companion",
                    "companion still running".into(),
                ));
            }
        }
        Ok(json!({"udid": self.udid, "deleted": true, "companion_stopped": true}))
    }
}

impl Host {
    async fn plist(
        &self,
        app: &Path,
        key: &str,
        cancel: watch::Receiver<bool>,
    ) -> std::result::Result<Vec<u8>, ProcError> {
        let mut cmd = Command::new(self.bin.join("plutil"));
        cmd.args(["-extract", key, "raw", "-expect", "string", "-o", "-", "--"])
            .arg(app.join("Info.plist"));
        output(cmd, SMALL, Duration::from_secs(10), Some(cancel)).await
    }

    fn simctl_command(&self) -> Command {
        let mut cmd = Command::new(self.bin.join("xcrun"));
        cmd.arg("simctl");
        cmd
    }

    async fn simctl(
        &self,
        args: &[&str],
        deadline: Duration,
        cancel: Option<watch::Receiver<bool>>,
    ) -> std::result::Result<Vec<u8>, crate::process::ProcError> {
        let mut cmd = self.simctl_command();
        cmd.args(args);
        output(cmd, 4 * MIB, deadline, cancel).await
    }
}

fn validate_executable(name: &str) -> Result<()> {
    if !(1..=64).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_- .".contains(&b))
    {
        return Err(Error::Invalid("CFBundleExecutable"));
    }
    Ok(())
}

pub(super) fn parse_executable(out: &[u8]) -> Result<&str> {
    // Strip only plutil's newline. Spaces are part of the process name.
    let name = std::str::from_utf8(out.strip_suffix(b"\n").unwrap_or(out))
        .map_err(|_| Error::Invalid("CFBundleExecutable"))?;
    validate_executable(name)?;
    Ok(name)
}

pub(super) fn log_args(udid: &str, executable: &str, elapsed: Duration) -> Result<Vec<String>> {
    validate_executable(executable)?;
    // Allow for rounding down to seconds and starting simctl.
    let seconds = elapsed.as_secs().saturating_add(5);
    Ok(vec![
        "spawn".into(),
        udid.into(),
        "log".into(),
        "show".into(),
        "--style".into(),
        "compact".into(),
        "--info".into(),
        "--debug".into(),
        "--last".into(),
        format!("{seconds}s"),
        "--predicate".into(),
        format!(r#"process == "{executable}""#),
    ])
}

/// The loader already rejects permissions iOS simulators cannot set.
pub(super) fn privacy_service(p: Permission) -> Option<&'static str> {
    match p {
        Permission::Location => Some("location"),
        Permission::Microphone => Some("microphone"),
        Permission::Contacts => Some("contacts"),
        Permission::Calendar => Some("calendar"),
        Permission::Camera | Permission::Notifications => None,
    }
}

pub(super) fn udid_ok(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            matches!(i, 8 | 13 | 18 | 23) == (c == b'-') && (c == b'-' || c.is_ascii_hexdigit())
        })
}

/// The runtime identifier `simctl list -j devices` files the device under.
pub(super) fn runtime_of(list: &[u8], udid: &str) -> Result<Option<String>> {
    #[derive(serde::Deserialize)]
    struct Inventory {
        devices: BTreeMap<String, Vec<Device>>,
    }
    #[derive(serde::Deserialize)]
    struct Device {
        udid: String,
    }
    let inventory: Inventory =
        serde_json::from_slice(list).map_err(|_| Error::Invalid("simctl list"))?;
    Ok(inventory
        .devices
        .into_iter()
        .find_map(|(runtime, devices)| devices.iter().any(|d| d.udid == udid).then_some(runtime)))
}

/// idb's text_to_events maps a literal newline to HID Return (40).
pub(super) fn text_args(text: &str) -> [&str; 2] {
    ["text", text]
}

/// idb's `describe-all --json`: elements with an accessibility identifier or
/// visible text. Frames are in points, as `idb ui tap` expects.
#[cfg(test)]
pub(super) fn parse(json: &[u8]) -> Result<Snapshot> {
    parse_for(json, None)
}

// A permission prompt can replace the app tree (ADR 0008). Require the
// quoted app name in the prompt itself and a permission button, so an icon
// on the launcher or an unrelated alert cannot stand in for the app.
fn permission_prompt(rows: &[Value], name: &str) -> bool {
    let quoted = [format!("“{name}”"), format!("\"{name}\"")];
    // The later usage description comes from the requesting app and can
    // mention another app. Only the system title establishes the name.
    let named = rows
        .iter()
        .filter(|row| matches!(row["type"].as_str(), Some("Alert" | "StaticText")))
        .find_map(|row| row["AXLabel"].as_str().filter(|s| !s.trim().is_empty()))
        .is_some_and(|title| quoted.iter().any(|q| title.contains(q)));
    named
        && rows.iter().any(|row| {
            row["type"] == "Button"
                && matches!(
                    row["AXLabel"].as_str(),
                    Some(
                        "Allow"
                            | "Allow Once"
                            | "Allow While Using App"
                            | "Don’t Allow"
                            | "Don't Allow"
                    )
                )
        })
}

fn parse_for(json: &[u8], expected: Option<&str>) -> Result<Snapshot> {
    let rows: Vec<Value> = serde_json::from_slice(json).map_err(|_| Error::Invalid("idb"))?;
    let app = rows.iter().find(|row| row["type"] == "Application");
    let screen = app
        .and_then(frame)
        .filter(|f| f.width > 0.0 && f.height > 0.0);
    if let Some(name) = expected {
        let label = app.and_then(|row| row["AXLabel"].as_str());
        let ours = screen.is_some() && label == Some(name);
        let system =
            app.is_none() || label.is_some_and(|s| s.trim().is_empty() || s == "SpringBoard");
        if name.trim().is_empty() || !(ours || system && permission_prompt(&rows, name)) {
            return Err(Error::Invalid("idb foreground application"));
        }
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let mut out = Vec::new();
    let mut keyboard_top: Option<f64> = None;
    let mut keyboard_keys = Vec::new();
    for row in &rows {
        let bounds = frame(row);
        let key = row["traits"].as_array().is_some_and(|traits| {
            traits
                .iter()
                .any(|t| t == "KeyboardKey" || t == "AutoCorrectCandidate")
        });
        if key && let Some(f) = bounds {
            keyboard_top = Some(keyboard_top.map_or(f.y, |top| top.min(f.y)));
        }
        let id = text(&row["AXUniqueId"]);
        let label = text(&row["AXLabel"]);
        let shown = text(&row["AXValue"]).or_else(|| label.clone());
        if id.is_none() && shown.is_none() {
            continue;
        }
        if key {
            keyboard_keys.push(out.len());
        }
        out.push(Element {
            id,
            label: label.filter(|l| Some(l) != shown.as_ref()),
            text: shown,
            editable: matches!(
                row["type"].as_str(),
                Some("TextField" | "SecureTextField" | "SearchField" | "TextView" | "TextArea")
            ),
            enabled: row["enabled"].as_bool().unwrap_or(false),
            frame: bounds.ok_or(Error::Invalid("idb frame"))?,
        });
    }
    let keyboard = screen.zip(keyboard_top).map(|(screen, y)| Frame {
        x: 0.0,
        y,
        width: screen.width,
        height: screen.y + screen.height - y,
    });
    Ok(Snapshot {
        screen,
        keyboard,
        keyboard_keys,
        elements: out,
    })
}

fn frame(row: &Value) -> Option<Frame> {
    let f = &row["frame"];
    Some(Frame {
        x: f["x"].as_f64()?,
        y: f["y"].as_f64()?,
        width: f["width"].as_f64()?,
        height: f["height"].as_f64()?,
    })
}
