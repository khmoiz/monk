//! `monk snap` on scratch repos in the temp folder. Names and paths are invented.
use std::fs;
#[cfg(unix)] // Only the Unix tests use these.
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Output;

mod common;
use common::{env, err, field, Repo, BIN};

#[test]
fn snap_leaves_head_index_and_status_identical() {
    let r = Repo::new();
    r.write("a.txt", "two\n");
    r.write("b.txt", "staged\n");
    r.git(&["add", "b.txt"]);
    r.write("new.txt", "untracked\n");
    r.write("debug.log", "ignored\n");
    let status = r.git(&["status", "--porcelain"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let index = fs::read(r.dir().join(".git/index")).unwrap();

    let out = r.snap(&["--task", "demo"]);

    assert_eq!(fs::read(r.dir().join(".git/index")).unwrap(), index, "index bytes");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["status", "--porcelain"]), status);
    assert_eq!(field(&out, "ref"), "refs/monk/demo/1");
    let sha = field(&out, "sha");
    assert_eq!(r.git(&["rev-parse", &format!("{sha}^")]), head, "parent is HEAD");
    let files = r.git(&["ls-tree", "-r", "--name-only", &sha]);
    assert_eq!(files, ".gitignore\na.txt\nb.txt\nnew.txt\n", "no ignored file");
    assert_eq!(r.git(&["show", &format!("{sha}:a.txt")]), "two\n");
    let msg = r.git(&["log", "-1", "--format=%B", &sha]);
    assert!(msg.contains("Monk-Task: demo\nMonk-Event: manual\nMonk-Git-State: none\n"), "{msg}");
}

#[test]
fn task_ids_a_and_a_slash_1_do_not_collide() {
    let r = Repo::new();
    // Each snap needs a change, or it makes no ref (see the unchanged rule).
    let edit = |n: u32| r.write("a.txt", &format!("edit {n}\n"));
    edit(1);
    assert_eq!(field(&r.snap(&["--task", "a/1"]), "ref"), "refs/monk/a%2F1/1");
    edit(2);
    assert_eq!(field(&r.snap(&["--task", "a"]), "ref"), "refs/monk/a/1");
    edit(3);
    assert_eq!(field(&r.snap(&["--task", "a"]), "ref"), "refs/monk/a/2");
    // The default task is the branch name.
    edit(4);
    assert_eq!(field(&r.snap(&[]), "ref"), "refs/monk/main/1");
}

#[test]
fn two_concurrent_snaps_on_one_task_get_different_n() {
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    let spawn = || {
        let mut c = Command::new(BIN);
        c.args(["snap", "--allow-no-scan", "--task", "t"]).current_dir(r.dir()).stdout(std::process::Stdio::null());
        env(&mut c, &r.0);
        c.spawn().unwrap()
    };
    let (x, y) = (spawn(), spawn());
    assert!(x.wait_with_output().unwrap().status.success());
    assert!(y.wait_with_output().unwrap().status.success());
    // Two snaps of one tree: the second may see the first ref and make none (unchanged). Either way the
    // numbers never collide, and no snap fails.
    let refs = r.git(&["for-each-ref", "--format=%(refname)", "refs/monk/t/"]);
    assert!(refs == "refs/monk/t/1\n" || refs == "refs/monk/t/1\nrefs/monk/t/2\n", "{refs}");
}

#[test]
fn snap_mid_merge_records_the_git_state() {
    let r = Repo::new();
    r.git(&["checkout", "-q", "-b", "side"]);
    r.write("a.txt", "side\n");
    r.git(&["commit", "-q", "-am", "side"]);
    r.git(&["checkout", "-q", "main"]);
    r.write("a.txt", "main\n");
    r.git(&["commit", "-q", "-am", "main"]);
    assert!(!r.run("git", &["merge", "-q", "side"]).status.success(), "the merge must conflict");
    let out = r.snap(&["--task", "m", "--session", "s1", "--next", "fix a.txt"]);
    assert_eq!(field(&out, "git_state"), "merge");
    let msg = r.git(&["log", "-1", "--format=%B", &field(&out, "sha")]);
    assert!(msg.contains("Monk-Session: s1\nMonk-Next: fix a.txt\nMonk-Git-State: merge\n"), "{msg}");
}

