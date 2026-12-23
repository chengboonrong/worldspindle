//! Local SWS executor.
mod adapters;
pub mod android;
mod backend;
mod device;
mod http_proxy;
mod journal;
pub mod lab;
mod process;
mod protocol;
mod redact;
mod runner;
pub use runner::run;
use serde::Serialize;
use serde_json::Value;
use sim_spec::{RunId, WorldId};
use std::{collections::BTreeMap, path::PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("evidence I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("journal: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("evidence encoding: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unknown scenario {0}")]
    Scenario(String),
    #[error("adapter: {0}")]
    Adapter(String),
}
type Result<T> = std::result::Result<T, Error>;
impl From<adapters::AdapterError> for Error {
    fn from(e: adapters::AdapterError) -> Self {
        Self::Adapter(e.to_string())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Pass,
    Fail,
    Error,
    Timeout,
    Cancelled,
    Skipped,
    Unsupported,
    Inconclusive,
}
impl Status {
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Fail => 1,
            _ => 2,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub run_id: RunId,
    pub world_id: WorldId,
    pub scenario_id: String,
    pub status: Status,
    pub duration_ms: u64,
    pub manifest: Value,
    pub journal: &'static str,
    pub steps: Vec<Value>,
    pub assertions: Vec<Value>,
    pub faults: Vec<Value>,
    pub observations: BTreeMap<String, Value>,
    pub cleanup: Vec<Value>,
    pub errors: Vec<String>,
    pub artifacts: BTreeMap<String, String>,
    #[serde(skip)]
    pub directory: PathBuf,
}

/// Fails unless `addr` refuses a connection within about a second. A closed
/// listener lingers while a child spawned by another test thread holds a copy
/// of its descriptor: until the child's exec, or its exit if the spawn landed
/// before close-on-exec was set. Late closes are caught by the runner test
/// `servers_stop_before_evidence_and_failures_are_kept`.
#[cfg(test)]
pub(crate) async fn assert_refused(addr: std::net::SocketAddr) {
    for _ in 0..50 {
        match tokio::net::TcpStream::connect(addr).await {
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => return,
            _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    panic!("{addr} never refused a connection");
}

/// Writes an executable script without this process ever holding it open
/// for writing. A child forked by another test thread inherits any open
/// descriptor until its exec, and Linux refuses to run a file that some
/// process has open for writing ("Text file busy"). `cp` writes it instead.
#[cfg(all(test, unix))]
pub(crate) fn write_executable(path: &std::path::Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let source = path.with_extension("script");
    std::fs::write(&source, script).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(copied.success(), "cp {}", path.display());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    #[should_panic(expected = "never refused a connection")]
    async fn assert_refused_catches_a_live_listener() {
        let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        super::assert_refused(live.local_addr().unwrap()).await;
    }
}
