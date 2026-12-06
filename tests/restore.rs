//! `monk restore` and `monk log` on scratch repos in the temp folder.
use std::fs;
use std::path::PathBuf;

mod common;
use common::{err, field, Repo, BIN};

/// Exit codes from README.md.
const REFUSED: i32 = 4;
const CONFLICT: i32 = 5;

/// Snapshot of edits, untracked files and a delete. Then the tree goes back to HEAD.
fn snapped(r: &Repo) -> String {
    r.write("a.txt", "two\n");
    r.write("new.txt", "untracked\n");
    r.write("b.txt", "bee\n");
    let out = r.snap(&["--task", "t"]);
    assert_eq!(r.git(&["show", &format!("{}:a.txt", field(&out, "sha"))]), "two\n", "snapshot has the edit");
    r.git(&["checkout", "-q", "--", "a.txt"]);
    fs::remove_file(r.dir().join("new.txt")).unwrap();
    fs::remove_file(r.dir().join("b.txt")).unwrap();
    field(&out, "ref")
}

#[test]
fn restore_brings_back_edits_and_untracked_files() {
    let r = Repo::new();
    let rf = snapped(&r);
    let o = r.monk(&["restore", &rf]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "two\n");
    assert_eq!(fs::read_to_string(r.dir().join("new.txt")).unwrap(), "untracked\n");
    // Like stash apply: the changes are not staged.
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
}