#[test]
fn files_over_the_cap_are_skipped_and_named() {
    let r = Repo::new();
    fs::write(r.dir().join("big.bin"), vec![7u8; 21 * 1024 * 1024]).unwrap();
    r.write("small.txt", "kept\n");
    let out = r.snap(&["--task", "cap"]);
    assert!(out.contains("{\"path\":\"big.bin\",\"reason\":\"size\"}"), "{out}");
    let files = r.git(&["ls-tree", "-r", "--name-only", &field(&out, "sha")]);
    assert!(files.contains("small.txt") && !files.contains("big.bin"), "{files}");
}

#[test]
fn a_file_with_a_fake_key_is_skipped_and_named() {
    if Command::new("gitleaks").arg("version").output().is_err() {
        // CI sets MONK_REQUIRE_GITLEAKS=1, so a missing gitleaks fails there.
        assert!(
            std::env::var("MONK_REQUIRE_GITLEAKS").is_err(),
            "MONK_REQUIRE_GITLEAKS is set and gitleaks is missing"
        );
        eprintln!("gitleaks is not installed: test skipped");
        return;
    }
    let r = Repo::new();
    // An invented key in the AWS shape, built at run time so no scanner flags this source file.
    let key = format!("{}{}", "AKIA", "QYLPMN5HHHFPZAM2");
    r.write("conf.txt", &format!("aws_access_key_id = {key}\n"));
    r.write("ok.txt", "nothing here\n");
    let o = r.run(BIN, &["snap", "--task", "k"]);
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(out.contains("{\"path\":\"conf.txt\",\"reason\":\"secret\"}"), "{out}");
    let sha = field(&out, "sha");
    let files = r.git(&["ls-tree", "-r", "--name-only", &sha]);
    assert!(!files.contains("conf.txt") && files.contains("ok.txt"), "{files}");
    assert!(r.git(&["log", "-1", "--format=%B", &sha]).contains("Monk-Skipped: conf.txt (secret)"));
    eprintln!("fake-key test ran with gitleaks: conf.txt skipped as secret");
}

#[cfg(unix)] // PATH without gitleaks: /usr/bin and /bin hold git on the Linux and macOS runners.
#[test]
fn without_gitleaks_snap_fails_closed() {
    if Path::new("/usr/bin/gitleaks").exists() || !Path::new("/usr/bin/git").exists() {
        return;
    }
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    let mut c = Command::new(BIN);
    c.args(["snap", "--task", "x"]).current_dir(r.dir()).env("PATH", "/usr/bin:/bin");
    env(&mut c, &r.0);
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("--allow-no-scan"));
    assert_eq!(r.git(&["for-each-ref", "refs/monk"]), "", "no ref");
}

#[test]
fn default_push_sends_no_monk_ref() {
    let r = Repo::new();
    let remote = r.0.join("remote.git");
    let o = r.run("git", &["init", "-q", "--bare", remote.to_str().unwrap()]);
    assert!(o.status.success());
    r.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    r.git(&["push", "-q", "-u", "origin", "main"]);
    r.write("a.txt", "edit\n");
    r.snap(&["--task", "p"]);
    r.git(&["commit", "-q", "-am", "second"]);
    r.git(&["push", "-q"]);
    let refs = r.git(&["ls-remote", "origin"]);
    assert!(refs.contains("refs/heads/main") && !refs.contains("refs/monk"), "{refs}");
}

#[cfg(unix)] // Windows forbids a newline in a file name.
#[test]
fn a_file_name_with_a_newline_is_left_out_as_unsafe() {
    let r = Repo::new();
    let key = format!("{}{}", "AKIA", "QYLPMN5HHHFPZAM2");
    r.write("x\nconf.txt", &format!("aws_access_key_id = {key}\n"));
    r.write("ok.txt", "nothing here\n");
    let out = r.snap(&["--task", "nl"]);
    assert!(out.contains("{\"path\":\"x\\nconf.txt\",\"reason\":\"unsafe name\"}"), "{out}");
    let files = r.git(&["ls-tree", "-r", "-z", "--name-only", &field(&out, "sha")]);
    assert!(!files.contains("conf.txt") && files.contains("ok.txt"), "{files:?}");
}

