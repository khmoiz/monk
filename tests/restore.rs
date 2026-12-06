//! `monk restore` and `monk log` on scratch repos in the temp folder.
use std::fs;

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
    for _ in 0..11 {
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
    assert!(first.contains("\"git_state\":\"clean\"") && first.contains("\"skipped\":[]"), "{first}");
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
    assert!(o.stdout.is_empty(), "no JSON on a mismatch");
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
