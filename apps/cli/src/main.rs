mod android;
mod junit;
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
    /// Run one scenario by ID, or every scenario with --all. Each run writes
    /// a fresh directory under --out. The exit code is the worst run's: 0 all
    /// passed, 1 an assertion failed, 2 anything else.
    Run {
        world: PathBuf,
        #[arg(short, long, required_unless_present = "all", conflicts_with = "all")]
        scenario: Option<String>,
        /// Run every scenario the world lists, one after another, in ID order.
        #[arg(long)]
        all: bool,
        #[arg(long, default_value = "runs")]
        out: PathBuf,
        /// Also write a JUnit XML report to this file, for CI.
        #[arg(long)]
        junit: Option<PathBuf>,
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
            all: _,
            out,
            junit,
        } => (world, Some((scenario, out, junit))),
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
    let Some((scenario, out, junit)) = run else {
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
    let all = scenario.is_none();
    let ids: Vec<String> = match scenario {
        Some(id) => vec![id],
        None => package.scenarios.keys().cloned().collect(),
    };
    let (tx, rx) = watch::channel(false);
    let signal = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = tx.send(true);
        }
    });
    let mut worst = 0;
    let mut cases = Vec::new();
    for id in ids {
        // After Ctrl-C, the scenarios not yet started are skipped.
        if *rx.borrow() {
            worst = worst.max(Status::Cancelled.exit_code());
            cases.push(junit::Case {
                name: id,
                status: "SKIPPED".into(),
                seconds: 0.0,
                detail: vec!["not started: the suite was cancelled".into()],
                out: None,
            });
            continue;
        }
        let case = match sim_core::run(&package, &id, &out, rx.clone()).await {
            Ok(report) => {
                let status = serde_json::to_value(report.status).unwrap();
                let status = status.as_str().unwrap().to_owned();
                let path = report.directory.join("report.json").display().to_string();
                println!("{status} {id}\n{path}");
                let mut detail = Vec::new();
                for row in &report.assertions {
                    let line = format!(
                        "  {}  expected {}  observed {}",
                        row["id"].as_str().unwrap_or("?"),
                        row["assertion"]["expected"],
                        row["actual"]
                    );
                    println!("{line}");
                    if row["status"] != "PASS" {
                        detail.push(line.trim_start().to_owned());
                    }
                }
                for error in &report.errors {
                    eprintln!("{error}");
                    detail.push(error.clone());
                }
                worst = worst.max(report.status.exit_code());
                junit::Case {
                    name: id,
                    status,
                    seconds: report.duration_ms as f64 / 1000.0,
                    detail,
                    out: Some(path),
                }
            }
            Err(e) => {
                eprintln!("ERROR {id}: {e}");
                worst = worst.max(Status::Error.exit_code());
                junit::Case {
                    name: id,
                    status: "ERROR".into(),
                    seconds: 0.0,
                    detail: vec![e.to_string()],
                    out: None,
                }
            }
        };
        cases.push(case);
    }
    signal.abort();
    if all {
        let count = |s: &str| cases.iter().filter(|c| c.status == s).count();
        println!(
            "SUITE {}: {} run, {} passed, {} failed, {} other",
            package.world.metadata.id,
            cases.len(),
            count("PASS"),
            count("FAIL"),
            cases.len() - count("PASS") - count("FAIL")
        );
    }
    if let Some(path) = junit {
        let xml = junit::render(&package.world.metadata.id.0, &cases);
        if let Err(e) = std::fs::write(&path, xml) {
            eprintln!("ERROR writing {}: {e}", path.display());
            return ExitCode::from(Status::Error.exit_code());
        }
    }
    ExitCode::from(worst)
}
