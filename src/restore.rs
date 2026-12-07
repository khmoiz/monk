//! `monk restore`: a 3-way apply of a snapshot (against its parent) onto the current HEAD.
use std::path::{Path, PathBuf};

use crate::git::{git, js, line, rev, run, run_in, sha256_file, split0, EMPTY_TREE};
use crate::snap::{changed_paths, git_path};

/// Escapes control and bidi characters as text, so a path or a git line cannot change the terminal.
pub fn escape_controls(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        let bidi =
            matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        match c {
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            _ if c.is_control() || bidi => {
                let n = c as u32;
                if n < 0x100 {
                    o.push_str(&format!("\\x{n:02x}"));
                } else {
                    o.push_str(&format!("\\u{{{n:x}}}"));
                }
            }
            _ => o.push(c),
        }
    }
    o
}

/// One item in a message: escaped, then capped at 200 characters with `…` when cut.
pub fn show(s: &str) -> String {
    const MAX: usize = 200;
    let e = escape_controls(s);
    if e.chars().count() > MAX {
        format!("{}…", e.chars().take(MAX).collect::<String>())
    } else {
        e
    }
}

/// The git command that drops the conflict and puts the files back to HEAD. Quoted for a shell.
pub fn undo(dir: &Path, files: &[String]) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let names: Vec<String> = files.iter().map(|f| q(f)).collect();
    format!("git -C {} restore --source=HEAD --staged --worktree -- {}", q(&dir.display().to_string()), names.join(" "))
}

pub enum Fail {
    /// monk did nothing: a lock file or a dirty tree.
    Refused(String),
    /// The apply stopped with conflict markers in these files. The second field is git's own
    /// output: printed only with `--verbose`. The third field is the tree the files are in.
    Conflict(Vec<String>, String, PathBuf),
    /// The files were written, but some do not match the sha256 sums of the snapshot.
    Mismatch(Mismatch),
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
    /// Written regular files that have no Monk-Sha256 line.
    pub unchecked: Vec<String>,
    /// True only when every written regular file had a sum and matched it.
    pub verified: bool,
}

pub struct Mismatch {
    pub sha: String,
    pub dir: PathBuf,
    /// Every file that restore wrote.
    pub written: Vec<String>,
    /// The written files whose bytes differ from the snapshot sums.
    pub bad: Vec<String>,
}

impl Mismatch {
    pub fn json(&self) -> String {
        let w: Vec<String> = self.written.iter().map(|f| js(f)).collect();
        let b: Vec<String> = self.bad.iter().map(|f| js(f)).collect();
        format!(
            "{{\"sha\":{},\"dir\":{},\"files\":[{}],\"verified\":false,\"mismatch\":[{}]}}",
            js(&self.sha),
            js(&self.dir.to_string_lossy()),
            w.join(","),
            b.join(",")
        )
    }

    pub fn message(&self) -> String {
        format!(
            "written bytes differ from the snapshot sha256 for: {}. Written files: {}. They stay in the tree as changes. Run git checkout -- <paths>, then run monk restore again",
            self.bad.iter().map(|f| show(f)).collect::<Vec<_>>().join(", "),
            self.written.iter().map(|f| show(f)).collect::<Vec<_>>().join(", ")
        )
    }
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

/// The mode of `path` in the snapshot tree, or None when it is not there.
fn snapshot_mode(top: &Path, sha: &str, path: &str) -> Result<Option<String>, String> {
    let mut c = git(top);
    c.args(["ls-tree", "-z", sha, "--", path]);
    let out = run(c)?;
    Ok(split0(&out).first().and_then(|e| e.split(' ').next()).map(str::to_string))
}

/// Writes `bytes` to `dir/rel`. Refuses any path that could leave the tree.
/// Never writes through a link: each parent is checked with symlink_metadata, a link at the
/// target is removed first, and a new file is created with O_EXCL (create_new), which never
/// follows a link. A plain file is opened for write with the same symlink_metadata check just before.
/// A check and its open are two calls, so a process that swaps a parent in between can still race.
fn safe_write(dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
    let refused = |why: &str| format!("refusing to write {rel:?}: {why}");
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') || rel.starts_with('/') {
        return Err(refused("not a relative path inside the tree"));
    }
    let comps: Vec<&str> = rel.split('/').collect();
    if comps.iter().any(|c| c.is_empty() || *c == "." || *c == ".." || c.eq_ignore_ascii_case(".git")) {
        return Err(refused("unsafe path component"));
    }
    let mut cur = dir.to_path_buf();
    for c in &comps[..comps.len() - 1] {
        cur.push(c);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(refused("a parent folder is a link")),
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(refused("a parent is not a folder")),
            Err(_) => std::fs::create_dir(&cur).map_err(|e| refused(&e.to_string()))?,
        }
    }
    let target = dir.join(rel);
    let mut open = std::fs::OpenOptions::new();
    match std::fs::symlink_metadata(&target) {
        Ok(m) if m.file_type().is_symlink() => {
            // Remove the link itself, then create the file. The link is never opened.
            std::fs::remove_file(&target).map_err(|e| refused(&e.to_string()))?;
            open.write(true).create_new(true);
        }
        Ok(m) if m.is_file() => {
            open.write(true).truncate(true);
        }
        Ok(_) => return Err(refused("a folder is in the way")),
        Err(_) => {
            open.write(true).create_new(true);
        }
    }
    use std::io::Write;
    let mut f = open.open(&target).map_err(|e| refused(&e.to_string()))?;
    f.write_all(bytes).map_err(|e| refused(&e.to_string()))
}

