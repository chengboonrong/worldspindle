use clap::Subcommand;
use sim_core::android::{Android, AndroidError};
use std::{num::NonZeroU32, path::PathBuf, process::ExitCode};
use tokio::sync::watch;

#[derive(Subcommand)]
pub enum AndroidCommand {
    /// Report host tools and attached local emulator serials, including offline ones.
    Devices,
    /// Save a screenshot and UI hierarchy. Logs are opt-in and limited to one PID.
    Capture {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        pid: Option<NonZeroU32>,
        #[arg(long, default_value = "runs")]
        out: PathBuf,
    },
    /// Open scrcpy. If unavailable, save a screenshot and return exit code 2.
    Mirror {
        #[arg(long)]
        serial: String,
        #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u16).range(1..=600))]
        seconds: u16,
        #[arg(long, default_value = "runs")]
        out: PathBuf,
    },
}
pub async fn run(command: AndroidCommand) -> ExitCode {
    let (tx, rx) = watch::channel(false);
    let signal = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    let result = async {
        let runtime = Android::discover(rx)?;
        match command {
            AndroidCommand::Devices => runtime.devices().await,
            AndroidCommand::Capture { serial, pid, out } => {
                runtime.capture(&serial, pid, &out).await
            }
            AndroidCommand::Mirror {
                serial,
                seconds,
                out,
            } => runtime.mirror(&serial, seconds, &out).await,
        }
    }
    .await;
    signal.abort();
    match result {
        Ok(report) => {
            println!("{report}");
            if report["mode"] == "screenshot_only" {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(err) => {
            let status = match err {
                AndroidError::Missing | AndroidError::Target => "UNSUPPORTED",
                AndroidError::Cancelled => "CANCELLED",
                AndroidError::Timeout(_) => "TIMEOUT",
                _ => "ERROR",
            };
            eprintln!("{status} {err}");
            ExitCode::from(2)
        }
    }
}