/// A fake gitleaks that reports `nosuch.txt`, a path that is not in the snapshot.
#[cfg(unix)]
fn forged_scan(r: &Repo) -> (Output, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let fake = r.0.join("fake-gitleaks");
    let script = "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  [ \"$1\" = -r ] && printf 'nosuch.txt\\n' > \"$2\"\n  shift\ndone\nexit 0\n";
    fs::write(&fake, script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let tmp = r.0.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    r.write("a.txt", "edit\n");
    let mut c = Command::new(BIN);
    c.args(["snap", "--task", "f"]).current_dir(r.dir()).env("MONK_GITLEAKS", &fake).env("TMPDIR", &tmp);
    env(&mut c, &r.0);
    (c.output().unwrap(), tmp)
}

#[cfg(all(unix, feature = "test-hooks"))] // The fake gitleaks is a shell script. Only test-hooks builds read MONK_GITLEAKS.
#[test]
fn an_unmatched_finding_stops_the_snap_with_no_ref() {
    let r = Repo::new();
    let (o, _) = forged_scan(&r);
    assert_eq!(o.status.code(), Some(1), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("matches no file"));
    assert_eq!(r.git(&["for-each-ref", "refs/monk"]), "", "no ref");
}

#[cfg(all(unix, feature = "test-hooks"))] // Uses the fake gitleaks above to reach an error after the temporary files exist.
#[test]
fn an_error_removes_the_temporary_index_and_scan_folder() {
    let r = Repo::new();
    let (o, tmp) = forged_scan(&r);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "scan folder left in TMPDIR");
    let left: Vec<_> = fs::read_dir(r.dir().join(".git"))
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("monk-"))
        .collect();
    assert!(left.is_empty(), "temporary index left: {left:?}");
}

/// A build without the test-hooks feature (each release build) ignores MONK_GITLEAKS.
/// CI runs this test in a release build: `cargo test --release --test snap`.
#[cfg(all(unix, not(feature = "test-hooks")))]
#[test]
fn a_build_without_test_hooks_ignores_monk_gitleaks() {
    let r = Repo::new();
    let (o, _) = forged_scan(&r);
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!e.contains("matches no file"), "the fake gitleaks ran: {e}");
}

#[cfg(unix)] // Windows needs extra rights for a symlink.
#[test]
fn the_size_cap_counts_a_symlink_not_its_target() {
    let r = Repo::new();
    let big = r.0.join("big.bin");
    fs::write(&big, vec![7u8; 21 * 1024 * 1024]).unwrap();
    std::os::unix::fs::symlink(&big, r.dir().join("link")).unwrap();
    let out = r.snap(&["--task", "ln"]);
    assert!(!out.contains("\"size\""), "{out}");
    let files = r.git(&["ls-tree", "-r", "--name-only", &field(&out, "sha")]);
    assert!(files.contains("link"), "{files}");
}

/// A fake gitleaks that finds nothing, and answers `version`.
#[cfg(all(unix, feature = "test-hooks"))]
fn clean_gitleaks(r: &Repo) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let fake = r.0.join("clean-gitleaks");
    let script = "#!/bin/sh\nif [ \"$1\" = version ]; then echo 8.30.1; exit 0; fi\n\
                  while [ $# -gt 0 ]; do [ \"$1\" = -r ] && : > \"$2\"; shift; done\nexit 0\n";
    fs::write(&fake, script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    fake
}

