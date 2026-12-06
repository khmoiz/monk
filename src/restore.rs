//! `monk restore`: a 3-way apply of a snapshot (against its parent) onto the current HEAD.
use std::path::{Path, PathBuf};

use crate::git::{git, js, line, rev, run, run_in, sha256_file, split0, EMPTY_TREE};
use crate::snap::git_path;

pub enum Fail {
    /// monk did nothing: a lock file or a dirty tree.
    Refused(String),
    /// The apply stopped with conflict markers in these files.
    Conflict(Vec<String>),
    /// The files were written, but these do not match the sha256 sums of the snapshot.
    Mismatch(Vec<String>),
    Error(String),
}

impl From<String> for Fail {
    fn from(e: String) -> Fail {
        Fail::Error(e)
    }
}

pub struct Done {
    pub sha: String,
    pub dir: PathBuf,
    pub files: Vec<String>,
    /// True only when every written file matched its sha256 sum (raw snapshots only).
    pub verified: bool,
}

/// The sha256 sums of a Monk-Raw snapshot, as (path, hex). None for an older snapshot.
fn raw_sums(top: &Path, sha: &str) -> Result<Option<Vec<(String, String)>>, String> {
    let mut c = git(top);
    c.args(["log", "-1", "--format=%B", sha]);
    let msg = String::from_utf8_lossy(&run(c)?).into_owned();
    if !msg.lines().any(|l| l == "Monk-Raw: 1") {
        return Ok(None);
    }
    let sums = msg
        .lines()
        .filter_map(|l| l.strip_prefix("Monk-Sha256: "))
        .filter_map(|r| r.split_once(' '))
        .map(|(h, p)| (p.to_string(), h.to_string()))
        .collect();
    Ok(Some(sums))
}

/// Writes each snapshot file's blob bytes straight to disk, so no attribute, filter or `apply`
/// conversion (ident, eol) changes them. Only Monk-Raw snapshots pass `sums`. Skips `skip`.
fn write_raw(
    dir: &Path,
    sha: &str,
    sums: Option<&[(String, String)]>,
    files: &[String],
    skip: &[String],
) -> Result<(), String> {
    let Some(sums) = sums else { return Ok(()) };
    for (f, _) in sums {
        if !files.contains(f) || skip.contains(f) {
            continue;
        }
        let mut c = git(dir);
        c.args(["cat-file", "blob", &format!("{sha}:{f}")]);
        let bytes = run(c)?;
        std::fs::write(dir.join(f), bytes).map_err(|e| format!("cannot write {f}: {e}"))?;
    }
    Ok(())
}

