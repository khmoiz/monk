//! The binary: `snap`, and the subcommands that are not built yet.
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod git;
mod snap;

/// Exit code of a subcommand that is not built yet. It differs from clap's usage error (2).
const NOT_BUILT: u8 = 3;

/// Local, agent-first state for CLI coding agents: checkpoints, resume and decision-linked rollback.
#[derive(Parser)]
#[command(name = "monk", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Save the working tree under refs/monk/<task>/<n>. HEAD, the index and the tree do not change.
    Snap {
        /// Task id. Default: the branch name.
        #[arg(long)]
        task: Option<String>,
        /// Session id for the Monk-Session trailer.
        #[arg(long)]
        session: Option<String>,
        /// Next step for the Monk-Next trailer.
        #[arg(long)]
        next: Option<String>,
        /// Event name for the Monk-Event trailer.
        #[arg(long, default_value = "manual")]
        event: String,
        /// Snapshot without a secret scan when gitleaks is not installed.
        #[arg(long)]
        allow_no_scan: bool,
        /// Text for people instead of JSON.
        #[arg(long)]
        plain: bool,
    },
    /// Restore a checkpoint (not built yet).
    Restore,
    /// Write the resume brief for the next session (not built yet).
    Brief,
    /// Show the snapshot log (not built yet).
    Log,
}

fn main() -> ExitCode {
    let name = match Cli::parse().command {
        Command::Snap { task, session, next, event, allow_no_scan, plain } => {
            let o = snap::Opts { task, session, next, event, allow_no_scan };
            let mut c = std::process::Command::new("git");
            c.args(["rev-parse", "--show-toplevel"]);
            let res = git::line(c).and_then(|top| snap::snap(std::path::Path::new(&top), &o));
            return match res {
                Ok(s) => {
                    println!("{}", if plain { snap::plain(&s) } else { snap::json(&s) });
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("monk snap: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Command::Restore => "restore",
        Command::Brief => "brief",
        Command::Log => "log",
    };
    eprintln!("monk {name}: not built yet");
    ExitCode::from(NOT_BUILT)
}
