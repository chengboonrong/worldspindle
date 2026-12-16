//! Only internal argument lists reach the trusted SDK binaries.
use super::{AndroidError as Error, Result};
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

pub(super) fn discover(name: &str) -> Option<PathBuf> {
    let binary = format!("{name}{}", env::consts::EXE_SUFFIX);
    let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .filter(|_| name == "adb")
        .filter_map(env::var_os)
        .map(|p| PathBuf::from(p).join("platform-tools"));
    let path = env::var_os("PATH").unwrap_or_default();
    sdk.chain(env::split_paths(&path))
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&binary))
        .find(|p| p.is_file())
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
        let mut cancel = self.cancel.clone();
        if cancellable && *cancel.borrow() {
            return Err(Error::Cancelled);
        }
        let mut child = Command::new(exe)
            .args(args)
            .env("ADB", &self.adb)
            .env_remove("ANDROID_SERIAL")
            .env_remove("ADB_SERVER_SOCKET")
            .env_remove("ANDROID_ADB_SERVER_ADDRESS")
            .env_remove("ANDROID_ADB_SERVER_PORT")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut stream = child.stdout.take().expect("piped stdout").take(limit + 1);
        let mut out = Vec::new();
        let result = tokio::select! {
            biased;
            Ok(_) = cancel.wait_for(|v|*v), if cancellable=>Err(Error::Cancelled),
            _ = tokio::time::sleep(deadline)=>Err(Error::Timeout),
            result=async {
                stream.read_to_end(&mut out).await?;
                if out.len() as u64 > limit{return Err(Error::Overflow)}
                let status=child.wait().await?;
                if !status.success(){return Err(Error::Exit(status.code()))}
                Ok(out)
            }=>result,
        };
        if result.is_err() && child.try_wait()?.is_none() {
            child.kill().await?;
        }
        result
    }
}
