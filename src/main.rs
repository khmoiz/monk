//! The binary: `--version`, `--help` and the subcommands that are not built yet.
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Local, agent-first state for CLI coding agents: checkpoints, resume and decision-linked rollback.
#[derive(Parser)]
#[command(name = "monk", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record a checkpoint of the working tree (not built yet).
    Snap,
    /// Restore a checkpoint (not built yet).
    Restore,
    /// Write the resume brief for the next session (not built yet).
    Brief,
    /// Show the record log (not built yet).
    Log,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let name = match cli.command {
        Command::Snap => "snap",
        Command::Restore => "restore",
        Command::Brief => "brief",
        Command::Log => "log",
    };
    eprintln!("monk {name}: not built yet");
    ExitCode::from(2)
}