#[test]
fn restore_of_some_paths_leaves_the_others() {
    let r = Repo::new();
    let rf = snapped(&r);
    let o = r.monk(&["restore", &rf, "--", "new.txt"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "one\n");
    assert!(r.dir().join("new.txt").exists() && !r.dir().join("b.txt").exists());
}

#[test]
fn restore_refuses_a_dirty_tree_and_names_the_files() {
    let r = Repo::new();
    let rf = snapped(&r);
    r.write("a.txt", "newer work\n");
    r.write("other.txt", "x\n");
    let o = r.monk(&["restore", &rf]);
    assert_eq!(o.status.code(), Some(REFUSED), "{}", err(&o));
    assert!(err(&o).contains("a.txt") && err(&o).contains("other.txt"), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "newer work\n");
}

#[test]
fn restore_into_a_new_worktree_works_on_a_dirty_tree() {
    let r = Repo::new();
    let rf = snapped(&r);
    r.write("a.txt", "newer work\n");
    let wt = r.0.join("wt");
    let o = r.monk(&["restore", &rf, "--into-new-worktree", wt.to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "two\n");
    assert_eq!(fs::read_to_string(wt.join("new.txt")).unwrap(), "untracked\n");
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "newer work\n");
}

#[test]
fn restore_onto_newer_work_leaves_conflict_markers_and_lists_files() {
    let r = Repo::new();
    let rf = snapped(&r);
    r.write("a.txt", "newer commit\n");
    r.git(&["commit", "-q", "-am", "newer"]);
    let o = r.monk(&["restore", &rf]);
    assert_eq!(o.status.code(), Some(CONFLICT), "{}", err(&o));
    assert!(err(&o).contains("a.txt"), "{}", err(&o));
    let text = fs::read_to_string(r.dir().join("a.txt")).unwrap();
    assert!(text.contains("<<<<<<<") && text.contains("newer commit") && text.contains("two"), "{text}");
}

#[test]
fn restore_of_an_unknown_ref_fails() {
    let r = Repo::new();
    let o = r.monk(&["restore", "refs/monk/nosuch/1"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
}

#[test]
fn log_prints_json_lines_with_trailers_in_n_order() {
    let r = Repo::new();
    for i in 0..11 {
        r.write("a.txt", &format!("{i}\n"));
        r.snap(&["--task", "a", "--session", "s1"]);
    }
    r.snap(&["--task", "b", "--next", "fix it"]);
    let o = r.monk(&["log", "--task", "a"]);
    assert!(o.status.success(), "{}", err(&o));
    let out = String::from_utf8(o.stdout).unwrap();
    let refs: Vec<String> = out.lines().map(|l| field(l, "ref")).collect();
    let want: Vec<String> = (1..=11).map(|n| format!("refs/monk/a/{n}")).collect();
    assert_eq!(refs, want, "ordered by n as a number");
    let first = out.lines().next().unwrap();
    assert!(first.contains("\"n\":1,") && first.contains("\"session\":\"s1\""), "{first}");
    assert!(first.contains("\"git_state\":\"none\"") && first.contains("\"skipped\":[]"), "{first}");
    let all = String::from_utf8(r.monk(&["log"]).stdout).unwrap();
    assert_eq!(all.lines().count(), 12);
    assert!(all.lines().last().unwrap().contains("\"next\":\"fix it\""), "{all}");
}

#[test]
fn restore_refuses_a_ref_outside_refs_monk() {
    let r = Repo::new();
    snapped(&r);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["tag", "v1"]);
    for bad in ["main", head.trim(), "v1", "HEAD"] {
        let o = r.monk(&["restore", bad]);
        assert_eq!(o.status.code(), Some(REFUSED), "{bad}: {}", err(&o));
        assert!(err(&o).contains("refs/monk/"), "{bad}: {}", err(&o));
    }
    assert_eq!(r.git(&["status", "--porcelain"]), "", "tree unchanged");
}

#[test]
fn restore_refuses_an_ignored_file_with_other_content_and_writes_nothing() {
    let r = Repo::new();
    r.write("x.txt", "from the snapshot\n");
    r.write("new.txt", "untracked\n");
    let rf = field(&r.snap(&["--task", "ig"]), "ref");
    fs::remove_file(r.dir().join("x.txt")).unwrap();
    fs::remove_file(r.dir().join("new.txt")).unwrap();
    r.write(".gitignore", "*.log\nx.txt\n");
    r.git(&["commit", "-q", "-am", "ignore x"]);
    r.write("x.txt", "local ignored work\n");
    let o = r.monk(&["restore", &rf]);
    assert_eq!(o.status.code(), Some(REFUSED), "{}", err(&o));
    assert!(err(&o).contains("x.txt"), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("x.txt")).unwrap(), "local ignored work\n");
    assert!(!r.dir().join("new.txt").exists(), "nothing written");
}

#[test]
fn a_conflicting_restore_changes_only_the_conflict_files() {
    let r = Repo::new();
    let rf = snapped(&r);
    r.write("a.txt", "newer commit\n");
    r.git(&["commit", "-q", "-am", "newer"]);
    let o = r.monk(&["restore", &rf]);
    assert_eq!(o.status.code(), Some(CONFLICT), "{}", err(&o));
    // Only a.txt carries markers. The clean parts of the snapshot are not written.
    assert_eq!(r.git(&["status", "--porcelain"]), "UU a.txt\n");
    assert!(!r.dir().join("new.txt").exists() && !r.dir().join("b.txt").exists());
}

/// A snapshot whose bytes are the file's real bytes, with a sha256 that matches them.
#[test]
fn crlf_bytes_under_text_auto_come_back_exact_and_checked() {
    let r = Repo::new();
    r.write(".gitattributes", "* text=auto eol=lf\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "attrs"]);
    r.write("crlf.txt", "a\r\nb\r\n");
    let out = r.snap(&["--task", "crlf"]);
    let sha = field(&out, "sha");
    let msg = r.git(&["log", "-1", "--format=%B", &sha]);
    assert!(msg.contains("Monk-Raw: 1\n"), "{msg}");
    assert!(
        msg.contains("Monk-Sha256: 58055bdcc73787eb88c78d36f0b4939e9c5dc1c3ad17e25cc85a6833cf1a0cab crlf.txt\n"),
        "{msg}"
    );
    assert_eq!(r.git(&["cat-file", "blob", &format!("{sha}:crlf.txt")]), "a\r\nb\r\n", "snap stores the raw bytes");
    fs::remove_file(r.dir().join("crlf.txt")).unwrap();
    let o = r.monk(&["restore", &field(&out, "ref")]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read(r.dir().join("crlf.txt")).unwrap(), b"a\r\nb\r\n", "same bytes on disk");
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"verified\":true"), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn names_with_non_ascii_and_emoji_come_back_exact() {
    let r = Repo::new();
    // The ident file makes git apply change the bytes, so only a raw write restores them.
    r.write(".gitattributes", "* text=auto eol=lf\nident-*.txt ident\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "attrs"]);
    let names = ["\u{0645}\u{0644}\u{0641}.txt", "emoji-\u{1F600}.txt"];
    let ident = "ident-\u{0645}.txt";
    for n in names {
        r.write(n, "a\r\nb\r\n");
    }
    r.write(ident, "$Id: stale $\n");
    let out = r.snap(&["--task", "uni"]);
    let msg = r.git(&["log", "-1", "--format=%B", &field(&out, "sha")]);
    for n in names {
        assert!(
            msg.contains(&format!(
                "Monk-Sha256: 58055bdcc73787eb88c78d36f0b4939e9c5dc1c3ad17e25cc85a6833cf1a0cab {n}\n"
            )),
            "{msg}"
        );
    }
    assert!(
        msg.contains(&format!(
            "Monk-Sha256: 0bbd78f6573563b06e85e0e8b2912703322751c441c8e31d521977b3cb70a00d {ident}\n"
        )),
        "{msg}"
    );
    for n in names.iter().copied().chain([ident]) {
        fs::remove_file(r.dir().join(n)).unwrap();
    }
    let o = r.monk(&["restore", &field(&out, "ref")]);
    assert!(o.status.success(), "{}", err(&o));
    for n in names {
        assert_eq!(fs::read(r.dir().join(n)).unwrap(), b"a\r\nb\r\n", "{n}");
    }
    assert_eq!(fs::read_to_string(r.dir().join(ident)).unwrap(), "$Id: stale $\n", "{ident}");
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"verified\":true"), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn ident_keyword_comes_back_as_written() {
    let r = Repo::new();
    r.write(".gitattributes", "id.txt ident\n");
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "attrs"]);
    r.write("id.txt", "$Id: stale $\n");
    let rf = field(&r.snap(&["--task", "id"]), "ref");
    fs::remove_file(r.dir().join("id.txt")).unwrap();
    let o = r.monk(&["restore", &rf]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("id.txt")).unwrap(), "$Id: stale $\n");
}