/// Git processes a snap starts count in MONK_TEST_GIT_LOG (test-hooks builds only).
#[cfg(all(unix, feature = "test-hooks"))]
#[test]
fn the_staged_check_starts_a_constant_number_of_git_processes() {
    let r = Repo::new();
    for i in 0..5000 {
        r.write(&format!("t{i:04}.txt"), &format!("tracked {i}\n"));
    }
    r.git(&["add", "-A"]);
    r.git(&["commit", "-q", "-m", "many"]);
    for i in 0..500 {
        r.write(&format!("t{i:04}.txt"), &format!("changed {i}\n"));
    }
    // A staged blob that differs from the working file, so the staged check reads a blob.
    r.write("t4999.txt", "staged\n");
    r.git(&["add", "t4999.txt"]);
    r.write("t4999.txt", "later\n");
    let fake = clean_gitleaks(&r);
    let log = r.0.join("git.log");
    let mut c = r.cmd(BIN, &["snap", "--task", "many"]);
    c.env("MONK_GITLEAKS", &fake).env("MONK_TEST_GIT_LOG", &log);
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    // This build counts its git processes. A build without the counter has no log file and fails here.
    let n = fs::read_to_string(&log).expect("no git counter in this build").lines().count();
    assert!(n < 50, "{n} git processes for 5,000 tracked files: the staged check spawns per entry");
}

/// A GitHub-style token in `package-lock.json` and the same bytes in `leak.js`. Each path is scanned, so
/// `leak.js` is refused whatever the other path allows.
#[test]
fn a_secret_in_an_allowlisted_path_is_still_refused_at_leak_js() {
    let r = Repo::new();
    let key = format!("{}{}", "AKIA", "QYLPMN5HHHFPZAM2");
    r.write("package-lock.json", &format!("{{\"k\":\"{key}\"}}\n"));
    r.write("leak.js", &format!("const k = \"{key}\";\n"));
    let o = r.monk(&["snap", "--task", "leak"]);
    assert!(o.status.success(), "{}", err(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("{\"path\":\"leak.js\",\"reason\":\"secret\"}"), "{out}");
    let files = r.git(&["ls-tree", "-r", "--name-only", &field(&out, "sha")]);
    assert!(!files.contains("leak.js"), "{files}");
}

/// A scan folder that a killed snap left behind (its pid is dead) goes when the next snap starts.
#[cfg(unix)]
#[test]
fn a_scan_folder_of_a_dead_snap_is_removed_by_the_next_snap() {
    let r = Repo::new();
    // A pid that is gone: a child that has exited and been reaped.
    let mut child = Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let tmp = r.0.join("tmp");
    let stale = tmp.join(format!("monk-{dead}-1"));
    fs::create_dir_all(stale.join("f")).unwrap();
    fs::write(stale.join("f/secret.txt"), "copied content\n").unwrap();
    r.write("a.txt", "edit\n");
    let mut c = r.cmd(BIN, &["snap", "--allow-no-scan", "--task", "sweep"]);
    c.env("TMPDIR", &tmp);
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(!stale.exists(), "the dead snap's scan folder is still in TMPDIR");
}

/// Same-size edit with the old mtime, as when the edit lands in the clock tick of the index write.
/// `core.trustctime=false` stands in for the same ctime tick, so the test is exact on each system.
fn same_size_edit(r: &Repo, i: usize) {
    let a = r.dir().join("a.txt");
    let t = fs::metadata(&a).unwrap().modified().unwrap();
    r.write("a.txt", &format!("{:03}\n", i % 1000));
    fs::File::options().write(true).open(&a).unwrap().set_modified(t).unwrap();
}

/// a.txt gets an mtime 10 s back, so the index written next is clearly newer and git trusts the stat data.
fn same_size_setup(r: &Repo) {
    r.git(&["config", "core.trustctime", "false"]);
    r.write("a.txt", "000\n");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
    fs::File::options().write(true).open(r.dir().join("a.txt")).unwrap().set_modified(old).unwrap();
    r.git(&["commit", "-q", "-am", "same size"]);
}

fn snap_matches_disk(r: &Repo, task: &str) {
    let sha = field(&r.snap(&["--task", task]), "sha");
    let disk = fs::read_to_string(r.dir().join("a.txt")).unwrap();
    assert_eq!(r.git(&["cat-file", "-p", &format!("{sha}:a.txt")]), disk, "snapshot misses the edit");
}

#[test]
fn a_same_size_edit_with_the_old_mtime_is_in_the_snapshot() {
    let r = Repo::new();
    same_size_setup(&r);
    same_size_edit(&r, 1);
    snap_matches_disk(&r, "s");
    same_size_edit(&r, 2);
    snap_matches_disk(&r, "s");
}

#[test]
fn fifty_same_size_edits_each_snap_matches_disk() {
    let r = Repo::new();
    same_size_setup(&r);
    for i in 1..=50 {
        same_size_edit(&r, i);
        snap_matches_disk(&r, "loop");
    }
}

#[test]
fn a_second_snap_with_no_change_makes_no_ref() {
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    let first = field(&r.snap(&["--task", "u"]), "ref");
    let out = r.snap(&["--task", "u"]);
    assert!(out.contains("\"unchanged\":true"), "{out}");
    assert_eq!(field(&out, "ref"), first, "the newest ref is named");
    assert_eq!(r.git(&["for-each-ref", "--format=%(refname)", "refs/monk/u/"]), "refs/monk/u/1\n");
}

#[test]
fn a_snap_of_a_clean_tree_makes_no_ref() {
    let r = Repo::new();
    let out = r.snap(&["--task", "c"]);
    assert_eq!(out.trim(), "{\"ref\":null,\"clean\":true}");
    assert_eq!(r.git(&["for-each-ref", "refs/monk/"]), "", "no ref is made");
}

#[test]
fn snap_help_names_the_one_file_count_rule() {
    let r = Repo::new();
    let o = r.monk(&["snap", "--help"]);
    let text = String::from_utf8_lossy(&o.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains("a rename counts once"), "{text}");
}

#[test]
fn stage_then_snap_again_makes_a_new_ref_with_the_new_index() {
    let r = Repo::new();
    r.write("a.txt", "edit\n");
    assert_eq!(field(&r.snap(&["--task", "ix2"]), "ref"), "refs/monk/ix2/1");
    r.git(&["add", "a.txt"]);
    let out = r.snap(&["--task", "ix2"]);
    assert_eq!(field(&out, "ref"), "refs/monk/ix2/2", "{out}");
    assert_eq!(r.git(&["show", "refs/monk/ix2/2^2:a.txt"]), "edit\n", "the staged state is the second parent");
}

/// A GitHub-token shaped string made at run time from the clock, so no fixed key sits in the source.
fn generated_token() -> String {
    const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
    let mut s = String::from("ghp_");
    for _ in 0..36 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.push(ALPHA[(x % ALPHA.len() as u64) as usize] as char);
    }
    s
}

