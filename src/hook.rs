//! `monk hook`: the pre-tool hook. It reads one JSON object on stdin and snaps the repo before a
//! file write or a risky shell command. It never blocks the tool: it exits 0 and prints nothing on
//! stdout. An error becomes one line in `<git-common-dir>/monk/hook.log`: the tool, the event and the
//! error kind. The command text is never logged, because it can hold secrets.
//!
//! Input shapes (field names from the official docs, checked 2026-12-06):
//! - Hermes `pre_tool_call`, https://hermes-agent.nousresearch.com/docs/user-guide/features/hooks :
//!   `hook_event_name`, `tool_name`, `tool_input`, `session_id`, `cwd`. Write tools `write_file` and
//!   `patch` have `tool_input.path`. The shell tool `terminal` has `tool_input.command`, and maybe
//!   `workdir`. Exit 2 blocks the tool, so this hook never exits 2.
//! - Claude Code `PreToolUse`, https://docs.claude.com/en/docs/claude-code/hooks : `session_id`,
//!   `cwd`, `hook_event_name`, `tool_name` (`Write`, `Edit`, `MultiEdit`, `NotebookEdit`, `Bash`),
//!   `tool_input.file_path` or `tool_input.command`. Exit 2 blocks there too.
//!
//! The repo comes from the target, not from `cwd`. A Hermes subagent's `cwd` is the folder Hermes
//! started in, not the worktree the subagent edits.
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Default time limit for the snap. `MONK_HOOK_TIMEOUT_SECS` can set it from 1 to 120 (issue #21).
const LIMIT_SECS: u64 = 5;
/// The largest limit that `MONK_HOOK_TIMEOUT_SECS` can set.
const LIMIT_CAP: u64 = 120;
/// Stdin cap. A larger payload is read up to the cap, then fails as bad JSON.
const MAX_INPUT: u64 = 64 * 1024 * 1024;
const WRITE_TOOLS: &[&str] = &["write_file", "patch", "Write", "Edit", "MultiEdit", "NotebookEdit"];
const SHELL_TOOLS: &[&str] = &["terminal", "Bash"];
/// Commands that delete, move, copy or overwrite files. Matched on each word, so `rm` in `format` is not a match.
const RISKY: &[&str] = &["rm", "mv", "cp", "tee", "dd", "truncate", "shred", "unlink", "rsync", "install", "ln"];
/// git subcommands that can drop work. Matched after the word `git`.
const GIT_RISKY: &[&str] = &[
    "checkout",
    "restore",
    "reset",
    "clean",
    "switch",
    "rebase",
    "merge",
    "pull",
    "stash",
    "revert",
    "cherry-pick",
    "apply",
    "am",
];

/// The snap time limit: `MONK_HOOK_TIMEOUT_SECS` when it is a whole number from 1 to 120, else 5 s.
fn limit() -> Duration {
    Duration::from_secs(parse_limit(std::env::var("MONK_HOOK_TIMEOUT_SECS").ok().as_deref()))
}

fn parse_limit(v: Option<&str>) -> u64 {
    v.and_then(|s| s.trim().parse::<u64>().ok()).filter(|n| (1..=LIMIT_CAP).contains(n)).unwrap_or(LIMIT_SECS)
}

/// A failure: the tool, the event and an error kind. Only these go to the log.
struct Fail {
    tool: String,
    event: String,
    kind: &'static str,
}

fn fail(tool: &str, event: &str, kind: &'static str) -> Fail {
    Fail { tool: tool.to_string(), event: event.to_string(), kind }
}

/// The `monk hook` entry point. Always exits 0 and never writes stdout.
pub fn run() -> ExitCode {
    // A panic must not print a backtrace or change the exit code. It is logged as kind `panic`.
    panic::set_hook(Box::new(|_| {}));
    let mut input = String::new();
    let mut repo = None;
    let res = match std::io::stdin().take(MAX_INPUT).read_to_string(&mut input) {
        Err(_) => Err(fail("-", "-", "read")),
        Ok(_) => panic::catch_unwind(AssertUnwindSafe(|| process(&input, &mut repo)))
            .unwrap_or_else(|_| Err(fail("-", "-", "panic"))),
    };
    if let Err(f) = res {
        report(&f, repo.as_deref());
    }
    ExitCode::SUCCESS
}

/// Decides, and snaps the repo of the target when the call is a write or a risky command.
/// `repo` is set as soon as the repo is known, so a failure can be logged there.
fn process(input: &str, repo: &mut Option<PathBuf>) -> Result<(), Fail> {
    let j: Value = serde_json::from_str(input).map_err(|_| fail("-", "-", "bad-json"))?;
    let tool = text(&j, "tool_name").unwrap_or("-");
    let event = text(&j, "hook_event_name").unwrap_or("-");
    let err = |kind| fail(tool, event, kind);
    let is_write = WRITE_TOOLS.contains(&tool);
    if !is_write && !SHELL_TOOLS.contains(&tool) {
        return Ok(());
    }
    let inp = j.get("tool_input").unwrap_or(&Value::Null);
    let cwd = match text(&j, "cwd") {
        Some(c) => PathBuf::from(c),
        None => std::env::current_dir().map_err(|_| err("no-cwd"))?,
    };
    let target = if is_write {
        let Some(p) = text(inp, "file_path").or_else(|| text(inp, "path")).or_else(|| text(inp, "notebook_path"))
        else {
            return Ok(());
        };
        cwd.join(p).parent().map(Path::to_path_buf).unwrap_or(cwd)
    } else {
        let cmd = text(inp, "command").unwrap_or("");
        if !risky(cmd) {
            return Ok(());
        }
        // A folder that does not resolve (`cd -`, `cd $X`, a missing dir) falls back to the payload cwd.
        let dir_arg = text(inp, "workdir").map(str::to_string).or_else(|| cd_prefix(cmd));
        match dir_arg.and_then(|d| expand_home(&d)).map(|d| cwd.join(d)).filter(|p| p.is_dir()) {
            Some(p) => p,
            None => cwd,
        }
    };
    // Not in a git work tree: nothing to snap. This is a normal case, so it is not logged.
    let Some(dir) = existing(target) else { return Ok(()) };
    let Some(top) = git_out(&dir, &["rev-parse", "--show-toplevel"]).map(PathBuf::from) else {
        return Ok(());
    };
    *repo = Some(top.clone());
    snap(&top, text(&j, "session_id")).map_err(err)
}

/// Runs `monk snap` in the repo with the time limit. Its output goes to null: the hook prints nothing.
/// Like a plain snap, it needs gitleaks, and it gives no `--allow-no-scan`.
fn snap(top: &Path, session: Option<&str>) -> Result<(), &'static str> {
    let exe = std::env::current_exe().map_err(|_| "spawn")?;
    let mut c = Command::new(exe);
    c.args(["snap", "--event", "pre-write"]).current_dir(top);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(s) = session {
        c.arg(format!("--session={s}"));
    }
    // Unix: the snap leads its own process group, so a stop reaches its gitleaks child too.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    let mut child = c.spawn().map_err(|_| "spawn")?;
    let pid = child.id();
    let start = Instant::now();
    let lim = limit();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return if st.success() { Ok(()) } else { Err("snap-failed") },
            Ok(None) if start.elapsed() < lim => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                stop(&mut child, pid);
                cleanup(top, pid);
                return Err("timeout");
            }
            Err(_) => {
                stop(&mut child, pid);
                cleanup(top, pid);
                return Err("wait");
            }
        }
    }
}