#[test]
fn a_clean_filter_does_not_change_the_snapshot_or_the_restore() {
    let r = Repo::new();
    r.write(".gitattributes", "*.up filter=shout\n");
    r.git(&["config", "filter.shout.clean", "tr a-z A-Z"]);
    r.git(&["config", "filter.shout.smudge", "cat"]);
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "attrs"]);
    r.write("x.up", "lower\n");
    let out = r.snap(&["--task", "flt"]);
    let sha = field(&out, "sha");
    assert_eq!(r.git(&["cat-file", "blob", &format!("{sha}:x.up")]), "lower\n", "no clean filter on snap");
    fs::remove_file(r.dir().join("x.up")).unwrap();
    let o = r.monk(&["restore", &field(&out, "ref")]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("x.up")).unwrap(), "lower\n");
}

#[test]
fn a_file_changed_after_the_write_exits_5_and_names_it() {
    let r = Repo::new();
    let rf = snapped(&r);
    let o = r.cmd(BIN, &["restore", &rf]).env("MONK_TEST_CHANGE_AFTER_WRITE", "a.txt").output().unwrap();
    assert_eq!(o.status.code(), Some(CONFLICT), "{}", err(&o));
    assert!(err(&o).contains("a.txt") && err(&o).contains("sha256"), "{}", err(&o));
}

#[test]
fn an_old_snapshot_without_the_raw_trailer_says_not_verified() {
    let r = Repo::new();
    r.write("old.txt", "old\n");
    r.git(&["add", "old.txt"]);
    let tree = r.git(&["write-tree"]);
    let c = r.git(&["commit-tree", tree.trim(), "-p", "HEAD", "-m", "monk snap old\n\nMonk-Task: old\n"]);
    r.git(&["update-ref", "refs/monk/old/1", c.trim()]);
    r.git(&["reset", "-q"]);
    fs::remove_file(r.dir().join("old.txt")).unwrap();
    let o = r.monk(&["restore", "refs/monk/old/1"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"verified\":false"));
    assert_eq!(fs::read_to_string(r.dir().join("old.txt")).unwrap(), "old\n");
}

/// Feeds `input` on stdin to a git command in the repo, and returns its stdout.
fn feed(r: &Repo, args: &[&str], input: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut c = r.cmd("git", args);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", err(&o));
    String::from_utf8(o.stdout).unwrap()
}

/// A blob with `content`, written to the object store only.
fn blob(r: &Repo, content: &str) -> String {
    let src = r.0.join("blob-src");
    fs::write(&src, content).unwrap();
    r.git(&["hash-object", "-w", src.to_str().unwrap()]).trim().to_string()
}

