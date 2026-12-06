//! Helpers to run the `git` CLI and to write JSON strings.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The tree of an empty commit. Used as the base when HEAD does not exist yet.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// A `git` command that runs in `dir`.
pub fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir);
    c
}

/// Runs `cmd` with `input` on stdin. Returns stdout, or stderr as the error.
pub fn run_in(mut cmd: Command, input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("cannot start git: {e}"))?;
    if let Some(data) = input {
        // A write error shows as a failed exit below.
        let _ = child.stdin.take().unwrap().write_all(data);
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn run(cmd: Command) -> Result<Vec<u8>, String> {
    run_in(cmd, None)
}

/// Runs `cmd` and returns stdout as one trimmed line.
pub fn line(cmd: Command) -> Result<String, String> {
    run(cmd).map(|o| String::from_utf8_lossy(&o).trim().to_string())
}

/// The commit sha of `rev`, or None when it does not exist.
pub fn rev(dir: &Path, rev: &str) -> Option<String> {
    let mut c = git(dir);
    c.args(["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")]);
    line(c).ok()
}

/// Splits NUL-separated git output into strings.
pub fn split0(out: &[u8]) -> Vec<String> {
    out.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

/// `s` as a JSON string with quotes.
pub fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
