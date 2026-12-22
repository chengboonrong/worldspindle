//! Only internal argument lists reach the trusted SDK binaries.
use super::{AndroidError as Error, Result};
use crate::process::{ProcError, output};
use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, sync::watch};

pub(super) fn discover(name: &str) -> Option<PathBuf> {
    let binary = format!("{name}{}", env::consts::EXE_SUFFIX);
    let dir = match name {
        "adb" => Some("platform-tools"),
        "emulator" => Some("emulator"),
        _ => None,
    };
    let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .filter(|_| dir.is_some())
        .filter_map(env::var_os)
        .map(|p| PathBuf::from(p).join(dir.unwrap_or_default()));
    let path = env::var_os("PATH").unwrap_or_default();
    sdk.chain(env::split_paths(&path))
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&binary))
        .find(|p| p.is_file())
}

/// A command with the ADB environment pinned, so every tool uses one server.
pub(super) fn command(exe: &Path, adb: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .env("ADB", adb)
        .env_remove("ANDROID_SERIAL")
        .env_remove("ADB_SERVER_SOCKET")
        .env_remove("ANDROID_ADB_SERVER_ADDRESS")
        .env_remove("ANDROID_ADB_SERVER_PORT");
    command
}

pub(super) struct Tools {
    pub adb: PathBuf,
    pub scrcpy: Option<PathBuf>,
    pub cancel: watch::Receiver<bool>,
}
impl Tools {
    pub async fn adb(&self, args: &[&str], limit: u64) -> Result<Vec<u8>> {
        self.run(&self.adb, args, limit, Duration::from_secs(15), true)
            .await
    }
    pub async fn run(
        &self,
        exe: &Path,
        args: &[&str],
        limit: u64,
        deadline: Duration,
        cancellable: bool,
    ) -> Result<Vec<u8>> {
        let mut cmd = command(exe, &self.adb);
        cmd.args(args);
        let cancel = cancellable.then(|| self.cancel.clone());
        output(cmd, limit, deadline, cancel)
            .await
            .map_err(|e| match e {
                ProcError::Cancelled => Error::Cancelled,
                ProcError::Timeout => Error::Timeout("command"),
                ProcError::Overflow => Error::Overflow,
                ProcError::Exit(code, _) => Error::Exit(code),
                ProcError::Io(e) => Error::Io(e),
            })
    }
}
