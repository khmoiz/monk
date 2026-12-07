//! `monk brief`: one markdown block per task, the newest first.
mod common;
use common::Repo;

fn brief(r: &Repo) -> String {
    let o = r.monk(&["brief"]);
    assert_eq!(o.status.code(), Some(0), "brief: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn no_snapshots_prints_no_snapshots_and_exits_0() {
    let r = Repo::new();
    assert_eq!(brief(&r).trim(), "no snapshots");
}

#[test]
fn two_tasks_give_two_blocks_newest_first() {
    let r = Repo::new();
    r.write("a.txt", "two\n");
    let mut c = r.cmd(common::BIN, &["snap", "--allow-no-scan", "--task", "old"]);
    assert!(c.env("GIT_COMMITTER_DATE", "1700000000 +0000").status().unwrap().success());
    r.write("b.txt", "new\n");
    let mut c = r.cmd(common::BIN, &["snap", "--allow-no-scan", "--task", "new", "--next", "ship it"]);
    assert!(c.env("GIT_COMMITTER_DATE", "1700000100 +0000").status().unwrap().success());
    let out = brief(&r);
    assert_eq!(out.matches("## ").count(), 2, "{out}");
    let (new, old) = (out.find("## new").unwrap(), out.find("## old").unwrap());
    assert!(new < old, "{out}");
    assert!(out.contains("- next: ship it"), "{out}");
    assert!(out.contains("- git state: none"), "{out}");
    assert!(out[old..].contains("`a.txt`") && !out[old..].contains("`b.txt`"), "{out}");
}