/// Stops the snap and every child it started. The snap leads its own process group (id = its pid),
/// so on Unix the group gets TERM, then KILL after 100 ms. The group id stays valid while the
/// unreaped snap holds it, so the group is signalled before `wait` reaps the snap.
/// Windows: no process group is set here, so only the snap child is killed. A gitleaks child can
/// keep running there. This is a known limit of the time limit on Windows.
fn stop(child: &mut Child, pid: u32) {
    #[cfg(not(unix))]
    let _ = pid;
    #[cfg(unix)]
    {
        let grp = format!("-{pid}");
        for sig in ["-TERM", "-KILL"] {
            let _ = Command::new("kill").args([sig, "--", &grp]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            if sig == "-TERM" {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A killed snap skips its Drop, so its temp index, lock and scan folder stay behind. Remove the
/// ones named with the killed pid (`monk-<pid>-...`): in the git dir and in the temp folder.
fn cleanup(top: &Path, pid: u32) {
    let prefix = format!("monk-{pid}-");
    if let Some(gd) = git_out(top, &["rev-parse", "--git-dir"]) {
        remove_prefixed(&top.join(gd), &prefix);
    }
    remove_prefixed(&std::env::temp_dir(), &prefix);
}

fn remove_prefixed(dir: &Path, prefix: &str) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if !e.file_name().to_string_lossy().starts_with(prefix) {
            continue;
        }
        let p = e.path();
        let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
    }
}

/// True when the shell command may lose or overwrite work. Plain text match, no model call.
/// Redirects count, except a dup such as `2>&1` and `>/dev/null`, so `cargo test 2>&1` is not risky.
pub fn risky(cmd: &str) -> bool {
    if redirect(cmd) {
        return true;
    }
    let words: Vec<&str> =
        cmd.split(|c: char| c.is_whitespace() || ";&|()`$'\"".contains(c)).filter(|w| !w.is_empty()).collect();
    let mut git = false;
    for (i, w) in words.iter().enumerate() {
        let base = w.rsplit('/').next().unwrap_or(w);
        if RISKY.contains(&base) {
            return true;
        }
        if base == "sed" && words[i + 1..].iter().any(|a| a.starts_with("-i")) {
            return true;
        }
        // perl -i, -pi, -ni: an in-place edit. Any flag with an `i` is risky, so the list stays wide.
        if base == "perl" && words[i + 1..].iter().any(|a| a.starts_with('-') && a.contains('i')) {
            return true;
        }
        if base == "find" && words[i + 1..].contains(&"-delete") {
            return true;
        }
        // An inline script can write any file.
        if inline_script(base, &words[i + 1..]) {
            return true;
        }
        if base == "git" {
            git = true;
        } else if git && (GIT_RISKY.contains(w) || *w == "--amend") {
            return true;
        }
    }
    false
}

/// An interpreter that runs code from its arguments. A short flag may be joined with others, so `-Sc`,
/// `-pe` and `-ne` count. Python: `-c`. Node: `-e` or `-p`, or `--eval` and `--print`. Ruby: `-e`.
fn inline_script(base: &str, args: &[&str]) -> bool {
    if base.strip_prefix("python").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.')) {
        return args.iter().any(|a| short_flag(a, "c"));
    }
    match base {
        "node" => args.iter().any(|a| matches!(*a, "--eval" | "--print") || short_flag(a, "ep")),
        "ruby" => args.iter().any(|a| short_flag(a, "e")),
        _ => false,
    }
}

/// True when `arg` is a short-flag cluster (`-c`, `-Sc`) that holds one of `letters`. A long flag is not one.
fn short_flag(arg: &str, letters: &str) -> bool {
    let Some(cluster) = arg.strip_prefix('-') else { return false };
    !cluster.is_empty()
        && cluster.chars().all(|c| c.is_ascii_alphabetic())
        && cluster.chars().any(|c| letters.contains(c))
}

fn redirect(cmd: &str) -> bool {
    cmd.match_indices('>').any(|(i, _)| {
        let rest = cmd[i + 1..].trim_start_matches(['>', '|']).trim_start();
        let dup = rest.strip_prefix('&').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit() || c == '-'));
        !dup && !rest.starts_with("/dev/null")
    })
}

