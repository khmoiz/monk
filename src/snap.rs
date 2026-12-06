//! `monk snap`: save the working tree as a commit under `refs/monk/<task>/<n>`.
//! HEAD, the branch, the index and the tree do not change.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::git::{git, js, line, rev, run, run_in, sha256_hex, split0, EMPTY_TREE};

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
    /// `stored`, `skipped` (with `index_reason`) or `none` (no HEAD, or the index could not be read).
    pub index: &'static str,
    pub index_reason: Option<&'static str>,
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

/// `none`, `merge`, `rebase`, `cherry-pick` or `detached`. `none` means no operation is in progress,
/// not that the tree has no changes.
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
    Ok(if run(c).is_ok() { "none" } else { "detached" })
}

/// The one file count rule, used by snap and restore: the changed paths from `base` to `to`
/// (a commit or a tree), limited to `paths`. Deletes count. A rename counts once, as its new path.
pub fn changed_paths(dir: &Path, base: &str, to: &str, paths: &[String]) -> Result<Vec<String>, String> {
    let mut c = git(dir);
    c.args(["diff", "--name-only", "-z", "-M", base, to, "--"]).args(paths);
    Ok(split0(&run(c)?))
}

/// The tree sha of a snapshot or ref. None when it does not exist.
pub fn tree_of(top: &Path, r: &str) -> Option<String> {
    let mut c = git(top);
    c.args(["rev-parse", "-q", "--verify", &format!("{r}^{{tree}}")]);
    line(c).ok()
}

/// The real index as a tree, written from a copy of the index, so the real index bytes never change.
/// The paths in `drop` are removed from the copy first. None when the index cannot be written (for
/// example, during a conflicted merge).
fn index_tree(top: &Path, dir: &Path, drop: &[String]) -> Option<String> {
    let copy = dir.join("index.copy");
    fs::copy(git_path(top, "index").ok()?, &copy).ok()?;
    if !drop.is_empty() {
        let mut c = git(top);
        c.env("GIT_INDEX_FILE", &copy).args(["update-index", "-z", "--force-remove", "--stdin"]);
        let input: Vec<u8> = drop.iter().flat_map(|f| f.bytes().chain([0])).collect();
        run_in(c, Some(&input)).ok()?;
    }
    let mut c = git(top);
    c.env("GIT_INDEX_FILE", &copy).arg("write-tree");
    line(c).ok()
}

/// Writes a commit with a fixed identity: snapshots are local refs, and CI machines often have no user.name.
fn commit_tree(top: &Path, tree: &str, parents: &[&str], msg: &str) -> Result<String, String> {
    let mut c = git(top);
    c.args(["commit-tree", tree, "-F", "-"]);
    for p in parents {
        c.args(["-p", p]);
    }
    for (k, v) in [("NAME", "monk"), ("EMAIL", "monk@localhost")] {
        c.env(format!("GIT_AUTHOR_{k}"), v).env(format!("GIT_COMMITTER_{k}"), v);
    }
    Ok(String::from_utf8_lossy(&run_in(c, Some(msg.as_bytes()))?).trim().to_string())
}

