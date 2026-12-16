mod android;
use clap::{Parser, Subcommand};
use sim_core::Status;
use std::{path::PathBuf, process::ExitCode};
use tokio::sync::watch;

#[derive(Parser)]
#[command(
    version,
    about = "Worldspindle · local SWS runner and Android diagnostics"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Inspect an already running Android emulator.
    #[command(subcommand)]
    Android(android::AndroidCommand),
    /// Validate a world and every listed scenario without provisioning.
    Validate { world: PathBuf },
    /// Run one scenario by ID. Each run writes a fresh directory under --out.
    Run {
        world: PathBuf,
        #[arg(short, long)]
        scenario: String,
        #[arg(long, default_value = "runs")]
        out: PathBuf,
    },
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let command = Cli::parse().command;
    let (path, run) = match command {
        Command::Android(subcommand) => return android::run(subcommand).await,
        Command::Validate { world } => (world, None),
        Command::Run {
            world,
            scenario,
            out,
        } => (world, Some((scenario, out))),
    };
    let package = match sim_spec::load(path) {
        Ok(p) => p,
        Err(e) => {
            let status = if matches!(e, sim_spec::SpecError::Unsupported(_)) {
                "UNSUPPORTED"
            } else {
                "ERROR"
            };
            eprintln!("{status} {e}");
            return ExitCode::from(2);
        }
    };
    let Some((scenario, out)) = run else {
        println!(
            "VALID {} ({})",
            package.world.metadata.id,
            package
                .scenarios
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
        return ExitCode::SUCCESS;
    };
    let (tx, rx) = watch::channel(false);
    let signal = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    let result = sim_core::run(&package, &scenario, &out, rx).await;
    signal.abort();
    match result {
        Ok(report) => {
            println!(
                "{} {}\n{}",
                serde_json::to_value(report.status)
                    .unwrap()
                    .as_str()
                    .unwrap(),
                scenario,
                report.directory.join("report.json").display()
            );
            for row in report.assertions {
                println!(
                    "  {}  expected {}  observed {}",
                    row["id"].as_str().unwrap_or("?"),
                    row["assertion"]["expected"],
                    row["actual"]
                )
            }
            for error in report.errors {
                eprintln!("{error}")
            }
            ExitCode::from(report.status.exit_code())
        }
        Err(e) => {
            eprintln!("ERROR {e}");
            ExitCode::from(Status::Error.exit_code())
        }
    }
}