/// Expands `~` and `~/x` from HOME. `-` (the previous dir) is not known, so it gives None.
fn expand_home(d: &str) -> Option<String> {
    if d == "-" {
        return None;
    }
    if d == "~" || d.starts_with("~/") {
        return Some(format!("{}{}", std::env::var("HOME").ok()?, &d[1..]));
    }
    Some(d.to_string())
}

/// A string field of a JSON object, or None.
fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}

/// The dir of a leading `cd <dir> &&` (or `;`), if the command starts with one.
fn cd_prefix(cmd: &str) -> Option<String> {
    let rest = cmd.trim_start().strip_prefix("cd ")?.trim_start();
    let (dir, after) = match rest.chars().next()? {
        q @ ('"' | '\'') => {
            let end = rest[1..].find(q)? + 1;
            (&rest[1..end], &rest[end + 1..])
        }
        _ => {
            let end = rest.find(|c: char| c.is_whitespace() || c == ';' || c == '&').unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        }
    };
    let after = after.trim_start();
    (after.starts_with("&&") || after.starts_with(';')).then(|| dir.to_string())
}

/// The target dir, or its nearest existing parent (a new file may sit in a new folder).
fn existing(mut d: PathBuf) -> Option<PathBuf> {
    loop {
        if d.is_dir() {
            return Some(d);
        }
        if !d.pop() {
            return None;
        }
    }
}

