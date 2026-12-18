//! Bounded subprocesses with fixed argument lists. No shell runs on the host.
use std::{process::Stdio, time::Duration};
use thiserror::Error;
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

#[derive(Debug, Error)]
pub(crate) enum ProcError {
    #[error("cancelled")]
    Cancelled,
    #[error("command timed out")]
    Timeout,
    #[error("output exceeded the size limit")]
    Overflow,
    #[error("tool exited unsuccessfully (code {0:?}){1}")]
    Exit(Option<i32>, Stderr),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// The last line of a failed tool's stderr, for the error message.
#[derive(Debug, Default)]
pub(crate) struct Stderr(String);
impl std::fmt::Display for Stderr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.is_empty() {
            true => Ok(()),
            false => write!(f, ": {}", self.0),
        }
    }
}
impl Stderr {
    fn last_line(bytes: &[u8]) -> Self {
        let text = String::from_utf8_lossy(bytes);
        let line = text.lines().map(str::trim).rfind(|l| !l.is_empty());
        Self(line.unwrap_or_default().chars().take(300).collect())
    }
}

/// Runs `cmd` to completion and returns at most `limit` bytes of stdout.
/// The child is killed on timeout, overflow or cancellation.
pub(crate) async fn output(
    mut cmd: Command,
    limit: u64,
    deadline: Duration,
    cancel: Option<watch::Receiver<bool>>,
) -> Result<Vec<u8>, ProcError> {
    let mut cancel = cancel;
    if cancel.as_ref().is_some_and(|c| *c.borrow()) {
        return Err(ProcError::Cancelled);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stream = child.stdout.take().expect("piped stdout").take(limit + 1);
    // stderr drains on its own task and keeps only its last 4 KiB for the
    // error message, so neither pipe can stall the child.
    let mut errors = child.stderr.take().expect("piped stderr");
    let stderr = tokio::spawn(async move {
        let (mut kept, mut chunk) = (Vec::new(), [0u8; 8192]);
        while let Ok(n @ 1..) = errors.read(&mut chunk).await {
            kept.extend_from_slice(&chunk[..n]);
            kept.drain(..kept.len().saturating_sub(4096));
        }
        kept
    });
    let mut out = Vec::new();
    let result = tokio::select! {
        biased;
        Some(Ok(_)) = async { Some(cancel.as_mut()?.wait_for(|v| *v).await) } => Err(ProcError::Cancelled),
        _ = tokio::time::sleep(deadline) => Err(ProcError::Timeout),
        result = async {
            stream.read_to_end(&mut out).await?;
            if out.len() as u64 > limit {
                return Err(ProcError::Overflow);
            }
            let status = child.wait().await?;
            if !status.success() {
                let err = stderr.await.unwrap_or_default();
                return Err(ProcError::Exit(status.code(), Stderr::last_line(&err)));
            }
            Ok(out)
        } => result,
    };
    if result.is_err() && child.try_wait()?.is_none() {
        child.kill().await?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn overflow_is_reported_at_once_and_stderr_names_failures() {
        let started = std::time::Instant::now();
        let flood = output(Command::new("yes"), 1024, Duration::from_secs(20), None).await;
        assert!(matches!(flood, Err(ProcError::Overflow)), "{flood:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let mut failing = Command::new("sh");
        failing.args(["-c", "yes noise | head -n 40000 >&2; echo boom >&2; exit 3"]);
        let err = output(failing, 1024, Duration::from_secs(20), None)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "tool exited unsuccessfully (code Some(3)): boom"
        );
    }
}
