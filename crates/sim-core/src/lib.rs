//! Local, single-actor SWS executor.
mod adapters;
pub mod android;
mod journal;
pub mod lab;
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
