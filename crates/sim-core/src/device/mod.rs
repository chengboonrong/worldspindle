//! App actors on real runtimes: isolated Android emulators and iOS simulators
//! (ADRs 0006–0007). Every tool call uses a fixed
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
use sim_spec::{Actor, ActorId, Direction, Grant, Permission, Selector};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    path::{Path, PathBuf},
};
use thiserror::Error;
use tokio::sync::watch;

tokio::task_local! {
    /// Scoped to a single step so concurrent lanes cannot affect each other's deadlines.
    pub(crate) static FOREGROUND_PENDING: std::cell::Cell<bool>;
}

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
    #[error("no free emulator console port between 5554 and 5616")]
    NoPort,
    #[error("selector matches {0} elements")]
    Ambiguous(usize),
    #[error("reached the end of the content without a visible match")]
    NotFound,
    #[error("the element is under the on-screen keyboard, or not above it")]
    Covered,
    #[error("the tap changed nothing on screen")]
    Unchanged,
    #[error("the keyboard stalled while typing, so the typed text may be wrong")]
    KeyboardStalled,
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

fn on_path(name: &'static str, path: &OsStr) -> Result<PathBuf> {
    env::split_paths(path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .ok_or(DeviceError::Missing(name))
}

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

/// A dump can lack the screen frame mid-transition, which only matters to
/// gestures that use the screen.
#[derive(Default)]
pub(crate) struct Snapshot {
    pub screen: Option<Frame>,
    /// UIAutomator omits the IME window, so this is always None on Android.
    pub keyboard: Option<Frame>,
    /// Indices of the keyboard's own tap targets in `elements`.
    keyboard_keys: Vec<usize>,
    pub elements: Vec<Element>,
}

impl Snapshot {
    pub fn covering_keyboard(&self, element: &Element) -> Option<Frame> {
        self.keyboard.filter(|k| {
            k.contains_center(element.frame)
                && !self
                    .keyboard_keys
                    .iter()
                    .any(|&i| self.elements[i] == *element)
        })
    }
}

/// One accessibility node, normalized across platforms. `text` is the visible
/// text: an Android node's text, content description or hint, or an iOS
/// element's value or label. `label` is the accessible name behind it when
/// that differs, such as a text field's label once it holds a value. Frames
/// use the coordinates the platform's tap expects.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Element {
    pub id: Option<String>,
    pub text: Option<String>,
    pub label: Option<String>,
    /// A text field. `type_text` and `clear_text` select among these only.
    pub editable: bool,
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
impl Frame {
    pub fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
    /// Flutter reports an element outside its scroll view with an empty frame
    /// at the origin, which is neither visible nor tappable.
    pub fn has_area(self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }
    pub fn contains_center(self, frame: Frame) -> bool {
        if !frame.has_area() {
            return false;
        }
        let (x, y) = frame.center();
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
    pub fn swipe(self, direction: Direction) -> ((i64, i64), (i64, i64)) {
        let (cx, cy) = self.center();
        let point = |fraction: f64| {
            let (x, y) = match direction {
                Direction::Up | Direction::Down => (cx, self.y + fraction * self.height),
                Direction::Left | Direction::Right => (self.x + fraction * self.width, cy),
            };
            (x.round() as i64, y.round() as i64)
        };
        match direction {
            Direction::Up | Direction::Left => (point(0.8), point(0.2)),
            Direction::Down | Direction::Right => (point(0.2), point(0.8)),
        }
    }
}
impl Element {
    pub fn matches(&self, s: &Selector) -> bool {
        match (&s.id, &s.text) {
            (Some(id), _) => self.id.as_ref() == Some(id),
            // Flutter and React Native merge a widget's texts into one
            // multi-line label, so any single line matches too.
            (_, Some(want)) => [&self.text, &self.label]
                .into_iter()
                .flatten()
                .any(|t| t.lines().any(|line| line == want)),
            _ => false,
        }
    }
    pub fn center(&self) -> (i64, i64) {
        let (x, y) = self.frame.center();
        (x.round() as i64, y.round() as i64)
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
        hashes: &Value,
        run: &str,
        run_dir: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<(Self, Value)> {
        let name = format!("worldspindle-{run}-{id}");
        match actor {
            #[cfg(test)]
            Actor::AndroidApp(a) if a.avd.starts_with("fake") => fake::Fake::boot(a, cancel).await,
            Actor::AndroidApp(a) => {
                let (app, info) = android::App::boot(
                    a,
                    android::Apk {
                        path: &root.join(&a.apk),
                        sha256: hashes[&a.apk]
                            .as_str()
                            .ok_or(DeviceError::Invalid("APK hash"))?,
                    },
                    &name,
                    &run_dir.join(format!("{id}-emulator.log")),
                    cancel,
                )
                .await?;
                Ok((Self::Android(app), info))
            }
            Actor::IosApp(a) => {
                let (app, info) = ios::App::boot(a, &root.join(&a.app), &name, cancel).await?;
                Ok((Self::Ios(app), info))
            }
            Actor::SyntheticCashier(_) => unreachable!("cashiers are registry adapters"),
        }
    }
    /// Sets permissions before a launch, so no dialog asks for them.
    pub async fn permit(&self, permissions: &BTreeMap<Permission, Grant>) -> Result<()> {
        match self {
            Self::Android(d) => d.permit(permissions).await,
            Self::Ios(d) => d.permit(permissions).await,
            #[cfg(test)]
            Self::Fake(d) => d.permit(permissions),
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
        Ok(self.snapshot().await?.elements)
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        match self {
            Self::Android(d) => d.snapshot().await,
            Self::Ios(d) => d.snapshot().await,
            #[cfg(test)]
            Self::Fake(d) => Ok(d.snapshot()),
        }
    }
    pub async fn swipe(&self, from: (i64, i64), to: (i64, i64)) -> Result<()> {
        match self {
            Self::Android(d) => d.swipe(from, to).await,
            Self::Ios(d) => d.swipe(from, to).await,
            #[cfg(test)]
            Self::Fake(d) => d.swipe(from, to),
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
    /// The device's log for this run, oldest line first, for the evidence the
    /// runner keeps before teardown. Bounded by the platform method.
    pub async fn logs(&self) -> Result<Vec<u8>> {
        match self {
            Self::Android(d) => d.logs().await,
            Self::Ios(d) => d.logs().await,
            #[cfg(test)]
            Self::Fake(d) => d.logs(),
        }
    }
    /// Android's system back button. The loader keeps it off iOS actors.
    pub async fn press_back(&self) -> Result<()> {
        match self {
            Self::Android(d) => d.press_back().await,
            Self::Ios(_) => Err(DeviceError::Invalid("press_back on iOS")),
            #[cfg(test)]
            Self::Fake(d) => d.press_back(),
        }
    }
    /// Deletes `n` characters before the cursor and `n` after it, so the text
    /// the tree showed goes wherever the tap put the cursor.
    pub async fn clear_text(&self, n: usize) -> Result<()> {
        match self {
            Self::Android(d) => d.clear_text(n).await,
            Self::Ios(d) => d.clear_text(n).await,
            #[cfg(test)]
            Self::Fake(d) => d.clear_text(n),
        }
    }
    /// Types into the focused element. The loader limits `text` to a
    /// shell-safe alphabet. True when Android's keyboard stalled and the
    /// caller must check that the field holds `text`.
    pub async fn type_text(&self, text: &str) -> Result<bool> {
        match self {
            Self::Android(d) => d.type_text(text).await,
            Self::Ios(d) => d.type_text(text).await.map(|()| false),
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
    /// Why each repeated screen read was repeated, for the cleanup record.
    pub fn read_retries(&self) -> Vec<String> {
        match self {
            Self::Android(d) => d.read_retries(),
            Self::Ios(_) => Vec::new(),
            #[cfg(test)]
            Self::Fake(d) => d.read_retries(),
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
