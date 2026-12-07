//! The binary: `snap`, `restore`, `log`, `hook` and `brief`.
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod brief;
mod git;
mod hook;
mod log;
mod restore;
mod snap;

/// Exit codes. They are stable: README.md lists them. clap uses 2 for a usage error.
const OK: u8 = 0;
const ERROR: u8 = 1;
const REFUSED: u8 = 4;
const CONFLICT: u8 = 5;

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
    ///
    /// No ref is made when the tree equals HEAD (prints {"ref":null,"clean":true}), or when the tree
    /// equals the newest ref of the task (prints {"ref":<ref>,"unchanged":true}).
    ///
    /// The file count is one rule, also used by restore: the changed paths against HEAD, counting
    /// deletes, and a rename counts once (as its new path). A skipped file is not counted.
    ///
    /// git_state: none, merge, rebase, cherry-pick or detached. `none` means no operation is in progress.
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
    /// Apply a snapshot (3-way, against its parent) onto HEAD. Refuses a dirty tree and an index.lock.
    ///
    /// The file count is one rule, also used by snap: changed paths, deletes counted, a rename counted once.
    ///
    Restore {
        /// The snapshot ref or sha, for example refs/monk/main/1.
        r#ref: String,
        /// Restore into a new worktree at this folder (HEAD, detached). Works on a dirty tree.
        #[arg(long, value_name = "DIR")]
        into_new_worktree: Option<std::path::PathBuf>,
        /// Apply the snapshot's staged changes onto the current index. Keeps all other staged state.
        /// Writes no file. Cannot be combined with --into-new-worktree.
        #[arg(long)]
        index: bool,
        /// Restore only these paths.
        #[arg(last = true)]
        paths: Vec<String>,
        /// Also print git's own output for a conflict, on stderr.
        #[arg(long)]
        verbose: bool,
    },
    /// Pre-tool hook for Hermes `pre_tool_call` and Claude Code `PreToolUse`. Reads one JSON object on stdin.
    ///
    /// Snaps before a file write or a risky shell command. Always exits 0 and prints nothing on stdout.
    /// Errors go to `<git-common-dir>/monk/hook.log`. monk does not install the hook: see docs/hooks.md.
    Hook,
    /// Print the newest snapshot of each task as markdown: ref, git state, next step and changed files.
    ///
    /// The task with the newest snapshot comes first. Prints "no snapshots" when there are none.
    Brief,
    /// Print the snapshots as JSON lines, ordered by task and <n>.
    Log {
        /// Only this task.
        #[arg(long)]
        task: Option<String>,
    },
}

fn main() -> ExitCode {
    let top = || {
        let mut c = std::process::Command::new("git");
        c.args(["rev-parse", "--show-toplevel"]);
        git::line(c).map(std::path::PathBuf::from)
    };
    match Cli::parse().command {
        Command::Snap { task, session, next, event, allow_no_scan, plain } => {
            let o = snap::Opts { task, session, next, event, allow_no_scan };
            let res = top().and_then(|top| snap::snap(&top, &o));
            match res {
                Ok(s) => {
                    println!("{}", if plain { snap::plain(&s) } else { snap::json(&s) });
                    ExitCode::from(OK)
                }
                Err(e) => {
                    eprintln!("monk snap: {e}");
                    ExitCode::from(ERROR)
                }
            }
        }
        Command::Restore { r#ref, into_new_worktree, index, paths, verbose } => {
            let res = top()
                .map_err(restore::Fail::Error)
                .and_then(|t| restore::restore(&t, &r#ref, into_new_worktree.as_deref(), index, &paths));
            let (code, msg) = match res {
                Ok(d) => {
                    println!("{}", restore::json(&d));
                    return ExitCode::from(OK);
                }
                Err(restore::Fail::Refused(e)) => (REFUSED, e),
                Err(restore::Fail::Conflict(f, detail, dir)) => {
                    if verbose {
                        for line in detail.lines() {
                            eprintln!("git: {}", restore::show(line));
                        }
                    }
                    let names: Vec<String> = f.iter().map(|x| restore::show(x)).collect();
                    let undo = restore::undo(&dir, &f);
                    (
                        CONFLICT,
                        format!(
                            "conflict, fix the markers in: {}, or give --into-new-worktree DIR. Undo: {undo}",
                            names.join(", ")
                        ),
                    )
                }
                Err(restore::Fail::Mismatch(m)) => {
                    println!("{}", m.json());
                    (CONFLICT, m.message())
                }
                Err(restore::Fail::Error(e)) => (ERROR, e),
            };
            eprintln!("monk restore: {}", restore::escape_controls(&msg));
            ExitCode::from(code)
        }
        Command::Log { task } => match top().and_then(|t| log::log(&t, task.as_deref())) {
            Ok(rows) => {
                rows.iter().for_each(|r| println!("{r}"));
                ExitCode::from(OK)
            }
            Err(e) => {
                eprintln!("monk log: {e}");
                ExitCode::from(ERROR)
            }
        },
        Command::Hook => hook::run(),
        Command::Brief => match top().and_then(|t| brief::brief(&t)) {
            Ok(s) => {
                println!("{s}");
                ExitCode::from(OK)
            }
            Err(e) => {
                eprintln!("monk brief: {e}");
                ExitCode::from(ERROR)
            }
        },
    }
}
