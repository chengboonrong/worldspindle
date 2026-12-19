//! App actors on real runtimes: a fresh read-only boot of an Android AVD, or an
//! iOS simulator created for the run (ADR 0006). Every tool call uses a fixed
//! argument list and a deadline. Teardown is never cancelled.
mod android;
#[cfg(test)]
pub(crate) mod fake;
mod ios;
#[cfg(test)]
mod tests;

use crate::process::ProcError;
use serde::Serialize;
use serde_json::Value;
use sim_spec::{Actor, ActorId, Selector};
use std::path::Path;
use thiserror::Error;
use tokio::sync::watch;

#[derive(Debug, Error)]
pub(crate) enum DeviceError {
    #[error("{0} not found; see docs/DEVICES.md")]
    Missing(&'static str),
    #[error("{0}: {1}")]
    Tool(&'static str, String),
    #[error("invalid {0} output")]
    Invalid(&'static str),
    #[error("emulator exited during boot (code {0:?}): {1}")]
    Exited(Option<i32>, String),
    #[error("boot did not finish within boot_timeout_ms")]
    BootTimeout,
    #[error("no free emulator console port between 5554 and 5680")]
    NoPort,
    #[error("selector matches {0} elements")]
    Ambiguous(usize),
    #[error("cancelled")]
    Cancelled,
    /// A boot failed and so did the cleanup of what it had created.
    #[error("{boot}; cleanup failed: {cleanup}")]
    Leaked {
        boot: Box<DeviceError>,
        cleanup: String,
    },
}
pub(crate) type Result<T> = std::result::Result<T, DeviceError>;
impl DeviceError {
    /// Pairs a boot error with the result of cleaning up after it.
    pub(crate) fn after_cleanup(self, cleanup: Result<Value>) -> Self {
        match cleanup {
            Ok(_) => self,
            Err(e) => Self::Leaked {
                boot: Box::new(self),
                cleanup: e.to_string(),
            },
        }
    }
    pub(crate) fn tool(step: &'static str) -> impl FnOnce(ProcError) -> Self {
        move |e| match e {
            ProcError::Cancelled => Self::Cancelled,
            e => Self::Tool(step, e.to_string()),
        }
    }
}

/// One accessibility node, normalized across platforms. `text` is the visible
/// text: an Android node's text or content description, or an iOS element's
/// value or label. Frames use the coordinates the platform's tap expects.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Element {
    pub id: Option<String>,
    pub text: Option<String>,
    pub enabled: bool,
    pub frame: Frame,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Element {
    pub fn matches(&self, s: &Selector) -> bool {
        match (&s.id, &s.text) {
            (Some(id), _) => self.id.as_ref() == Some(id),
            (_, Some(text)) => self.text.as_ref() == Some(text),
            _ => false,
        }
    }
    pub fn center(&self) -> (i64, i64) {
        let f = self.frame;
        (
            (f.x + f.width / 2.0).round() as i64,
            (f.y + f.height / 2.0).round() as i64,
        )
    }
}

pub(crate) enum Device {
    Android(android::App),
    Ios(ios::App),
    #[cfg(test)]
    Fake(fake::Fake),
}
impl Device {
    /// Boots the device and installs the app. A failed boot cleans up what it
    /// created before returning. The value describes the runtime for the lock.
    pub async fn boot(
        id: &ActorId,
        actor: &Actor,
        root: &Path,
        run: &str,
        run_dir: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        match actor {
            #[cfg(test)]
            Actor::AndroidApp(a) if a.avd.starts_with("fake") => fake::Fake::boot(a),
            Actor::AndroidApp(a) => {
                let (app, info) = android::App::boot(
                    a,
                    &root.join(&a.apk),
                    &run_dir.join(format!("{id}-emulator.log")),
                    cancel,
                )
                .await?;
                Ok((Self::Android(app), info))
            }
            Actor::IosApp(a) => {
                let name = format!("worldspindle-{run}-{id}");
                let (app, info) = ios::App::boot(a, &root.join(&a.app), &name, cancel).await?;
                Ok((Self::Ios(app), info))
            }
            Actor::SyntheticCashier(_) => unreachable!("cashiers are registry adapters"),
        }
    }
    /// Starts the app fresh, stopping a running instance first.
    pub async fn launch(&self) -> Result<()> {
        match self {
            Self::Android(d) => d.launch().await,
            Self::Ios(d) => d.launch().await,
            #[cfg(test)]
            Self::Fake(d) => d.launch(),
        }
    }
    pub async fn elements(&self) -> Result<Vec<Element>> {
        match self {
            Self::Android(d) => d.elements().await,
            Self::Ios(d) => d.elements().await,
            #[cfg(test)]
            Self::Fake(d) => d.elements(),
        }
    }
    pub async fn tap(&self, (x, y): (i64, i64)) -> Result<()> {
        match self {
            Self::Android(d) => d.tap(x, y).await,
            Self::Ios(d) => d.tap(x, y).await,
            #[cfg(test)]
            Self::Fake(d) => d.tap(x, y),
        }
    }
    /// Types into the focused element. The loader limits `text` to a
    /// shell-safe alphabet.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        match self {
            Self::Android(d) => d.type_text(text).await,
            Self::Ios(d) => d.type_text(text).await,
            #[cfg(test)]
            Self::Fake(d) => d.type_text(text),
        }
    }
    /// A validated PNG. `scratch` is a run-owned directory for tools that
    /// write files.
    pub async fn screenshot(&self, scratch: &Path) -> Result<Vec<u8>> {
        match self {
            Self::Android(d) => d.screenshot().await,
            Self::Ios(d) => d.screenshot(scratch).await,
            #[cfg(test)]
            Self::Fake(_) => Ok(fake::PNG.to_vec()),
        }
    }
    /// Stops the device and verifies nothing is left. Never cancelled.
    pub async fn shutdown(&self) -> Result<Value> {
        match self {
            Self::Android(d) => d.shutdown().await,
            Self::Ios(d) => d.shutdown().await,
            #[cfg(test)]
            Self::Fake(d) => d.shutdown(),
        }
    }
}