/// The bytes that a snapshot would store for a working file: a symlink's target text, or a regular file's
/// content. None for anything else, or when the file is missing.
fn working_bytes(p: &Path) -> Option<Vec<u8>> {
    let m = fs::symlink_metadata(p).ok()?;
    if m.file_type().is_symlink() {
        Some(fs::read_link(p).ok()?.to_string_lossy().into_owned().into_bytes())
    } else if m.is_file() {
        fs::read(p).ok()
    } else {
        None
    }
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

/// The clean-blob cache: `<git-common-dir>/monk/scanned`. Line 1 is the fingerprint. Each later line is
/// one blob id that a clean scan recorded. The file is append-only and capped (see `append_cache`).
const CACHE_MAX: usize = 200_000;
const CACHE_KEEP: usize = 100_000;

/// The scanner fingerprint: `gitleaks version` output and the sha256 of `.gitleaks.toml` in the repo
/// (`none` when there is none). A different fingerprint starts a new cache. None when gitleaks is missing.
fn scan_fingerprint(top: &Path) -> Option<String> {
    let v = gitleaks().arg("version").output().ok()?;
    let cfg = fs::read(top.join(".gitleaks.toml")).map_or_else(|_| "none".to_string(), |d| sha256_hex(&d));
    Some(sha256_hex(format!("{}\n{cfg}", String::from_utf8_lossy(&v.stdout)).as_bytes()))
}

fn cache_path(top: &Path) -> Result<PathBuf, String> {
    let mut c = git(top);
    c.args(["rev-parse", "--git-common-dir"]);
    Ok(top.join(line(c)?).join("monk").join("scanned"))
}

/// A blob id is 40 (sha1) or 64 (sha256) lowercase hex digits. Any other line is skipped on read.
fn is_blob_id(l: &str) -> bool {
    (l.len() == 40 || l.len() == 64) && l.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The ids of a cache whose fingerprint matches. None: no cache, or another fingerprint. Only whole
/// lines count, so a last line without its newline (a torn write) is ignored.
fn read_cache(path: &Path, fp: &str) -> Option<Vec<String>> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines: Vec<&str> = text.split('\n').collect();
    lines.pop(); // the text after the last newline: empty, or a torn line
    if lines.first().copied() != Some(fp) {
        return None;
    }
    Some(lines[1..].iter().filter(|l| is_blob_id(l)).map(|l| l.to_string()).collect())
}

/// Records clean ids. No cache, or another fingerprint: a new cache with these ids. Otherwise one
/// O_APPEND write of whole lines, so two snaps appending at once do not tear each other's lines. When the
/// total passes CACHE_MAX, the file is rewritten with the newest CACHE_KEEP ids. A lost id only costs a rescan.
fn append_cache(path: &Path, fp: &str, ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    match read_cache(path, fp) {
        None => write_cache(path, fp, ids),
        Some(old) if old.len() + ids.len() > CACHE_MAX => {
            let all: Vec<String> = old.into_iter().chain(ids.iter().cloned()).collect();
            let keep = CACHE_KEEP.min(all.len());
            write_cache(path, fp, &all[all.len() - keep..])
        }
        Some(_) => {
            let body: String = ids.iter().map(|i| format!("{i}\n")).collect();
            let mut f = fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
            f.write_all(body.as_bytes()).map_err(|e| e.to_string())
        }
    }
}

/// Replaces the cache with the fingerprint and `ids`: a temp file, then a rename.
fn write_cache(path: &Path, fp: &str, ids: &[String]) -> Result<(), String> {
    let mut body = format!("{fp}\n");
    for i in ids {
        body += &format!("{i}\n");
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Test hook (test-hooks builds only). With `MONK_TEST_SCAN_LOG` set, each snap that reaches the scan
/// appends `scanned=<n>`: the number of files written to the scan folder.
#[cfg(feature = "test-hooks")]
fn log_scanned(n: usize) {
    if let Some(p) = std::env::var_os("MONK_TEST_SCAN_LOG") {
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "scanned={n}");
        }
    }
}

#[cfg(not(feature = "test-hooks"))]
fn log_scanned(_n: usize) {}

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

pub fn snap(top: &Path, o: &Opts) -> Result<Outcome, String> {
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
    // The temporary index starts empty, so `git add -A` hashes every file. A copy of the real index
    // would carry its stat cache, and git would miss a same-size edit with an unchanged mtime.
    let g = |args: &[&str], input: Option<&[u8]>| {
        let mut c = git(top);
        c.env("GIT_INDEX_FILE", &tmp.index).args(args);
        run_in(c, input)
    };
    g(&["add", "-A", "--", "."], None)?;
    let base = head.as_deref().unwrap_or(EMPTY_TREE);
    // Clean: the working tree equals HEAD (no change, no untracked file that is not ignored) and the
    // index equals HEAD too. Then no ref. A staged change counts as a change.
    let head_tree = tree_of(top, "HEAD").unwrap_or_else(|| EMPTY_TREE.into());
    if g(&["diff", "--cached", "--quiet", base], None).is_ok()
        && index_tree(top, &tmp.dir, &[]).as_deref() == Some(&head_tree)
    {
        return Ok(Outcome::Clean);
    }
    let diff = ["diff", "--cached", "--name-only", "-z", "--no-renames"];
    let names = g(&[&diff[..], &["--diff-filter=d", base]].concat(), None)?;
    let files = split0(&names);

    // A name with a control character can break the one-path-per-line scan report. Leave it out.
    let (bad, safe): (Vec<String>, Vec<String>) = files.iter().cloned().partition(|f| f.chars().any(char::is_control));
    let mut skipped: Vec<(String, &'static str)> = bad.into_iter().map(|f| (f, "unsafe name")).collect();

    // Raw bytes. Each regular file is hashed from disk with no filters, so text=auto, eol, ident and
    // filter attributes never change what is stored. Symlinks keep their index entry (the target text).
    let mut sums: Vec<(String, String)> = Vec::new();
    if !safe.is_empty() {
        let safe_set: BTreeSet<&String> = safe.iter().collect();
        let mut info: Vec<u8> = Vec::new();
        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        // The regular files of the change. One hash-object process writes all their blobs (paths on stdin).
        let mut regular: Vec<(String, String)> = Vec::new();
        for ent in split0(&g(&["ls-files", "-s", "-z"], None)?) {
            let Some((meta, path)) = ent.split_once('\t') else { continue };
            let Some(mode) = meta.split(' ').next() else { continue };
            if (mode != "100644" && mode != "100755") || !safe_set.contains(&path.to_string()) {
                continue;
            }
            regular.push((mode.to_string(), path.to_string()));
        }
        let mut paths_in: Vec<u8> = Vec::new();
        for (_, path) in &regular {
            paths_in.extend(top.join(path).to_string_lossy().as_bytes());
            paths_in.push(b'\n');
        }
        let mut hc = git(top);
        hc.args(["hash-object", "-w", "--no-filters", "--stdin-paths"]);
        let out = String::from_utf8_lossy(&run_in(hc, Some(&paths_in))?).into_owned();
        let shas: Vec<&str> = out.lines().collect();
        if shas.len() != regular.len() {
            return Err("hash-object did not return one id per file".into());
        }
        for ((mode, path), sha) in regular.iter().zip(shas) {
            info.extend(format!("{mode} {sha}\t{path}").bytes().chain([0]));
            ids.insert(path.to_string(), sha.to_string());
        }
        g(&["update-index", "-z", "--index-info"], Some(&info))?;

        // Size cap first, from the sizes on disk, so a skipped file is never written or scanned.
        // Smallest first; once the total passes CAP, that file and each later one is skipped.
        let mut sized: Vec<(u64, &String)> = Vec::new();
        for f in &safe {
            let p = top.join(f);
            let len = match fs::symlink_metadata(&p).map_err(|e| e.to_string())? {
                m if m.file_type().is_symlink() => {
                    fs::read_link(&p).map_err(|e| e.to_string())?.to_string_lossy().len() as u64
                }
                m if m.is_file() => m.len(),
                _ => 0,
            };
            sized.push((len, f));
        }
        sized.sort();
        let mut total = 0;
        for (len, f) in sized {
            total += len;
            if total > CAP {
                skipped.push((f.clone(), "size"));
            }
        }

        // Clean-blob cache. A blob id that a clean scan recorded (same gitleaks, same config) is neither
        // written nor scanned again. Symlinks have no blob id here, so they are always scanned.
        let fp = scan_fingerprint(top);
        let cpath = cache_path(top).ok();
        let cached: BTreeSet<String> = match (&fp, &cpath) {
            (Some(f), Some(p)) => read_cache(p, f).unwrap_or_default().into_iter().collect(),
            _ => BTreeSet::new(),
        };

        // The raw bytes go to a folder, for the scan. A read error stops the snap: an empty file would
        // hide a secret from the scan.
        let mut to_scan: Vec<(String, Option<String>)> = Vec::new();
        for f in safe.iter().filter(|f| !skipped.iter().any(|(s, _)| s == *f)) {
            let p = top.join(f);
            let id = ids.get(f).cloned();
            let bytes = match fs::symlink_metadata(&p).map_err(|e| e.to_string())? {
                m if m.file_type().is_symlink() => {
                    fs::read_link(&p).map_err(|e| e.to_string())?.to_string_lossy().into_owned().into_bytes()
                }
                m if m.is_file() => {
                    let data = fs::read(&p).map_err(|e| e.to_string())?;
                    sums.push((f.clone(), sha256_hex(&data)));
                    data
                }
                _ => continue,
            };
            if id.as_ref().is_some_and(|i| cached.contains(i)) {
                continue;
            }
            let dst = files_dir.join(f);
            if let Some(d) = dst.parent() {
                fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            fs::write(&dst, bytes).map_err(|e| e.to_string())?;
            to_scan.push((f.clone(), id));
        }
        log_scanned(to_scan.len());
        match scan(&files_dir, &tmp.dir)? {
            Some(found) => {
                // Fail closed: a finding that names no file here could hide a secret.
                if let Some(f) = found.iter().find(|f| !safe.contains(f)) {
                    return Err(format!("a gitleaks finding matches no file: {f:?}. No snapshot made"));
                }
                for f in safe.iter().filter(|f| found.contains(*f)) {
                    skipped.push((f.clone(), "secret"));
                }
                // Only the blobs that this scan found clean are recorded. A blob with a finding never is.
                if let (Some(fpv), Some(p)) = (&fp, &cpath) {
                    let clean: Vec<String> =
                        to_scan.iter().filter(|(f, _)| !found.contains(f)).filter_map(|(_, id)| id.clone()).collect();
                    // A cache that cannot be written only costs a rescan next time, so it does not fail the snap.
                    let _ = append_cache(p, fpv, &clean);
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
    // The staged state: the real index as a tree. The skipped paths are dropped from it, so a secret
    // never gets stored through the index. None when it cannot be written (for example, during a
    // conflicted merge).
    let dropped: Vec<String> = skipped.iter().map(|(f, _)| f.clone()).collect();
    let mut staged = index_tree(top, &tmp.dir, &dropped);
    // Staged content gets the same scan as the working files. A staged blob that differs from its
    // working file is written to a folder and scanned. Any finding, or an unsafe name, keeps the index out.
    let mut index_reason: Option<&'static str> = None;
    if staged.is_some() {
        let mut lc = git(top);
        lc.env("GIT_INDEX_FILE", tmp.dir.join("index.copy")).args(["ls-files", "-s", "-z"]);
        let listing = run(lc)?;
        let staged_dir = tmp.dir.join("staged");
        let mut differ: Vec<String> = Vec::new();
        for ent in split0(&listing) {
            let Some((meta, path)) = ent.split_once('\t') else { continue };
            let f: Vec<&str> = meta.split(' ').collect();
            if f.len() != 3 || f[2] != "0" || !matches!(f[0], "100644" | "100755" | "120000") {
                continue;
            }
            let unsafe_name = path.chars().any(char::is_control)
                || path.starts_with('/')
                || path.contains('\\')
                || path.split('/').any(|c| c.is_empty() || c == "." || c == "..");
            if unsafe_name {
                index_reason = Some("unsafe name");
                continue;
            }
            let mut bc = git(top);
            bc.args(["cat-file", "blob", f[1]]);
            let blob = run(bc)?;
            if working_bytes(&top.join(path)).as_deref() == Some(blob.as_slice()) {
                continue;
            }
            let dst = staged_dir.join(path);
            if let Some(d) = dst.parent() {
                fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            fs::write(&dst, &blob).map_err(|e| e.to_string())?;
            differ.push(path.to_string());
        }
        if !differ.is_empty() {
            match scan(&staged_dir, &tmp.dir)? {
                Some(found) => {
                    // Fail closed: any finding keeps the index out, even one that names no staged file.
                    if !found.is_empty() {
                        index_reason = Some("secret");
                    }
                    for f in differ.iter().filter(|f| found.contains(*f)) {
                        skipped.push((f.clone(), "secret (staged)"));
                    }
                }
                None if o.allow_no_scan => {}
                None => return Err("gitleaks is not installed. Install it, or give --allow-no-scan".into()),
            }
        }
        if index_reason.is_some() {
            staged = None;
        }
    }

    // Unchanged: the tree and the staged state equal the newest ref of this task. No ref is made.
    let prefix = format!("refs/monk/{}/", encode_task(&task));
    let mut c = git(top);
    c.args(["for-each-ref", "--format=%(refname)", &prefix]);
    let list = line(c)?;
    let newest = list.lines().filter_map(|r| r.strip_prefix(&prefix)?.parse::<u64>().ok()).max();
    if let Some(m) = newest {
        let last = format!("{prefix}{m}");
        let last_index = tree_of(top, &format!("{last}^2"));
        // A secret keeps the staged state out of both the new and the newest snapshot. Then both have no
        // second parent, and the repeat snap is unchanged.
        let same_index = match (&staged, &index_reason) {
            (Some(s), _) => last_index.as_deref() == Some(s.as_str()),
            (None, Some(_)) => last_index.is_none(),
            (None, None) => false,
        };
        if tree_of(top, &last).as_deref() == Some(tree.as_str()) && same_index {
            return Ok(Outcome::Unchanged(last));
        }
    }

    // One file count, the same rule restore uses: changed paths from HEAD, a rename once.
    let counted = changed_paths(top, base, &tree, &[])?.len();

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
    // Raw snapshots: restore checks the written bytes against these sha256 sums. They sit in the
    // message, not in the tree, so restore never writes them to a file.
    msg += "Monk-Raw: 1\n";
    sums.retain(|(f, _)| !skipped.iter().any(|(s, _)| s == f));
    for (f, sha) in &sums {
        msg += &format!("Monk-Sha256: {sha} {}\n", one_line(f));
    }
    for (f, why) in &skipped {
        msg += &format!("Monk-Skipped: {} ({why})\n", one_line(f));
    }
    // Like `git stash`: the staged state is a commit (parent HEAD) and the second parent of the snapshot.
    // Each parent is then reachable from the ref. HEAD stays the first parent. With no HEAD, there is no
    // second parent, so the staged state is not stored.
    let index_commit = match (&staged, &head) {
        (Some(s), Some(h)) => Some(commit_tree(top, s, &[h.as_str()], "monk index\n")?),
        _ => None,
    };
    let index = if index_commit.is_some() {
        "stored"
    } else if index_reason.is_some() {
        "skipped"
    } else {
        "none"
    };
    let mut parents: Vec<&str> = head.iter().map(String::as_str).collect();
    parents.extend(index_commit.iter().map(String::as_str));
    let sha = commit_tree(top, &tree, &parents, &msg)?;

    // Create-only: update-ref with an empty old value fails when the ref exists. Then try the next n.
    let first = newest.map_or(1, |m| m + 1);
    let mut err = String::new();
    for n in (first..).take(100) {
        let r = format!("{prefix}{n}");
        let mut c = git(top);
        c.args(["update-ref", &r, &sha, ""]);
        match run(c) {
            Ok(_) => {
                return Ok(Outcome::Made(Snap {
                    r#ref: r,
                    sha,
                    files: counted,
                    skipped,
                    git_state: state.into(),
                    index,
                    index_reason,
                }));
            }
            Err(e) => err = e,
        }
    }
    Err(format!("cannot create a ref under {prefix}: {err}"))
}

/// What snap did. Only `Made` creates a ref.
pub enum Outcome {
    Made(Snap),
    /// The tree equals the newest ref of the task. The ref is returned.
    Unchanged(String),
    /// The working tree equals HEAD.
    Clean,
}

pub fn json(o: &Outcome) -> String {
    match o {
        Outcome::Unchanged(r) => format!("{{\"ref\":{},\"unchanged\":true}}", js(r)),
        Outcome::Clean => "{\"ref\":null,\"clean\":true}".into(),
        Outcome::Made(s) => json_snap(s),
    }
}

pub fn plain(o: &Outcome) -> String {
    match o {
        Outcome::Unchanged(r) => format!("unchanged: {r} has the same tree. No new snapshot"),
        Outcome::Clean => "clean: the working tree equals HEAD. No snapshot made".into(),
        Outcome::Made(s) => plain_snap(s),
    }
}

fn json_snap(s: &Snap) -> String {
    let sk: Vec<String> =
        s.skipped.iter().map(|(f, why)| format!("{{\"path\":{},\"reason\":{}}}", js(f), js(why))).collect();
    let reason = s.index_reason.map_or(String::new(), |r| format!(",\"index_skipped_reason\":{}", js(r)));
    format!(
        "{{\"ref\":{},\"sha\":{},\"files\":{},\"skipped\":[{}],\"git_state\":{},\"index\":{}{reason}}}",
        js(&s.r#ref),
        js(&s.sha),
        s.files,
        sk.join(","),
        js(&s.git_state),
        js(s.index)
    )
}

fn plain_snap(s: &Snap) -> String {
    let mut o = format!("{} {} ({} files, git state {})", s.r#ref, &s.sha[..12], s.files, s.git_state);
    for (f, why) in &s.skipped {
        o += &format!("\nskipped ({why}): {f}");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::{append_cache, read_cache};
    use std::fs;

    #[test]
    fn a_torn_line_is_ignored_and_a_new_fingerprint_starts_empty() {
        let dir = std::env::temp_dir().join(format!("monk-cache-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("scanned");
        let id = "a".repeat(40);
        // One whole id, one line that is not an id, then a torn id with no newline.
        fs::write(&p, format!("fp1\n{id}\nzz\n{}", "b".repeat(20))).unwrap();
        assert_eq!(read_cache(&p, "fp1"), Some(vec![id.clone()]));
        assert_eq!(read_cache(&p, "fp2"), None, "another fingerprint is a new cache");
        append_cache(&p, "fp2", std::slice::from_ref(&id)).unwrap();
        assert_eq!(read_cache(&p, "fp2"), Some(vec![id]));
        fs::remove_file(&p).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
