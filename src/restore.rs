//! `monk restore`: a 3-way apply of a snapshot (against its parent) onto the current HEAD.
use std::path::{Path, PathBuf};

use crate::git::{git, js, line, rev, run, run_in, split0, EMPTY_TREE};
use crate::snap::git_path;

pub enum Fail {
    /// monk did nothing: a lock file or a dirty tree.
    Refused(String),
    /// The apply stopped with conflict markers in these files.
    Conflict(Vec<String>),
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
    let sha = rev(top, r).ok_or_else(|| format!("no snapshot named {r:?}"))?;
    let base = rev(top, &format!("{sha}^")).unwrap_or_else(|| EMPTY_TREE.into());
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
        let mut c = git(top);
        c.args(["diff", "--binary", "--full-index", "--no-renames", &base, &sha]);
        pathspec(&mut c);
        let patch = run(c)?;
        let mut c = git(&dir);
        c.args(["apply", "--3way", "-"]);
        if let Err(e) = run_in(c, Some(&patch)) {
            let mut c = git(&dir);
            c.args(["diff", "--name-only", "-z", "--diff-filter=U"]);
            let conflicts = split0(&run(c)?);
            return Err(if conflicts.is_empty() { Fail::Error(e) } else { Fail::Conflict(conflicts) });
        }
        // Like `git stash apply`: the restored changes stay unstaged.
        let mut c = git(&dir);
        c.args(["reset", "-q"]);
        line(c)?;
    }
    Ok(Done { sha, dir, files })
}

pub fn json(d: &Done) -> String {
    let f: Vec<String> = d.files.iter().map(|f| js(f)).collect();
    format!("{{\"sha\":{},\"dir\":{},\"files\":[{}]}}", js(&d.sha), js(&d.dir.to_string_lossy()), f.join(","))
}