#[test]
fn a_secret_staged_then_removed_from_disk_keeps_the_index_out() {
    if Command::new("gitleaks").arg("version").output().is_err() {
        assert!(
            std::env::var("MONK_REQUIRE_GITLEAKS").is_err(),
            "MONK_REQUIRE_GITLEAKS is set and gitleaks is missing"
        );
        eprintln!("gitleaks is not installed: test skipped");
        return;
    }
    let r = Repo::new();
    let token = generated_token();
    r.write("keys.txt", &format!("token = {token}\n"));
    r.git(&["add", "keys.txt"]);
    let blob = r.git(&["rev-parse", ":keys.txt"]).trim().to_string();
    // The working file loses the token. Only the index still holds it.
    r.write("keys.txt", "gone\n");
    let o = r.run(BIN, &["snap", "--task", "sec"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(out.contains("\"index\":\"skipped\"") && out.contains("\"index_skipped_reason\":\"secret\""), "{out}");
    assert!(out.contains("{\"path\":\"keys.txt\",\"reason\":\"secret (staged)\"}"), "{out}");
    let rf = field(&out, "ref");
    let parent2 = r.run("git", &["rev-parse", "-q", "--verify", &format!("{rf}^2")]);
    assert!(!parent2.status.success(), "no index parent for this snapshot");
    let reach = r.git(&["rev-list", "--objects", "--glob=refs/monk/*"]);
    assert!(!reach.contains(&blob), "the token blob is reachable from refs/monk");
    assert!(!reach.contains(&blob[..12]), "the token blob is reachable from refs/monk");
}
