//! `monk restore` and `monk log` on scratch repos in the temp folder.
use std::fs;

mod common;
use common::{err, field, Repo};

/// Exit codes from README.md.
const REFUSED: i32 = 4;
const CONFLICT: i32 = 5;

/// Snapshot of edits, untracked files and a delete. Then the tree goes back to HEAD.
fn snapped(r: &Repo) -> String {
    r.write("a.txt", "two\n");
    r.write("new.txt", "untracked\n");
    r.write("b.txt", "bee\n");
    let out = r.snap(&["--task", "t"]);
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