pub fn restore(top: &Path, r: &str, into: Option<&Path>, paths: &[String]) -> Result<Done, Fail> {
    // Never delete the lock: a git process may still own it.
    let lock = git_path(top, "index.lock")?;
    if lock.exists() {
        return Err(Fail::Refused(format!(
            "{} exists. A git process runs or was killed. Remove it yourself",
            lock.display()
        )));
    }
    // Only a ref under refs/monk/ is a snapshot. A branch, tag or raw sha would apply any commit.
    let mut c = git(top);
    c.args(["rev-parse", "--verify", "-q", "--symbolic-full-name", r]);
    let full = line(c).unwrap_or_default();
    if !full.starts_with("refs/monk/") {
        if r.starts_with("refs/monk/") {
            return Err(Fail::Error(format!("no snapshot named {r:?}")));
        }
        return Err(Fail::Refused(format!("{r:?} is not a ref under refs/monk/. Give a snapshot ref from monk log")));
    }
    let sha = rev(top, &full).ok_or_else(|| format!("no snapshot named {r:?}"))?;
    let base = rev(top, &format!("{sha}^")).unwrap_or_else(|| EMPTY_TREE.into());
    let sums = raw_sums(top, &sha)?;
    let dir = match into {
        Some(d) => {
            let mut c = git(top);
            c.args(["worktree", "add", "-q", "--detach"]).arg(d).arg("HEAD");
            run(c)?;
            d.to_path_buf()
        }
        None => {
            let mut c = git(top);
            c.args(["-c", "status.renames=false", "status", "--porcelain", "-z", "--untracked-files=all"]);
            let dirty: Vec<String> = split0(&run(c)?).iter().map(|e| e.get(3..).unwrap_or(e).to_string()).collect();
            if !dirty.is_empty() {
                return Err(Fail::Refused(format!(
                    "the tree is dirty: {}. Commit the work, or give --into-new-worktree <dir>",
                    dirty.join(", ")
                )));
            }
            top.to_path_buf()
        }
    };
    let pathspec = |c: &mut std::process::Command| {
        c.arg("--").args(paths);
    };
    let mut c = git(top);
    c.args(["diff", "--name-only", "-z", "--no-renames", &base, &sha]);
    pathspec(&mut c);
    let files = split0(&run(c)?);
    if !files.is_empty() {
        let literal: Vec<String> = files.iter().map(|f| format!(":(literal){f}")).collect();
        // An ignored file on disk that the snapshot changes: refuse before any write.
        let mut c = git(&dir);
        c.args(["ls-files", "-z", "-o", "-i", "--exclude-standard", "--"]).args(&literal);
        let mut clash = Vec::new();
        for f in split0(&run(c)?) {
            let mut c = git(top);
            c.args(["cat-file", "blob", &format!("{sha}:{f}")]);
            if run(c).ok() != std::fs::read(dir.join(&f)).ok() {
                clash.push(f);
            }
        }
        if !clash.is_empty() {
            return Err(Fail::Refused(format!(
                "ignored files on disk differ from the snapshot: {}. Move them, then restore",
                clash.join(", ")
            )));
        }
        let patch = |only: &[String]| {
            let mut c = git(top);
            c.args(["diff", "--binary", "--full-index", "--no-renames", &base, &sha, "--"]).args(only);
            run(c)
        };
        let apply = |p: &[u8], args: &[&str]| {
            let mut c = git(&dir);
            c.arg("apply").args(args).arg("-");
            run_in(c, Some(p))
        };
        // All or nothing: a plain apply that passes --check writes every file or none.
        let all = patch(&literal)?;
        if apply(&all, &["--check"]).is_ok() {
            apply(&all, &[])?;
            write_raw(&dir, &sha, sums.as_deref(), &files, &[])?;
        } else {
            // Only the files that do not apply cleanly get a 3-way merge. Other files stay as they are.
            let bad: Vec<String> = literal
                .iter()
                .filter(|f| patch(std::slice::from_ref(*f)).map_or(true, |p| apply(&p, &["--check"]).is_err()))
                .cloned()
                .collect();
            let e = apply(&patch(&bad)?, &["--3way"]).err().unwrap_or_default();
            let mut c = git(&dir);
            c.args(["diff", "--name-only", "-z", "--diff-filter=U"]);
            let conflicts = split0(&run(c)?);
            // The files that merged cleanly still get their exact bytes. Conflict files keep their markers.
            let touched: Vec<String> =
                files.iter().filter(|f| bad.contains(&format!(":(literal){f}"))).cloned().collect();
            write_raw(&dir, &sha, sums.as_deref(), &touched, &conflicts)?;
            return Err(if conflicts.is_empty() { Fail::Error(e) } else { Fail::Conflict(conflicts) });
        }
        // Like `git stash apply`: the restored changes stay unstaged.
        let mut c = git(&dir);
        c.args(["reset", "-q"]);
        line(c)?;
    }
    // Raw snapshots: every written file must match its sha256 sum. Only then is `verified` true.
    let mut verified = false;
    if let Some(sums) = &sums {
        #[cfg(feature = "test-hooks")]
        {
            // Test hook: change a file after the write, so the check must catch it.
            if let Some(f) = std::env::var_os("MONK_TEST_CHANGE_AFTER_WRITE") {
                let p = dir.join(f);
                let mut data = std::fs::read(&p).unwrap_or_default();
                data.extend_from_slice(b"changed\n");
                let _ = std::fs::write(&p, data);
            }
        }
        let bad: Vec<String> = sums
            .iter()
            .filter(|(f, want)| files.contains(f) && sha256_file(&dir.join(f)).as_deref() != Some(want.as_str()))
            .map(|(f, _)| f.clone())
            .collect();
        if !bad.is_empty() {
            return Err(Fail::Mismatch(bad));
        }
        verified = true;
    }
    Ok(Done { sha, dir, files, verified })
}

pub fn json(d: &Done) -> String {
    let f: Vec<String> = d.files.iter().map(|f| js(f)).collect();
    format!(
        "{{\"sha\":{},\"dir\":{},\"files\":[{}],\"verified\":{}}}",
        js(&d.sha),
        js(&d.dir.to_string_lossy()),
        f.join(","),
        d.verified
    )
}