/// Writes the stored bytes of each file in `applied` that git apply wrote and that is a regular
/// file in the snapshot. A snapshot link is never written here. Only Monk-Raw snapshots pass `sums`.
fn write_raw(dir: &Path, sha: &str, sums: Option<&[(String, String)]>, applied: &[String]) -> Result<(), String> {
    let Some(sums) = sums else { return Ok(()) };
    for (f, _) in sums {
        if !applied.contains(f) {
            continue;
        }
        match snapshot_mode(dir, sha, f)?.as_deref() {
            Some("100644") | Some("100755") => {}
            _ => continue,
        }
        let mut c = git(dir);
        c.args(["cat-file", "blob", &format!("{sha}:{f}")]);
        let bytes = run(c)?;
        safe_write(dir, f, &bytes)?;
    }
    Ok(())
}

/// The paths that `git apply` would write for this patch (its own parse, no write).
fn apply_paths(dir: &Path, patch: &[u8]) -> Result<Vec<String>, String> {
    // -z: no quoting of names. A record is "added\tdeleted\tpath". A rename has an empty path
    // and the old and new names as the next two fields.
    let mut c = git(dir);
    c.args(["apply", "--numstat", "-z", "-"]);
    let out = run_in(c, Some(patch))?;
    let fields: Vec<String> = out.split(|b| *b == 0).map(|f| String::from_utf8_lossy(f).into_owned()).collect();
    let mut paths = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let rec = &fields[i];
        i += 1;
        if rec.is_empty() {
            continue;
        }
        match rec.splitn(3, '\t').nth(2) {
            Some(p) if !p.is_empty() => paths.push(p.to_string()),
            _ => {
                for _ in 0..2 {
                    if let Some(f) = fields.get(i) {
                        paths.push(f.clone());
                    }
                    i += 1;
                }
            }
        }
    }
    Ok(paths)
}

/// Why a snapshot kept no staged state, from its `Monk-Skipped: <path> (<why> (staged))` trailer.
/// None when the snapshot recorded no such reason.
fn index_skip_reason(top: &Path, sha: &str) -> Result<Option<String>, String> {
    let mut c = git(top);
    c.args(["log", "-1", "--format=%B", sha]);
    let msg = String::from_utf8_lossy(&run(c)?).into_owned();
    Ok(msg
        .lines()
        .filter_map(|l| l.strip_prefix("Monk-Skipped: "))
        .find_map(|r| r.strip_suffix("(staged))")?.trim_end().rsplit_once(" (").map(|(_, why)| why.to_string())))
}

