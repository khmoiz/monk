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
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Time limit for the snap (issue #13, item 4).
const LIMIT: Duration = Duration::from_secs(2);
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
    let j = parse(input).ok_or_else(|| fail("-", "-", "bad-json"))?;
    let tool = j.text("tool_name").unwrap_or("-");
    let event = j.text("hook_event_name").unwrap_or("-");
    let err = |kind| fail(tool, event, kind);
    let is_write = WRITE_TOOLS.contains(&tool);
    if !is_write && !SHELL_TOOLS.contains(&tool) {
        return Ok(());
    }
    let inp = j.get("tool_input");
    let cwd = match j.text("cwd") {
        Some(c) => PathBuf::from(c),
        None => std::env::current_dir().map_err(|_| err("no-cwd"))?,
    };
    let target = if is_write {
        let Some(p) = inp.text("file_path").or_else(|| inp.text("path")).or_else(|| inp.text("notebook_path")) else {
            return Ok(());
        };
        cwd.join(p).parent().map(Path::to_path_buf).unwrap_or(cwd)
    } else {
        let cmd = inp.text("command").unwrap_or("");
        if !risky(cmd) {
            return Ok(());
        }
        let dir_arg = inp.text("workdir").map(str::to_string).or_else(|| cd_prefix(cmd));
        match dir_arg {
            Some(d) => cwd.join(d),
            None => cwd,
        }
    };
    // Not in a git work tree: nothing to snap. This is a normal case, so it is not logged.
    let Some(dir) = existing(target) else { return Ok(()) };
    let Some(top) = git_out(&dir, &["rev-parse", "--show-toplevel"]).map(PathBuf::from) else {
        return Ok(());
    };
    *repo = Some(top.clone());
    snap(&top, j.text("session_id")).map_err(err)
}

/// Runs `monk snap` in the repo with a 2 s limit. Its output goes to null: the hook prints nothing.
/// Like a plain snap, it needs gitleaks, and it gives no `--allow-no-scan`.
fn snap(top: &Path, session: Option<&str>) -> Result<(), &'static str> {
    let exe = std::env::current_exe().map_err(|_| "spawn")?;
    let mut c = Command::new(exe);
    c.args(["snap", "--event", "pre-write"]).current_dir(top);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(s) = session {
        c.arg(format!("--session={s}"));
    }
    let mut child = c.spawn().map_err(|_| "spawn")?;
    let pid = child.id();
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return if st.success() { Ok(()) } else { Err("snap-failed") },
            Ok(None) if start.elapsed() < LIMIT => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                cleanup(top, pid);
                return Err("timeout");
            }
            Err(_) => {
                let _ = child.kill();
                cleanup(top, pid);
                return Err("wait");
            }
        }
    }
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
        if base == "git" {
            git = true;
        } else if git && GIT_RISKY.contains(w) {
            return true;
        }
    }
    false
}

fn redirect(cmd: &str) -> bool {
    cmd.match_indices('>').any(|(i, _)| {
        let rest = cmd[i + 1..].trim_start_matches(['>', '|']).trim_start();
        let dup = rest.strip_prefix('&').is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit() || c == '-'));
        !dup && !rest.starts_with("/dev/null")
    })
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

/// The JSON value kinds the hook reads. Arrays and numbers are parsed and skipped.
#[derive(Debug)]
enum Json {
    Null,
    Bool,
    Num,
    Str(String),
    List,
    Obj(Vec<(String, Json)>),
}

static NULL: Json = Json::Null;

impl Json {
    fn get(&self, k: &str) -> &Json {
        match self {
            Json::Obj(v) => v.iter().find(|(n, _)| n == k).map_or(&NULL, |(_, j)| j),
            _ => &NULL,
        }
    }
    fn text(&self, k: &str) -> Option<&str> {
        match self.get(k) {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// Parses one JSON value. A trailing non-space byte makes it fail. The hook is lenient on escapes.
fn parse(s: &str) -> Option<Json> {
    let mut p = P { b: s.as_bytes(), i: 0 };
    let v = p.value()?;
    p.ws();
    (p.i == p.b.len()).then_some(v)
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> Option<()> {
        self.ws();
        (self.b.get(self.i) == Some(&c)).then(|| self.i += 1)
    }
    fn word(&mut self, w: &[u8], v: Json) -> Option<Json> {
        self.b[self.i..].starts_with(w).then(|| {
            self.i += w.len();
            v
        })
    }
    fn value(&mut self) -> Option<Json> {
        self.ws();
        match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut kv = Vec::new();
                if self.eat(b'}').is_none() {
                    loop {
                        let k = self.string()?;
                        self.eat(b':')?;
                        kv.push((k, self.value()?));
                        if self.eat(b',').is_none() {
                            self.eat(b'}')?;
                            break;
                        }
                    }
                }
                Some(Json::Obj(kv))
            }
            b'[' => {
                self.i += 1;
                if self.eat(b']').is_none() {
                    loop {
                        self.value()?;
                        if self.eat(b',').is_none() {
                            self.eat(b']')?;
                            break;
                        }
                    }
                }
                Some(Json::List)
            }
            b'"' => self.string().map(Json::Str),
            b't' => self.word(b"true", Json::Bool),
            b'f' => self.word(b"false", Json::Bool),
            b'n' => self.word(b"null", Json::Null),
            _ => self.number(),
        }
    }
    fn number(&mut self) -> Option<Json> {
        let s = self.i;
        while matches!(self.b.get(self.i), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.i += 1;
        }
        (self.i > s).then_some(Json::Num)
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = self.b.get(self.i..self.i + 4)?;
        self.i += 4;
        u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return Some(out),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let ch = if (0xD800..0xDC00).contains(&hi)
                                && self.b.get(self.i..self.i + 2) == Some(&b"\\u"[..])
                            {
                                self.i += 2;
                                let lo = self.hex4()?;
                                char::from_u32(0x10000 + ((hi - 0xD800) << 10) + lo.saturating_sub(0xDC00))
                            } else {
                                char::from_u32(hi)
                            };
                            out.push(ch.unwrap_or('\u{FFFD}'));
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    // The input is UTF-8. Copy the whole multi-byte character at once.
                    let start = self.i - 1;
                    while matches!(self.b.get(self.i), Some(0x80..=0xBF)) {
                        self.i += 1;
                    }
                    out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
                }
            }
        }
    }
}
