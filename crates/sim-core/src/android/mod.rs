//! Standalone Android runtime diagnostics. No user-controlled commands enter SWS.
mod process;

use crate::journal::wall_ns;
use process::{Tools, command, discover};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Write},
    num::NonZeroU32,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::watch;

const SMALL: u64 = 64 * 1024;
const MIB: u64 = 1024 * 1024;
/// UIAutomator itself waits up to 10 s for the screen to go idle.
const DUMP_LIMIT: Duration = Duration::from_secs(12);
/// Copying the tree back takes milliseconds, so more than this is a stall.
const COPY_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 5 });

#[derive(Debug, Error)]
pub enum AndroidError {
    #[error("adb missing, set ANDROID_HOME or add platform-tools to PATH")]
    Missing,
    #[error("expected an online local Android emulator serial such as emulator-5554")]
    Target,
    #[error("invalid or incomplete {0} response")]
    Invalid(&'static str),
    #[error("tool exited unsuccessfully (code {0:?})")]
    Exit(Option<i32>),
    #[error("{0} timed out")]
    Timeout(&'static str),
    #[error("output exceeded the size limit")]
    Overflow,
    #[error("cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to remove emulator scratch directory {0}")]
    Cleanup(String),
    #[error("mirror duration must be 1 to 600 seconds")]
    Duration,
    #[error("{step}: {source}")]
    Step {
        step: &'static str,
        #[source]
        source: Box<Self>,
    },
}
type Result<T> = std::result::Result<T, AndroidError>;
use AndroidError as Error;
impl AndroidError {
    fn at(self, step: &'static str) -> Self {
        match self {
            Self::Cancelled => self,
            Self::Timeout(_) => Self::Timeout(step),
            _ => Self::Step {
                step,
                source: Box::new(self),
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct Emulator {
    serial: String,
    state: String,
}
fn serial_ok(id: &str) -> bool {
    id.strip_prefix("emulator-").is_some_and(|port| {
        port.bytes().all(|c| c.is_ascii_digit())
            && port
                .parse::<u16>()
                .is_ok_and(|n| n > 0 && n.to_string() == port)
    })
}
fn devices(data: &[u8]) -> Result<Vec<Emulator>> {
    let mut lines = std::str::from_utf8(data)
        .map_err(|_| Error::Invalid("adb devices"))?
        .lines();
    if !matches!(lines.next(), Some("List of devices attached")) {
        return Err(Error::Invalid("adb devices"));
    }
    let mut emulators = Vec::new();
    for line in lines.filter(|s| !s.trim().is_empty()) {
        let mut fields = line.split_ascii_whitespace();
        let serial = fields.next().ok_or(Error::Invalid("serial"))?;
        let state = fields.next().ok_or(Error::Invalid("state"))?;
        if serial_ok(serial) {
            emulators.push(Emulator {
                serial: serial.into(),
                state: state.into(),
            });
        }
    }
    Ok(emulators)
}

pub struct Android {
    tools: Tools,
}
impl Android {
    #[cfg(all(test, unix))]
    pub(crate) fn with_adb(adb: PathBuf, cancel: watch::Receiver<bool>) -> Self {
        Self {
            tools: Tools {
                adb,
                scrcpy: None,
                cancel,
            },
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        *self.tools.cancel.borrow()
    }

    pub fn discover(cancel: watch::Receiver<bool>) -> Result<Self> {
        Ok(Self {
            tools: Tools {
                adb: discover("adb").ok_or(Error::Missing)?,
                scrcpy: discover("scrcpy"),
                cancel,
            },
        })
    }
    /// For the app driver: emulator path, the adb server's serials, and
    /// commands that share this ADB environment.
    pub(crate) fn emulator(&self) -> Result<PathBuf> {
        discover("emulator").ok_or(Error::Missing)
    }
    pub(crate) async fn serials(&self, cancellable: bool) -> Result<Vec<String>> {
        Ok(self
            .inventory(cancellable)
            .await?
            .into_iter()
            .map(|e| e.serial)
            .collect())
    }
    pub(crate) fn command(&self, exe: &Path) -> tokio::process::Command {
        command(exe, &self.tools.adb)
    }
    pub(crate) async fn adb_run(
        &self,
        args: &[&str],
        limit: u64,
        deadline: Duration,
        cancellable: bool,
    ) -> Result<Vec<u8>> {
        (self.tools)
            .run(&self.tools.adb, args, limit, deadline, cancellable)
            .await
    }
    async fn inventory(&self, cancellable: bool) -> Result<Vec<Emulator>> {
        devices(
            &self
                .adb_run(
                    &["devices", "-l"],
                    SMALL,
                    Duration::from_secs(15),
                    cancellable,
                )
                .await
                .map_err(|e| e.at("adb devices"))?,
        )
    }
    async fn require_online(&self, id: &str) -> Result<()> {
        if !serial_ok(id) {
            return Err(Error::Target);
        }
        let list = self.inventory(true).await?;
        let mut matches = list.iter().filter(|e| e.serial == id);
        if !matches.next().is_some_and(|e| e.state == "device") || matches.next().is_some() {
            return Err(Error::Target);
        }
        let boot = self
            .tools
            .adb(&["-s", id, "shell", "getprop", "sys.boot_completed"], SMALL)
            .await
            .map_err(|e| e.at("boot check"))?;
        if boot.trim_ascii() != b"1" {
            return Err(Error::Invalid("emulator boot state"));
        }
        Ok(())
    }
    pub async fn devices(&self) -> Result<Value> {
        let version = self
            .tools
            .adb(&["version"], SMALL)
            .await
            .map_err(|e| e.at("adb version"))?;
        let rows = self.inventory(true).await?;
        let scrcpy = if let Some(exe) = &self.tools.scrcpy {
            match self
                .tools
                .run(exe, &["--version"], SMALL, Duration::from_secs(5), true)
                .await
            {
                Ok(data) => {
                    json!({"status":"detected","version":String::from_utf8_lossy(&data).lines().next()})
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(e) => json!({"status":"unusable","reason":e.to_string()}),
            }
        } else {
            json!({"status":"missing"})
        };
        Ok(json!({
            "adb":String::from_utf8_lossy(&version).lines().take(2).collect::<Vec<_>>(),
            "scrcpy":scrcpy,"emulators":rows
        }))
    }

    pub(crate) async fn screenshot(&self, id: &str) -> Result<Vec<u8>> {
        let bytes = self
            .tools
            .adb(&["-s", id, "exec-out", "screencap", "-p"], 16 * MIB)
            .await
            .map_err(|e| e.at("screencap"))?;
        validate_png(&bytes)?;
        Ok(bytes)
    }

    pub(crate) async fn ui(&self, id: &str) -> Result<Vec<u8>> {
        // Acquire a unique directory before writing. Never remove paths owned by another run.
        let dir = format!(
            "/data/local/tmp/worldspindle-{}-{}",
            std::process::id(),
            wall_ns()
        );
        let file = format!("{dir}/ui.xml");
        let adb = &self.tools;
        // Complete the ownership check before honoring cancellation, so that
        // successful creation cannot race cancellation and leak a directory.
        if *adb.cancel.borrow() {
            return Err(Error::Cancelled);
        }
        // Cleanup finishes even when the run was cancelled.
        let limit = Duration::from_secs(5);
        let rmdir = ["-s", id, "shell", "rmdir", &dir];
        let mkdir = ["-s", id, "shell", "mkdir", &dir];
        if let Err(e) = adb.run(&adb.adb, &mkdir, SMALL, limit, false).await {
            // A stalled mkdir may still have created the directory.
            if matches!(e, Error::Timeout(_)) {
                let _ = adb.run(&adb.adb, &rmdir, SMALL, limit, false).await;
            }
            return Err(e.at("create UI directory"));
        }
        let result = async {
            let dump = ["-s", id, "shell", "uiautomator", "dump", &file];
            adb.run(&adb.adb, &dump, SMALL, DUMP_LIMIT, true)
                .await
                .map_err(|e| e.at("UIAutomator"))?;
            let copy = ["-s", id, "exec-out", "cat", &file];
            let xml = adb
                .run(&adb.adb, &copy, 4 * MIB, COPY_LIMIT, true)
                .await
                .map_err(|e| e.at("read UI hierarchy"))?;
            validate_ui(&xml)?;
            Ok(xml)
        }
        .await;
        // Ctrl+C never suppresses cleanup after lease acquisition.
        let rm = ["-s", id, "shell", "rm", "-f", &file];
        let mut failed = Vec::new();
        for (step, args) in [("rm", &rm[..]), ("rmdir", &rmdir)] {
            if let Err(e) = adb.run(&adb.adb, args, SMALL, limit, false).await {
                failed.push(e.at(step).to_string());
            }
        }
        if failed.is_empty() {
            return result;
        }
        // Keep what went wrong first: it is usually why cleanup failed too.
        if let Err(e) = result {
            failed.insert(0, e.to_string());
        }
        Err(Error::Cleanup(format!("{dir}: {}", failed.join(", "))))
    }

    pub async fn capture(&self, id: &str, pid: Option<NonZeroU32>, out: &Path) -> Result<Value> {
        self.require_online(id).await?;
        let png = self.screenshot(id).await?;
        let xml = self.ui(id).await?;
        let mut files = vec![("screen.png", png), ("ui.xml", xml)];
        if let Some(pid) = pid {
            let log = self
                .tools
                .adb(
                    &[
                        "-s",
                        id,
                        "logcat",
                        "-d",
                        "-t",
                        "200",
                        &format!("--pid={pid}"),
                    ],
                    MIB,
                )
                .await
                .map_err(|e| e.at("logcat"))?;
            files.push(("logcat.txt", log));
        }
        if *self.tools.cancel.borrow() {
            return Err(Error::Cancelled);
        }
        evidence(out, id, files, json!({"mode":"capture","logcat_pid":pid}))
    }

    /// scrcpy owns the interactive window. A fallback only proves static capture.
    pub async fn mirror(&self, id: &str, seconds: u16, out: &Path) -> Result<Value> {
        if !(1..=600).contains(&seconds) {
            return Err(Error::Duration);
        }
        self.require_online(id).await?;
        let reason = if let Some(program) = &self.tools.scrcpy {
            let args = [
                &format!("--serial={id}")[..],
                &format!("--time-limit={seconds}"),
                "--no-audio",
                "--no-clipboard-autosync",
            ];
            match self
                .tools
                .run(
                    program,
                    &args,
                    SMALL,
                    Duration::from_secs(seconds as u64 + 15),
                    true,
                )
                .await
            {
                Ok(_) => {
                    return Ok(
                        json!({"mode":"scrcpy","serial":id,"status":"process_exited","max_seconds":seconds}),
                    );
                }
                Err(e @ (Error::Cancelled | Error::Timeout(_))) => return Err(e.at("scrcpy")),
                Err(e) => e.to_string(),
            }
        } else {
            "scrcpy missing".into()
        };
        let png = self.screenshot(id).await?;
        evidence(
            out,
            id,
            vec![("screen.png", png)],
            json!({"mode":"screenshot_only","reason":reason,"interactive":false}),
        )
    }
}

pub(crate) fn validate_png(bytes: &[u8]) -> Result<()> {
    let invalid = |_| Error::Invalid("PNG");
    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(invalid)?;
    let size = reader
        .output_buffer_size()
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or(Error::Overflow)?;
    reader.next_frame(&mut vec![0; size]).map_err(invalid)?;
    reader.finish().map_err(invalid)?;
    Ok(())
}
fn validate_ui(xml: &[u8]) -> Result<()> {
    let opts = roxmltree::ParsingOptions {
        nodes_limit: 50000,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(
        std::str::from_utf8(xml).map_err(|_| Error::Invalid("XML"))?,
        opts,
    )
    .map_err(|_| Error::Invalid("XML"))?;
    let root = doc.root_element();
    if !root.has_tag_name("hierarchy") || !root.children().any(|c| c.has_tag_name("node")) {
        return Err(Error::Invalid("UI hierarchy"));
    }
    Ok(())
}

fn evidence(out: &Path, id: &str, files: Vec<(&str, Vec<u8>)>, mut report: Value) -> Result<Value> {
    fs::create_dir_all(out)?;
    let dir: PathBuf = out.join(format!("android-{}-{}", wall_ns(), std::process::id()));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir)?;
    let mut hashes = BTreeMap::new();
    for (name, bytes) in files {
        fs::File::create_new(dir.join(name))?.write_all(&bytes)?;
        hashes.insert(name, sim_spec::sha256(&bytes));
    }
    report["artifacts_sha256"] = json!(hashes);
    report["serial"] = json!(id);
    report["source"] = json!("adb");
    fs::File::create_new(dir.join("manifest.json"))?.write_all(report.to_string().as_bytes())?;
    report["directory"] = json!(dir);
    Ok(report)
}

#[cfg(test)]
mod tests;
