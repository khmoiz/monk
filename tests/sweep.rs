//! The temp folder sweep and no-HEAD repeat snaps. Names and paths are invented.
//! The child monk gets a scratch TMPDIR (see common::env), so the real temp folder is never swept.
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::process::{Command, Output};

mod common;
use common::{env, Repo, BIN};

fn snap_out(r: &Repo) -> Output {
    let mut c = Command::new(BIN);
    c.args(["snap", "--allow-no-scan", "--task", "s"]).current_dir(r.dir());
    env(&mut c, &r.0);
    c.output().unwrap()
}

#[cfg(unix)] // Only the Unix sweep tests count scan folders.
fn scan_folders(tmp: &Path) -> usize {
    fs::read_dir(tmp).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("monk-")).count()
}

#[cfg(unix)]
#[test]
fn a_pid_that_gives_eperm_keeps_its_scan_folder() {
    let r = Repo::new();
    r.write("a.txt", "two\n");
    let tmp = r.0.join("tmp");
    // Pid 1 belongs to root: kill -0 gives EPERM for a normal user, so it is alive.
    let alive = tmp.join("monk-1-100");
    fs::create_dir_all(&alive).unwrap();
    // A pid above any real pid range: dead, so the sweep removes it.
    let dead = tmp.join("monk-4000001-100");
    fs::create_dir_all(&dead).unwrap();

    let o = snap_out(&r);
    assert!(o.status.success(), "snap: {}", String::from_utf8_lossy(&o.stderr));
    assert!(alive.exists(), "an EPERM pid is alive and keeps its folder");
    assert!(!dead.exists(), "a dead pid's folder is swept");
}

#[cfg(unix)]
#[test]
fn one_snap_checks_at_most_fifty_scan_folders() {
    let r = Repo::new();
    r.write("a.txt", "two\n");
    let tmp = r.0.join("tmp");
    for i in 0..120 {
        fs::create_dir_all(tmp.join(format!("monk-{}-1", 4_000_001 + i))).unwrap();
    }

    let o = snap_out(&r);
    assert!(o.status.success(), "snap: {}", String::from_utf8_lossy(&o.stderr));
    // 120 dead entries, at most 50 checked: at least 70 remain.
    let left = scan_folders(&tmp);
    assert!(left >= 70, "the sweep checked more than 50 entries: {left} left of 120");
}

#[cfg(unix)]
#[test]
fn live_folders_do_not_hide_dead_ones_over_snaps() {
    let r = Repo::new();
    r.write("a.txt", "two\n");
    let tmp = r.0.join("tmp");
    // 480 folders of pid 1 (alive, EPERM for a normal user) and 20 of a dead pid.
    for i in 0..480 {
        fs::create_dir_all(tmp.join(format!("monk-1-{i}"))).unwrap();
    }
    for i in 0..20 {
        fs::create_dir_all(tmp.join(format!("monk-{}-1", 4_000_001 + i))).unwrap();
    }

    for _ in 0..40 {
        let o = snap_out(&r);
        assert!(o.status.success(), "snap: {}", String::from_utf8_lossy(&o.stderr));
    }
    assert_eq!(scan_folders(&tmp), 480, "every dead folder is gone, every pid-1 folder stays");
    for i in 0..480 {
        assert!(tmp.join(format!("monk-1-{i}")).exists(), "pid-1 folder {i} stays");
    }
}

#[test]
fn a_repeat_snap_of_an_unborn_repo_makes_no_new_ref() {
    let r = Repo(std::env::temp_dir().join(format!("monk-unborn-{}", std::process::id())));
    fs::create_dir_all(r.dir()).unwrap();
    r.git(&["init", "-q", "-b", "main"]);
    r.write("a.txt", "one\n");

    let first = snap_out(&r);
    assert!(first.status.success(), "first snap: {}", String::from_utf8_lossy(&first.stderr));
    assert_eq!(r.git(&["for-each-ref", "--format=%(refname)", "refs/monk/"]).lines().count(), 1);

    let second = snap_out(&r);
    assert!(second.status.success(), "second snap: {}", String::from_utf8_lossy(&second.stderr));
    assert_eq!(
        r.git(&["for-each-ref", "--format=%(refname)", "refs/monk/"]).lines().count(),
        1,
        "an unchanged unborn repo makes no second ref"
    );
}
