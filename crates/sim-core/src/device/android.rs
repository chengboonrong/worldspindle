//! An existing AVD booted read-only on a free console port, so the AVD on disk
//! never changes and parallel runs never share an instance.
use super::{DeviceError as Error, Element, Frame, Result, Snapshot};
use crate::android::{Android, AndroidError};
use serde_json::{Value, json};
use std::{cell::RefCell, net::TcpListener, path::Path, process::Stdio, time::Duration};
use tokio::{
    process::Child,
    sync::watch,
    time::{Instant, sleep},
};

const SMALL: u64 = 64 * 1024;
fn adb_err(step: &'static str) -> impl FnOnce(AndroidError) -> Error {
    move |e| match e {
        AndroidError::Cancelled => Error::Cancelled,
        e => Error::Tool(step, e.to_string()),
    }
}

pub(crate) struct App {
    android: Android,
    serial: String,
    component: String,
    /// The emulator process. Dropping it kills the emulator.
    child: RefCell<Option<Child>>,
}

impl App {
    pub async fn boot(
        spec: &sim_spec::AndroidApp,
        apk: &Path,
        log: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        let android = Android::discover(cancel.clone()).map_err(|_| Error::Missing("adb"))?;
        let emulator = android.emulator().map_err(|_| Error::Missing("emulator"))?;
        let taken = android.serials().await.map_err(adb_err("adb devices"))?;
        let port = free_port(&taken)?;
        let serial = format!("emulator-{port}");
        let mut command = android.command(&emulator);
        command
            .args(["-avd", &spec.avd, "-port", &port.to_string()])
            .args(["-read-only", "-no-snapshot", "-no-boot-anim", "-no-audio"])
            .arg("-no-window")
            .stdin(Stdio::null())
            .stdout(Stdio::from(open_log(log)?))
            .stderr(Stdio::from(open_log(log)?))
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|e| Error::Tool("start emulator", e.to_string()))?;
        let app = Self {
            android,
            serial,
            component: String::new(),
            child: RefCell::new(Some(child)),
        };
        match app.prepare(spec, apk, log, cancel).await {
            Ok((component, info)) => Ok((Self { component, ..app }, info)),
            Err(e) => Err(e.after_cleanup(app.shutdown().await)),
        }
    }

    async fn prepare(
        &self,
        spec: &sim_spec::AndroidApp,
        apk: &Path,
        log: &Path,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<(String, Value)> {
        let deadline = Instant::now() + Duration::from_millis(spec.boot_timeout_ms);
        loop {
            if let Some(status) =
                (self.child.borrow_mut().as_mut()).and_then(|c| c.try_wait().ok().flatten())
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
        for key in [
            "window_animation_scale",
            "transition_animation_scale",
            "animator_duration_scale",
        ] {
            self.shell(&["settings", "put", "global", key, "0"]).await?;
        }
        let apk = apk.to_str().ok_or(Error::Invalid("APK path"))?;
        let args = ["-s", &self.serial, "install", "-r", "-t", apk];
        (self.android)
            .adb_run(&args, SMALL, Duration::from_secs(120), true)
            .await
            .map_err(adb_err("adb install"))?;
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

    pub async fn launch(&self) -> Result<()> {
        let out = self
            .shell(&["am", "start", "-S", "-W", "-n", &self.component])
            .await?;
        if !out.lines().any(|l| l.trim() == "Status: ok") {
            return Err(Error::Tool("am start", "launch not confirmed".into()));
        }
        Ok(())
    }

    pub async fn snapshot(&self) -> Result<Snapshot> {
        let xml = (self.android)
            .ui(&self.serial)
            .await
            .map_err(adb_err("UIAutomator"))?;
        parse(&xml)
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

    pub async fn type_text(&self, text: &str) -> Result<()> {
        // `input text` reads %s as a space.
        self.shell(&["input", "text", &text.replace(' ', "%s")])
            .await
            .map(drop)
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        (self.android)
            .screenshot(&self.serial)
            .await
            .map_err(adb_err("screencap"))
    }

    /// Asks the emulator to exit, then kills it if it has not exited in time.
    /// The AVD is read-only, so nothing persists either way.
    pub async fn shutdown(&self) -> Result<Value> {
        let Some(mut child) = self.child.borrow_mut().take() else {
            return Ok(json!({"emulator":"not running"}));
        };
        // An emulator that already exited may have lost its port to another
        // instance, which now owns the serial. Never send that one `emu kill`.
        if let Ok(Some(status)) = child.try_wait() {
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
        for _ in 0..20 {
            match self.android.serials().await {
                Ok(list) if !list.contains(&self.serial) => {
                    return Ok(json!({"serial": self.serial, "graceful": asked && !forced}));
                }
                _ => sleep(Duration::from_millis(500)).await,
            }
        }
        Err(Error::Tool(
            "stop emulator",
            format!("{} is still listed by adb", self.serial),
        ))
    }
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

/// The first even console port whose console and ADB ports are both free and
/// unknown to the ADB server.
// ponytail: probe-then-release races another process binding the port before
// the emulator does; the boot then fails rather than attaching to a stranger.
fn free_port(taken: &[String]) -> Result<u16> {
    (5554..=5680)
        .step_by(2)
        .find(|p: &u16| {
            !taken.contains(&format!("emulator-{p}"))
                && TcpListener::bind(("127.0.0.1", *p)).is_ok()
                && TcpListener::bind(("127.0.0.1", *p + 1)).is_ok()
        })
        .ok_or(Error::NoPort)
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

/// UIAutomator nodes that carry a resource ID name or visible text.
pub(super) fn parse(xml: &[u8]) -> Result<Snapshot> {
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
    let screen = nodes
        .peek()
        .and_then(|n| bounds(n.attribute("bounds")?))
        .filter(|f| f.width > 0.0 && f.height > 0.0);
    let mut out = Vec::new();
    for node in nodes {
        let attr = |k| node.attribute(k).filter(|v: &&str| !v.is_empty());
        let id = attr("resource-id").and_then(|r| Some(r.split_once(":id/")?.1.to_owned()));
        let text = attr("text").or(attr("content-desc")).map(str::to_owned);
        if id.is_none() && text.is_none() {
            continue;
        }
        let frame = bounds(node.attribute("bounds").unwrap_or_default())
            .ok_or(Error::Invalid("UI bounds"))?;
        out.push(Element {
            id,
            text,
            enabled: node.attribute("enabled") == Some("true"),
            frame,
        });
    }
    Ok(Snapshot {
        screen,
        elements: out,
    })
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
