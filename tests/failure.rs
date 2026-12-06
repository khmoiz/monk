//! The owner's failure types (issue #1, "Failure types") that need no kill harness.
use std::fs;

mod common;
use common::{err, field, Repo};

/// A fake gitleaks that waits, so a kill lands while snap runs.
#[cfg(all(unix, feature = "test-hooks"))]
#[test]
fn snap_killed_mid_run_leaves_no_ref_and_the_next_snap_works() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::new();
    let fake = r.0.join("slow-gitleaks");
    fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    r.write("a.txt", "edit\n");
    let mut child = r.cmd(common::BIN, &["snap", "--task", "k"]).env("MONK_GITLEAKS", &fake).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(r.git(&["for-each-ref", "refs/monk"]), "", "no partial ref");
    assert_eq!(field(&r.snap(&["--task", "k"]), "ref"), "refs/monk/k/1");
}

#[test]
fn stale_index_lock_snap_works_and_restore_names_the_lock() {
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    let lock = r.dir().join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    let rf = field(&r.snap(&["--task", "l"]), "ref");
    let o = r.monk(&["restore", &rf, "--into-new-worktree", r.0.join("wt").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(4), "{}", err(&o));
    assert!(err(&o).contains("index.lock"), "{}", err(&o));
    assert!(lock.exists(), "monk must not delete the lock");
}

#[cfg(unix)] // A read-only object folder stands in for a full disk. Windows has no chmod.
#[test]
fn unwritable_object_folder_gives_a_clean_error_and_no_ref() {
    let r = Repo::new();
    r.write("new.txt", "content that needs a new object\n");
    let objects = r.dir().join(".git/objects");
    let o = std::process::Command::new("chmod").args(["-R", "a-w"]).arg(&objects).output().unwrap();
    assert!(o.status.success());
    let o = r.monk(&["snap", "--allow-no-scan", "--task", "d"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).starts_with("monk snap: "), "{}", err(&o));
    assert_eq!(r.git(&["for-each-ref", "refs/monk"]), "", "no ref");
}

#[test]
fn clock_skew_log_is_still_ordered_by_n() {
    let r = Repo::new();
    let dates = ["2099-01-01T00:00:00", "1990-01-01T00:00:00", "2050-06-01T00:00:00", "2001-01-01T00:00:00"];
    for (i, d) in dates.iter().cycle().take(10).enumerate() {
        r.write("a.txt", &format!("{i}\n"));
        let o = r
            .cmd(common::BIN, &["snap", "--allow-no-scan", "--task", "c"])
            .env("GIT_COMMITTER_DATE", d)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", err(&o));
    }
    let out = String::from_utf8(r.monk(&["log", "--task", "c"]).stdout).unwrap();
    let ns: Vec<String> = out.lines().map(|l| field(l, "ref")).collect();
    let want: Vec<String> = (1..=10).map(|n| format!("refs/monk/c/{n}")).collect();
    assert_eq!(ns, want);
}

#[test]
fn no_network_snap_restore_and_log_work() {
    let r = Repo::new();
    r.git(&["remote", "add", "origin", "https://unreachable.invalid/monk.git"]);
    r.write("a.txt", "offline\n");
    let rf = field(&r.snap(&["--task", "n"]), "ref");
    assert!(r.monk(&["log"]).status.success());
    let wt = r.0.join("wt");
    let o = r.monk(&["restore", &rf, "--into-new-worktree", wt.to_str().unwrap()]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "offline\n");
}