/// A Monk-Raw snapshot that the test builds by hand: HEAD's tree plus `extra` (ls-tree lines),
/// with `sums` as Monk-Sha256 lines. Returns the snapshot ref.
fn craft(r: &Repo, task: &str, extra: &[String], sums: &[String]) -> String {
    let replaced: Vec<&str> = extra.iter().filter_map(|e| e.split('\t').nth(1)).collect();
    let mut lines: String = r
        .git(&["ls-tree", "HEAD"])
        .lines()
        .filter(|l| !replaced.contains(&l.split('\t').nth(1).unwrap_or("")))
        .map(|l| format!("{l}\n"))
        .collect();
    for e in extra {
        lines += &format!("{e}\n");
    }
    let tree = feed(r, &["mktree"], &lines).trim().to_string();
    let mut msg = format!("monk snap {task}\n\nMonk-Task: {task}\nMonk-Event: test\nMonk-Raw: 1\n");
    for s in sums {
        msg += &format!("Monk-Sha256: {s}\n");
    }
    let head = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    let c = feed(r, &["commit-tree", &tree, "-p", &head, "-F", "-"], &msg).trim().to_string();
    let rf = format!("refs/monk/{task}/1");
    r.git(&["update-ref", &rf, &c]);
    rf
}

/// The sha256 of "new a\n" (computed with shasum).
const SHA_NEW_A: &str = "77981ea7ac834d42c8597b6879cf9e934679a54e817b2cd2ef461160026d7714";

#[test]
fn a_snapshot_link_is_never_written_through() {
    let r = Repo::new();
    let outside = r.0.join("outside.txt");
    fs::write(&outside, "orig\n").unwrap();
    let target = blob(&r, outside.to_str().unwrap());
    let rf = craft(&r, "lnk", &[format!("120000 blob {target}\tlink")], &[format!("{} link", "0".repeat(64))]);
    let _ = r.monk(&["restore", &rf]);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "orig\n", "file outside the tree is untouched");
}

#[test]
fn a_git_dir_path_is_never_written_when_apply_fails() {
    let r = Repo::new();
    // The snapshot changes a.txt, and HEAD later changes the same line: git apply must fail.
    let two = blob(&r, "two\n");
    let content = blob(&r, "#!/bin/sh\necho owned\n");
    // .git/hooks/pre-commit: the .git tree holds hooks, hooks holds pre-commit.
    let hooks = feed(&r, &["mktree"], &format!("100644 blob {content}\tpre-commit\n")).trim().to_string();
    let dotgit = feed(&r, &["mktree"], &format!("040000 tree {hooks}\thooks\n")).trim().to_string();
    let rf = craft(
        &r,
        "gd",
        &[format!("100644 blob {two}\ta.txt"), format!("040000 tree {dotgit}\t.git")],
        &[format!("{} a.txt", "0".repeat(64)), format!("{} .git/hooks/pre-commit", "0".repeat(64))],
    );
    r.write("a.txt", "newer\n");
    r.git(&["commit", "-q", "-am", "newer"]);
    let o = r.monk(&["restore", &rf]);
    assert_ne!(o.status.code(), Some(0), "apply must fail: {}", err(&o));
    assert!(!r.dir().join(".git/hooks/pre-commit").exists(), "no hook created: {}", err(&o));
}