/// Runs `git` in `dir` and returns trimmed stdout, or None on any failure.
fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("git").arg("-C").arg(dir).args(args).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// One log line: time, tool, event, kind. The file is `<git-common-dir>/monk/hook.log`. With no repo,
/// the line goes to stderr, which the host does not read as a decision.
fn report(f: &Fail, repo: Option<&Path>) {
    // A timeout also prints one line on stderr, which the host shows to the user. Exit stays 0.
    if f.kind == "timeout" {
        eprintln!("monk: snap timed out, nothing saved");
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{secs} tool={} event={} error={}", clean(&f.tool), clean(&f.event), f.kind);
    let dir = repo.and_then(|top| git_out(top, &["rev-parse", "--git-common-dir"]).map(|c| top.join(c).join("monk")));
    let wrote = dir.and_then(|d| {
        fs::create_dir_all(&d).ok()?;
        let mut file = OpenOptions::new().create(true).append(true).open(d.join("hook.log")).ok()?;
        writeln!(file, "{line}").ok()
    });
    if wrote.is_none() {
        eprintln!("monk hook: {line}");
    }
}

/// Keeps short safe words only, so a value from the payload cannot break the one-line log.
fn clean(s: &str) -> String {
    let v: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(40).collect();
    if v.is_empty() {
        "-".to_string()
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_limit, risky, LIMIT_SECS};

    #[test]
    fn joined_inline_flags_are_risky() {
        for cmd in [
            "node -pe 'require(\"fs\").writeFileSync(\"a\",\"b\")'",
            "node -e 'x'",
            "python3 -Sc 'open(\"a\",\"w\")'",
            "python3 -c 'x'",
            "/usr/bin/python3.12 -c 'x'",
            "ruby -ne 'print'",
        ] {
            assert!(risky(cmd), "{cmd}");
        }
        for cmd in ["node script.js", "python3 -m pytest", "ruby script.rb", "node --inspect app.js"] {
            assert!(!risky(cmd), "{cmd}");
        }
    }

    #[test]
    fn timeout_variable_takes_a_whole_number_from_1_to_120() {
        assert_eq!(parse_limit(None), LIMIT_SECS);
        assert_eq!(LIMIT_SECS, 5);
        assert_eq!(parse_limit(Some("1")), 1);
        assert_eq!(parse_limit(Some(" 120 ")), 120);
        for bad in ["0", "121", "-3", "2.5", "abc", ""] {
            assert_eq!(parse_limit(Some(bad)), LIMIT_SECS, "{bad:?}");
        }
    }
}