/// `restore --index`: the snapshot's staged changes (the diff from its first parent to its index
/// commit, the second parent) applied to the current index with `git apply --cached --3way`.
/// The apply runs on a copy of the index. The real index is replaced only when the apply succeeds
/// with no unmerged entries. Otherwise nothing changes. The working tree is never written.
fn restore_index(top: &Path, sha: &str, paths: &[String]) -> Result<Done, Fail> {
    let Some(idx) = rev(top, &format!("{sha}^2")) else {
        let msg = match index_skip_reason(top, sha)? {
            Some(why) => {
                format!("{sha} has no staged state. index: skipped, reason: {}. Nothing to restore", show(&why))
            }
            None => format!("{sha} has no staged state (no second parent). Nothing to restore"),
        };
        return Err(Fail::Refused(msg));
    };
    let base = rev(top, &format!("{sha}^1")).ok_or_else(|| Fail::Error(format!("{sha} has no first parent")))?;
    // Every blob of the staged tree must exist before any write. A missing blob is an error (exit 1).
    let mut c = git(top);
    c.args(["ls-tree", "-r", "-z", &idx]);
    let entries = split0(&run(c)?);
    let mut shas = String::new();
    for e in &entries {
        if let Some((meta, _)) = e.split_once('\t') {
            let f: Vec<&str> = meta.split(' ').collect();
            if f.len() == 3 && f[1] == "blob" {
                shas += f[2];
                shas.push('\n');
            }
        }
    }
    let mut c = git(top);
    c.args(["cat-file", "--batch-check"]);
    let checked = String::from_utf8_lossy(&run_in(c, Some(shas.as_bytes()))?).into_owned();
    if checked.lines().any(|l| l.ends_with(" missing")) {
        return Err(Fail::Error(format!(
            "the staged tree of {sha} has a missing blob. Nothing was restored: {}",
            checked.lines().find(|l| l.ends_with(" missing")).unwrap_or("")
        )));
    }
    let mut c = git(top);
    c.args(["diff", "--binary", "--full-index", "--no-renames", &base, &idx, "--"]);
    c.args(paths.iter().map(|p| format!(":(literal){p}")));
    let patch = run(c)?;
    if patch.is_empty() {
        return Ok(Done {
            sha: sha.to_string(),
            dir: top.to_path_buf(),
            files: vec![],
            unchecked: vec![],
            verified: false,
        });
    }
    let files = apply_paths(top, &patch)?;
    // The copy of the index: git apply works on it, and the real index file stays as it is.
    let real = git_path(top, "index")?;
    let tmp = git_path(top, &format!("monk-restore-index.{}", std::process::id()))?;
    std::fs::copy(&real, &tmp).map_err(|e| format!("cannot copy the index: {e}"))?;
    let outcome = (|| -> Result<(), String> {
        let mut c = git(top);
        c.env("GIT_INDEX_FILE", &tmp).args(["apply", "--cached", "--3way", "-"]);
        run_in(c, Some(&patch))
            .map_err(|e| format!("git apply --cached --3way failed. The index is unchanged: {e}"))?;
        let mut c = git(top);
        c.env("GIT_INDEX_FILE", &tmp).args(["ls-files", "-u", "-z"]);
        if !run(c)?.is_empty() {
            return Err("the apply left unmerged entries. The index is unchanged".into());
        }
        std::fs::rename(&tmp, &real).map_err(|e| format!("cannot replace the index: {e}"))
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    outcome?;
    Ok(Done { sha: sha.to_string(), dir: top.to_path_buf(), files, unchecked: vec![], verified: false })
}

pub fn restore(top: &Path, r: &str, into: Option<&Path>, index: bool, paths: &[String]) -> Result<Done, Fail> {
    // Never delete the lock: a git process may still own it.
    let lock = git_path(top, "index.lock")?;
    if lock.exists() {
        return Err(Fail::Refused(format!(
            "{} exists. A git process runs or was killed. Remove it yourself",
            show(&lock.display().to_string())
        )));
    }
    // Only a ref under refs/monk/ is a snapshot. A branch, tag or raw sha would apply any commit.
    let mut c = git(top);
    c.args(["rev-parse", "--verify", "-q", "--symbolic-full-name", r]);
    let full = line(c).unwrap_or_default();
    if !full.starts_with("refs/monk/") {
        if r.starts_with("refs/monk/") {
            return Err(Fail::Error(format!("no snapshot named {}", show(r))));
        }
        return Err(Fail::Refused(format!(
            "{} is not a ref under refs/monk/. Give a snapshot ref from monk log",
            show(r)
        )));
    }
    let sha = rev(top, &full).ok_or_else(|| format!("no snapshot named {}", show(r)))?;
    // All or nothing: every path must match a file in the snapshot, or in its parent (a deleted file).
    // Checked here, before any write. Any miss exits 1 and names every unmatched path.
    if !paths.is_empty() {
        let base = rev(top, &format!("{sha}^1")).unwrap_or_else(|| EMPTY_TREE.into());
        let mut unmatched = Vec::new();
        for p in paths {
            let mut found = false;
            for tree in [sha.as_str(), base.as_str()] {
                let mut c = git(top);
                c.args(["ls-tree", "-r", "-z", "--name-only", tree, "--", p]);
                found |= !run(c)?.is_empty();
            }
            if !found {
                unmatched.push(show(p));
            }
        }
        if !unmatched.is_empty() {
            return Err(Fail::Error(format!(
                "no file in {} matches: {}. Nothing was restored",
                show(r),
                unmatched.join(", ")
            )));
        }
    }
    if index {
        if into.is_some() {
            return Err(Fail::Refused("--index cannot be combined with --into-new-worktree".into()));
        }
        return restore_index(top, &sha, paths);
    }
    let base = rev(top, &format!("{sha}^1")).unwrap_or_else(|| EMPTY_TREE.into());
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
                // A conflict left by an earlier restore: name the undo, never say to commit the markers.
                let mut c = git(top);
                c.args(["diff", "--name-only", "-z", "--diff-filter=U"]);
                let unmerged = split0(&run(c)?);
                if !unmerged.is_empty() {
                    return Err(Fail::Refused(format!(
                        "the tree has a conflict in: {}. Undo: {}",
                        unmerged.iter().map(|f| show(f)).collect::<Vec<_>>().join(", "),
                        undo(top, &unmerged)
                    )));
                }
                return Err(Fail::Refused(format!(
                    "the tree is dirty: {}. Commit the work, or give --into-new-worktree <dir>",
                    dirty.iter().map(|f| show(f)).collect::<Vec<_>>().join(", ")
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
                clash.iter().map(|f| show(f)).collect::<Vec<_>>().join(", ")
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
            // Raw bytes only after git apply succeeded, and only for the paths it wrote.
            write_raw(&dir, &sha, sums.as_deref(), &apply_paths(&dir, &all)?)?;
        } else {
            // Only the files that do not apply cleanly get a 3-way merge. Other files stay as they are.
            // No raw write here: a refused patch writes nothing of ours.
            let bad: Vec<String> = literal
                .iter()
                .filter(|f| patch(std::slice::from_ref(*f)).map_or(true, |p| apply(&p, &["--check"]).is_err()))
                .cloned()
                .collect();
            let e = apply(&patch(&bad)?, &["--3way"]).err().unwrap_or_default();
            let mut c = git(&dir);
            c.args(["diff", "--name-only", "-z", "--diff-filter=U"]);
            let conflicts = split0(&run(c)?);
            return Err(if conflicts.is_empty() {
                Fail::Error(e)
            } else {
                Fail::Conflict(conflicts, e, dir.to_path_buf())
            });
        }
        // Like `git stash apply`: the restored changes stay unstaged.
        let mut c = git(&dir);
        c.args(["reset", "-q"]);
        line(c)?;
    }
    // Raw snapshots: each written regular file needs a sum, and the sum must match.
    let mut verified = false;
    let mut unchecked = Vec::new();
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
        let mut bad = Vec::new();
        for f in &files {
            let is_file = std::fs::symlink_metadata(dir.join(f)).map(|m| m.is_file()).unwrap_or(false);
            if !is_file {
                continue;
            }
            match sums.iter().find(|(p, _)| p == f) {
                None => unchecked.push(f.clone()),
                Some((_, want)) => {
                    if sha256_file(&dir.join(f)).as_deref() != Some(want.as_str()) {
                        bad.push(f.clone());
                    }
                }
            }
        }
        if !bad.is_empty() {
            return Err(Fail::Mismatch(Mismatch { sha, dir, written: files, bad }));
        }
        verified = unchecked.is_empty();
    }
    // The same count rule as snap: changed paths, a rename once.
    let counted = changed_paths(top, &base, &sha, paths)?;
    Ok(Done { sha, dir, files: counted, unchecked, verified })
}

pub fn json(d: &Done) -> String {
    let f: Vec<String> = d.files.iter().map(|f| js(f)).collect();
    let u: Vec<String> = d.unchecked.iter().map(|f| js(f)).collect();
    format!(
        "{{\"sha\":{},\"dir\":{},\"files\":[{}],\"unchecked\":[{}],\"verified\":{}}}",
        js(&d.sha),
        js(&d.dir.to_string_lossy()),
        f.join(","),
        u.join(","),
        d.verified
    )
}