#[test]
fn a_file_without_a_sum_is_unchecked_and_not_verified() {
    let r = Repo::new();
    let a = blob(&r, "new a\n");
    let b = blob(&r, "new b\n");
    let rf = craft(
        &r,
        "unc",
        &[format!("100644 blob {a}\tx1.txt"), format!("100644 blob {b}\tx2.txt")],
        &[format!("{SHA_NEW_A} x1.txt")],
    );
    let o = r.monk(&["restore", &rf]);
    assert!(o.status.success(), "{}", err(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("\"unchecked\":[\"x2.txt\"]") && out.contains("\"verified\":false"), "{out}");
    assert_eq!(fs::read_to_string(r.dir().join("x2.txt")).unwrap(), "new b\n");
}

#[test]
fn a_mismatch_names_the_written_files_and_how_to_recover() {
    let r = Repo::new();
    let rf = snapped(&r);
    let o = r.cmd(BIN, &["restore", &rf]).env("MONK_TEST_CHANGE_AFTER_WRITE", "a.txt").output().unwrap();
    assert_eq!(o.status.code(), Some(CONFLICT), "{}", err(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("\"mismatch\":[\"a.txt\"]") && out.contains("\"files\":[\"a.txt\""), "{out}");
    assert!(
        err(&o).contains("a.txt") && err(&o).contains("git checkout --") && err(&o).contains("monk restore again"),
        "{}",
        err(&o)
    );
}

#[test]
fn snap_and_restore_count_a_rename_once() {
    let r = Repo::new();
    fs::rename(r.dir().join("a.txt"), r.dir().join("renamed.txt")).unwrap();
    let out = r.snap(&["--task", "rn"]);
    assert!(out.contains("\"files\":1,"), "{out}");
    let rf = field(&out, "ref");
    fs::remove_file(r.dir().join("renamed.txt")).unwrap();
    r.git(&["checkout", "-q", "--", "a.txt"]);
    let o = r.monk(&["restore", &rf]);
    assert!(o.status.success(), "{}", err(&o));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.contains("\"files\":[\"renamed.txt\"]"), "one path for the rename: {text}");
}

#[test]
fn restore_index_puts_back_a_staged_rename() {
    let r = Repo::new();
    r.git(&["mv", "a.txt", "renamed.txt"]);
    let rf = field(&r.snap(&["--task", "ix"]), "ref");
    r.git(&["reset", "-q", "--hard"]);
    assert_eq!(r.git(&["status", "--porcelain"]), "", "clean before the restore");
    let o = r.monk(&["restore", &rf, "--index"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(r.git(&["status", "--porcelain"]), "R  a.txt -> renamed.txt\n", "the staged rename is back");
}

/// Feeds raw bytes to a git command in the repo and returns its trimmed stdout.
fn put(r: &Repo, args: &[&str], input: &[u8]) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child =
        r.cmd("git", args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap().trim().to_string()
}

/// A tree object with the given names (mode 100644) written as raw bytes, so a bad name is kept.
fn raw_tree(r: &Repo, entries: &[(&str, &str)]) -> String {
    let mut bytes = Vec::new();
    for (name, content) in entries {
        let blob = put(r, &["hash-object", "-w", "--stdin"], content.as_bytes());
        bytes.extend(format!("100644 {name}\0").bytes());
        bytes.extend((0..40).step_by(2).map(|i| u8::from_str_radix(&blob[i..i + 2], 16).unwrap()));
    }
    put(r, &["hash-object", "-t", "tree", "-w", "--literally", "--stdin"], &bytes)
}

/// A commit object written as text, so a tree that does not exist can be named.
fn raw_commit(r: &Repo, tree: &str, parents: &[&str], msg: &str) -> String {
    let mut s = format!("tree {tree}\n");
    for p in parents {
        s += &format!("parent {p}\n");
    }
    s += "author monk <monk@localhost> 0 +0000\ncommitter monk <monk@localhost> 0 +0000\n\n";
    s += msg;
    put(r, &["hash-object", "-t", "commit", "-w", "--literally", "--stdin"], s.as_bytes())
}

/// A snapshot ref whose second parent (the staged state) has the given index tree.
fn crafted_snapshot(r: &Repo, index_tree: &str) -> String {
    let head = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    let idx = raw_commit(r, index_tree, &[&head], "monk index\n");
    let tree = r.git(&["rev-parse", "HEAD^{tree}"]).trim().to_string();
    let c = raw_commit(r, &tree, &[&head, &idx], "monk snap craft\n");
    r.git(&["update-ref", "refs/monk/craft/1", &c]);
    "refs/monk/craft/1".into()
}

/// A snapshot whose staged state is the given tree entries. Each bad staged tree is refused with exit 1
/// before any write: no file is written and the index bytes stay.
fn refused_before_any_write(entries: Option<&[(&str, &str)]>, probes: &[PathBuf]) {
    let r = Repo::new();
    let t = match entries {
        Some(e) => raw_tree(&r, e),
        None => "0123456789abcdef0123456789abcdef01234567".into(),
    };
    let rf = crafted_snapshot(&r, &t);
    let index = fs::read(r.dir().join(".git/index")).unwrap();
    let o = r.monk(&["restore", &rf, "--index"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "one\n", "a.txt unchanged");
    for p in probes {
        assert!(!p.exists(), "{} was written", p.display());
    }
    assert_eq!(fs::read(r.dir().join(".git/index")).unwrap(), index, "index unchanged");
}

#[test]
fn a_staged_state_with_a_missing_tree_is_refused_before_any_write() {
    refused_before_any_write(None, &[]);
}

#[test]
fn a_staged_state_with_a_dotdot_path_is_refused_before_any_write() {
    let r = Repo::new();
    refused_before_any_write(Some(&[("../escape.txt", "x\n")]), &[r.0.join("escape.txt")]);
}

#[test]
fn a_staged_state_with_a_dot_git_path_is_refused_before_any_write() {
    let r = Repo::new();
    refused_before_any_write(Some(&[(".git/hooks/evil", "x\n")]), &[r.dir().join(".git/hooks/evil")]);
}

#[test]
fn a_staged_state_with_an_absolute_path_is_refused_before_any_write() {
    let r = Repo::new();
    // Unix: an absolute path under the scratch repo. Windows: a drive path.
    let (name, target) = if cfg!(windows) {
        ("C:/monk-abs-target.txt".to_string(), PathBuf::from("C:/monk-abs-target.txt"))
    } else {
        let t = r.0.join("abs-target.txt");
        (t.to_string_lossy().into_owned(), t)
    };
    refused_before_any_write(Some(&[(&name, "x\n")]), &[target]);
}

#[test]
fn restore_index_of_an_old_snapshot_survives_gc() {
    let r = Repo::new();
    // The staged blob differs from the working file, so only the index commit holds it.
    r.write("a.txt", "staged\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "later\n");
    let rf = field(&r.snap(&["--task", "gc"]), "ref");
    r.git(&["reset", "-q", "--hard"]);
    r.git(&["gc", "--prune=now", "-q"]);
    let o = r.monk(&["restore", &rf, "--index"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(r.git(&["diff", "--cached"]).contains("+staged"), "the staged edit is back");
    let fsck = r.run("git", &["fsck", "--unreachable"]);
    assert!(
        !String::from_utf8_lossy(&fsck.stdout).contains("unreachable tree"),
        "{}",
        String::from_utf8_lossy(&fsck.stdout)
    );
}

#[test]
fn stage_then_revert_on_disk_is_not_clean_and_restore_index_brings_it_back() {
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    r.git(&["add", "a.txt"]);
    r.write("a.txt", "one\n");
    let out = r.snap(&["--task", "sv"]);
    assert_eq!(field(&out, "ref"), "refs/monk/sv/1", "not clean, so a ref is made: {out}");
    r.git(&["reset", "-q", "--hard"]);
    let o = r.monk(&["restore", "refs/monk/sv/1", "--index"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(r.git(&["diff", "--cached"]).contains("+edit"), "the staged edit is back");
}

/// The number in `"files":N` of a snap output.
fn snap_files(out: &str) -> usize {
    let s = out.split("\"files\":").nth(1).unwrap();
    s[..s.find(',').unwrap()].parse().unwrap()
}

/// The `"files":[...]` list of a restore output into a new worktree.
fn restore_files(r: &Repo, rf: &str) -> String {
    let wt = r.0.join("wt");
    let o = r.monk(&["restore", rf, "--into-new-worktree", wt.to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    text.split("\"files\":").nth(1).unwrap().split(']').next().unwrap().to_string() + "]"
}

#[test]
fn a_rename_plus_edit_counts_once_in_snap_and_restore() {
    let r = Repo::new();
    let big: String = (0..40).map(|i| format!("line {i}\n")).collect();
    r.write("big.txt", &big);
    r.git(&["add", "big.txt"]);
    r.git(&["commit", "-q", "-m", "big"]);
    fs::rename(r.dir().join("big.txt"), r.dir().join("renamed.txt")).unwrap();
    r.write("renamed.txt", &big.replace("line 7\n", "line 7 edited\n"));
    let out = r.snap(&["--task", "re"]);
    assert_eq!(snap_files(&out), 1, "{out}");
    assert_eq!(restore_files(&r, &field(&out, "ref")), "[\"renamed.txt\"]");
}

#[test]
fn a_delete_plus_add_under_the_same_name_counts_both_in_snap_and_restore() {
    let r = Repo::new();
    fs::remove_file(r.dir().join("a.txt")).unwrap();
    fs::create_dir(r.dir().join("a.txt")).unwrap();
    r.write("a.txt/inner.txt", "two\n");
    let out = r.snap(&["--task", "da"]);
    assert_eq!(snap_files(&out), 2, "{out}");
    assert_eq!(restore_files(&r, &field(&out, "ref")), "[\"a.txt\",\"a.txt/inner.txt\"]");
}

#[cfg(unix)]
#[test]
fn a_symlink_counts_once_in_snap_and_restore() {
    let r = Repo::new();
    std::os::unix::fs::symlink("a.txt", r.dir().join("link")).unwrap();
    let out = r.snap(&["--task", "sl"]);
    assert_eq!(snap_files(&out), 1, "{out}");
    assert_eq!(restore_files(&r, &field(&out, "ref")), "[\"link\"]");
}
