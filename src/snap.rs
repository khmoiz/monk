//! `monk snap`: save the working tree as a commit under `refs/monk/<task>/<n>`.
//! HEAD, the branch, the index and the tree do not change.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::git::{git, js, line, rev, run, run_in, split0, EMPTY_TREE};

/// Max bytes of new file content in one snapshot.
pub const CAP: u64 = 20 * 1024 * 1024;

pub struct Opts {
    pub task: Option<String>,
    pub session: Option<String>,
    pub next: Option<String>,
    pub event: String,
    pub allow_no_scan: bool,
}

pub struct Snap {
    pub r#ref: String,
    pub sha: String,
    pub files: usize,
    pub skipped: Vec<(String, &'static str)>,
    pub git_state: String,
}

/// Keeps `[A-Za-z0-9_-]` and writes each other byte as `%XX`.
/// So `a/1` becomes `a%2F1` and cannot collide with task `a`, ref `n` 1.
pub fn encode_task(t: &str) -> String {
    t.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The temporary index and scan folder. Drop removes both.
struct Tmp {
    index: PathBuf,
    dir: PathBuf,
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.index);
        let _ = fs::remove_file(self.index.with_extension("lock"));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub fn git_path(top: &Path, name: &str) -> Result<PathBuf, String> {
    let mut c = git(top);
    c.args(["rev-parse", "--git-path", name]);
    Ok(top.join(line(c)?))
}

/// `clean`, `merge`, `rebase`, `cherry-pick` or `detached`.
fn git_state(top: &Path) -> Result<&'static str, String> {
    for (file, state) in [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
    ] {
        if git_path(top, file)?.exists() {
            return Ok(state);
        }
    }
    let mut c = git(top);
    c.args(["symbolic-ref", "-q", "HEAD"]);
    Ok(if run(c).is_ok() { "clean" } else { "detached" })
}

/// The branch name, also during a rebase. Else `detached`.
fn default_task(top: &Path) -> String {
    let mut c = git(top);
    c.args(["symbolic-ref", "-q", "--short", "HEAD"]);
    if let Ok(b) = line(c) {
        return b;
    }
    for d in ["rebase-merge", "rebase-apply"] {
        if let Ok(p) = git_path(top, &format!("{d}/head-name")) {
            if let Ok(s) = fs::read_to_string(p) {
                return s.trim().trim_start_matches("refs/heads/").to_string();
            }
        }
    }
    "detached".into()
}

/// The gitleaks program. Only a `test-hooks` build reads `MONK_GITLEAKS`, so a release build always runs `gitleaks`.
fn gitleaks() -> Command {
    #[cfg(feature = "test-hooks")]
    if let Some(p) = std::env::var_os("MONK_GITLEAKS") {
        return Command::new(p);
    }
    Command::new("gitleaks")
}

/// Files with a gitleaks finding, relative to `dir`. None when gitleaks is not installed.
fn scan(dir: &Path, tmp: &Path) -> Result<Option<BTreeSet<String>>, String> {
    if gitleaks().arg("version").output().is_err() {
        return Ok(None);
    }
    let tpl = tmp.join("report.tmpl");
    let report = tmp.join("report.txt");
    fs::write(&tpl, "{{range .}}{{.File}}\n{{end}}").map_err(|e| e.to_string())?;
    let mut c = gitleaks();
    c.arg("dir").arg(dir).args(["--no-banner", "--redact", "--exit-code", "0"]);
    c.args(["-f", "template", "--report-template"]).arg(&tpl).arg("-r").arg(&report);
    run(c).map_err(|e| format!("gitleaks failed: {e}"))?;
    let text = fs::read_to_string(&report).map_err(|e| e.to_string())?;
    let root = dir.to_string_lossy().replace('\\', "/");
    Ok(Some(
        text.lines()
            .map(|l| {
                let l = l.replace('\\', "/");
                let l = l.strip_prefix(&root).unwrap_or(&l);
                l.trim_start_matches("./").trim_start_matches('/').to_string()
            })
            .filter(|l| !l.is_empty())
            .collect(),
    ))
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

pub fn snap(top: &Path, o: &Opts) -> Result<Snap, String> {
    let head = rev(top, "HEAD");
    let state = git_state(top)?;
    let task = o.task.clone().unwrap_or_else(|| default_task(top));
    if task.is_empty() {
        return Err("the task id is empty".into());
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let id = format!("monk-{}-{nanos}", std::process::id());
    let tmp = Tmp { index: git_path(top, &format!("{id}.index"))?, dir: std::env::temp_dir().join(id) };
    let files_dir = tmp.dir.join("f");
    fs::create_dir_all(&files_dir).map_err(|e| e.to_string())?;
    let real = git_path(top, "index")?;
    if real.exists() {
        fs::copy(&real, &tmp.index).map_err(|e| format!("cannot copy the index: {e}"))?;
        // Keep the mtime. git reads an entry by content only when the index is not newer than the file
        // ("racy git"). A copy with a new mtime makes git trust the stat data and miss a same-size edit.
        let mtime = fs::metadata(&real).and_then(|m| m.modified()).map_err(|e| e.to_string())?;
        let f = fs::File::options().write(true).open(&tmp.index).map_err(|e| e.to_string())?;
        f.set_modified(mtime).map_err(|e| format!("cannot set the index mtime: {e}"))?;
    }
    let g = |args: &[&str], input: Option<&[u8]>| {
        let mut c = git(top);
        c.env("GIT_INDEX_FILE", &tmp.index).args(args);
        run_in(c, input)
    };
    g(&["add", "-A", "--", "."], None)?;
    let base = head.as_deref().unwrap_or(EMPTY_TREE);
    let diff = ["diff", "--cached", "--name-only", "-z", "--no-renames"];
    let names = g(&[&diff[..], &["--diff-filter=d", base]].concat(), None)?;
    let files = split0(&names);

    // A name with a control character can break the one-path-per-line scan report. Leave it out.
    let (bad, safe): (Vec<String>, Vec<String>) = files.iter().cloned().partition(|f| f.chars().any(char::is_control));
    let mut skipped: Vec<(String, &'static str)> = bad.into_iter().map(|f| (f, "unsafe name")).collect();

    // The exact bytes in the temporary index go to a folder, for the size cap and the scan.
    if !safe.is_empty() {
        let prefix = format!("--prefix={}/", files_dir.to_string_lossy());
        let list: Vec<u8> = safe.iter().flat_map(|f| f.bytes().chain([0])).collect();
        g(&["checkout-index", "-z", "--stdin", &prefix], Some(&list))?;
        let mut sized: Vec<(u64, &String)> =
            safe.iter().map(|f| (fs::symlink_metadata(files_dir.join(f)).map(|m| m.len()).unwrap_or(0), f)).collect();
        sized.sort();
        let mut total = 0;
        for (len, f) in sized {
            total += len;
            if total > CAP {
                skipped.push((f.clone(), "size"));
                fs::remove_file(files_dir.join(f)).map_err(|e| e.to_string())?;
            }
        }
        match scan(&files_dir, &tmp.dir)? {
            Some(found) => {
                // Fail closed: a finding that names no file here could hide a secret.
                if let Some(f) = found.iter().find(|f| !safe.contains(f)) {
                    return Err(format!("a gitleaks finding matches no file: {f:?}. No snapshot made"));
                }
                for f in safe.iter().filter(|f| found.contains(*f)) {
                    skipped.push((f.clone(), "secret"));
                }
            }
            None if o.allow_no_scan => {}
            None => return Err("gitleaks is not installed. Install it, or give --allow-no-scan".into()),
        }
    }
    if !skipped.is_empty() {
        let specs: Vec<String> = skipped.iter().map(|(f, _)| format!(":(literal){f}")).collect();
        let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
        match &head {
            Some(h) => g(&[&["reset", "-q", h.as_str(), "--"][..], &specs].concat(), None)?,
            None => g(&[&["rm", "--cached", "-q", "--ignore-unmatch", "--"][..], &specs].concat(), None)?,
        };
    }
    let tree = String::from_utf8_lossy(&g(&["write-tree"], None)?).trim().to_string();

    let mut msg = format!(
        "monk snap {}\n\nMonk-Task: {}\nMonk-Event: {}\n",
        one_line(&task),
        one_line(&task),
        one_line(&o.event)
    );
    if let Some(s) = &o.session {
        msg += &format!("Monk-Session: {}\n", one_line(s));
    }
    if let Some(n) = &o.next {
        msg += &format!("Monk-Next: {}\n", one_line(n));
    }
    msg += &format!("Monk-Git-State: {state}\n");
    for (f, why) in &skipped {
        msg += &format!("Monk-Skipped: {} ({why})\n", one_line(f));
    }
    let mut c = git(top);
    c.args(["commit-tree", &tree, "-F", "-"]);
    if let Some(h) = &head {
        c.args(["-p", h]);
    }
    // A fixed identity: snapshots are local refs, and CI machines often have no user.name.
    for (k, v) in [("NAME", "monk"), ("EMAIL", "monk@localhost")] {
        c.env(format!("GIT_AUTHOR_{k}"), v).env(format!("GIT_COMMITTER_{k}"), v);
    }
    let sha = String::from_utf8_lossy(&run_in(c, Some(msg.as_bytes()))?).trim().to_string();

    // Create-only: update-ref with an empty old value fails when the ref exists. Then try the next n.
    let prefix = format!("refs/monk/{}/", encode_task(&task));
    let mut c = git(top);
    c.args(["for-each-ref", "--format=%(refname)", &prefix]);
    let list = line(c)?;
    let first = list.lines().filter_map(|r| r.strip_prefix(&prefix)?.parse::<u64>().ok()).max().map_or(1, |m| m + 1);
    let mut err = String::new();
    for n in (first..).take(100) {
        let r = format!("{prefix}{n}");
        let mut c = git(top);
        c.args(["update-ref", &r, &sha, ""]);
        match run(c) {
            Ok(_) => {
                return Ok(Snap {
                    r#ref: r,
                    sha,
                    files: files.len() - skipped.len(),
                    skipped,
                    git_state: state.into(),
                });
            }
            Err(e) => err = e,
        }
    }
    Err(format!("cannot create a ref under {prefix}: {err}"))
}

pub fn json(s: &Snap) -> String {
    let sk: Vec<String> =
        s.skipped.iter().map(|(f, why)| format!("{{\"path\":{},\"reason\":{}}}", js(f), js(why))).collect();
    format!(
        "{{\"ref\":{},\"sha\":{},\"files\":{},\"skipped\":[{}],\"git_state\":{}}}",
        js(&s.r#ref),
        js(&s.sha),
        s.files,
        sk.join(","),
        js(&s.git_state)
    )
}

pub fn plain(s: &Snap) -> String {
    let mut o = format!("{} {} ({} files, git state {})", s.r#ref, &s.sha[..12], s.files, s.git_state);
    for (f, why) in &s.skipped {
        o += &format!("\nskipped ({why}): {f}");
    }
    o
}
