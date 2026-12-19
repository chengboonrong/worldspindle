mod android;
use clap::{Parser, Subcommand};
use sim_core::Status;
use std::{path::PathBuf, process::ExitCode};
use tokio::sync::watch;

#[derive(Parser)]
#[command(
    version,
    about = "Worldspindle · SWS runner, Android diagnostics and local protocol lab"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Start a local TCP printer, HTTP mock and isolated fault proxy.
    Lab {
        #[arg(long, default_value_t=60, value_parser=clap::value_parser!(u16).range(1..=600))]
        seconds: u16,
        /// Drop the first successful response through the proxy only.
        #[arg(long)]
        drop_first_response: bool,
        #[arg(long, default_value = "runs")]
        out: PathBuf,
    },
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
        Command::Lab {
            seconds,
            drop_first_response,
            out,
        } => {
            let result = async {
                let lab = sim_core::lab::Lab::bind(&out, drop_first_response).await?;
                println!("{}", lab.ready()?);
                lab.run(seconds, tokio::signal::ctrl_c()).await
            }
            .await;
            return match result {
                Ok(done) => {
                    println!("{done}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("ERROR {e}");
                    ExitCode::from(2)
                }
            };
        }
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
