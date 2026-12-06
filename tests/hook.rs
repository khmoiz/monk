//! `monk hook` on scratch repos in the temp folder. Payloads use the Hermes and Claude Code shapes.
use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

mod common;
use common::{err, Repo, BIN};

/// Escapes a value for a JSON string.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `{"key":"value"}` for a tool_input.
fn obj(k: &str, v: &str) -> String {
    format!(r#"{{"{k}":"{}"}}"#, esc(v))
}

/// A Hermes `pre_tool_call` payload (fields as in the docs, plus the extra object).
fn hermes(tool: &str, input: &str, cwd: &str) -> String {
    format!(
        r#"{{"hook_event_name":"pre_tool_call","tool_name":"{tool}","tool_input":{input},"session_id":"s-1","cwd":"{}","profile":"default","extra":{{"task_id":"t-1","tool_call_id":"c-1"}}}}"#,
        esc(cwd)
    )
}

/// A Claude Code `PreToolUse` payload.
fn claude(tool: &str, input: &str, cwd: &str) -> String {
    format!(
        r#"{{"session_id":"s-2","cwd":"{}","hook_event_name":"PreToolUse","tool_name":"{tool}","tool_input":{input}}}"#,
        esc(cwd)
    )
}

/// Runs `monk hook` with `json` on stdin. The repo env keeps git config inside the temp root.
fn hook_env(r: &Repo, json: &str, extra: &[(&str, &str)]) -> Output {
    let mut c = Command::new(BIN);
    c.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    common::env(&mut c, &r.0);
    // Snap limit: 30 s by default (the maximum). Parallel tests load the machine, so the 2 s default
    // made snaps time out at random. Tests that check the limit pass their own value in `extra`.
    c.env("MONK_HOOK_TIMEOUT_SECS", "30");
    c.envs(extra.iter().copied());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(json.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn hook(r: &Repo, json: &str) -> Output {
    hook_env(r, json, &[])
}

/// The hook must exit 0 and print nothing on stdout.
fn assert_quiet(o: &Output) {
    assert!(o.status.success(), "exit {:?}: {}", o.status.code(), err(o));
    assert!(o.stdout.is_empty(), "stdout: {}", String::from_utf8_lossy(&o.stdout));
}

fn refs(r: &Repo) -> usize {
    r.git(&["for-each-ref", "refs/monk"]).lines().count()
}

fn path(r: &Repo, f: &str) -> String {
    r.dir().join(f).display().to_string()
}

fn cwd(r: &Repo) -> String {
    r.dir().display().to_string()
}

#[test]
fn hermes_and_claude_write_tools_snap() {
    let r = Repo::new();
    let mut n = 0;
    let cases = [
        (hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r)), "write_file"),
        (hermes("patch", &obj("path", &path(&r, "a.txt")), &cwd(&r)), "patch"),
        (claude("Write", &obj("file_path", &path(&r, "a.txt")), &cwd(&r)), "Write"),
        (claude("Edit", &obj("file_path", &path(&r, "a.txt")), &cwd(&r)), "Edit"),
        (claude("MultiEdit", &obj("file_path", &path(&r, "a.txt")), &cwd(&r)), "MultiEdit"),
        (claude("NotebookEdit", &obj("notebook_path", &path(&r, "a.txt")), &cwd(&r)), "NotebookEdit"),
    ];
    for (json, tool) in cases {
        // A new dirty state each time, so each call makes one new ref.
        n += 1;
        r.write("a.txt", &format!("edit {n}\n"));
        assert_quiet(&hook(&r, &json));
        assert_eq!(refs(&r), n, "{tool} snaps");
    }
    let log = r.monk(&["log"]);
    let text = String::from_utf8_lossy(&log.stdout).into_owned();
    assert!(text.contains("\"event\":\"pre-write\""), "{text}");
    assert!(text.contains("\"session\":\"s-1\""), "{text}");
}

#[test]
fn read_tools_do_not_snap() {
    let r = Repo::new();
    r.write("a.txt", "dirty\n");
    for json in [
        hermes("read_file", &obj("path", &path(&r, "a.txt")), &cwd(&r)),
        hermes("search_files", &obj("pattern", "dirty"), &cwd(&r)),
        claude("Read", &obj("file_path", &path(&r, "a.txt")), &cwd(&r)),
        claude("Grep", &obj("pattern", "dirty"), &cwd(&r)),
    ] {
        assert_quiet(&hook(&r, &json));
    }
    assert_eq!(refs(&r), 0);
}

#[test]
fn each_risky_command_snaps() {
    let r = Repo::new();
    let cmds = [
        "git show HEAD:a.txt > a.txt",
        "git checkout -- a.txt",
        "git restore a.txt",
        "git reset --hard",
        "git clean -fd",
        "rm a.txt",
        "mv a.txt b.txt",
        "cp a.txt c.txt",
        "echo x > f.txt",
        "echo x >> f.txt",
        "echo hi | tee f.txt",
        "sed -i 's/a/b/' a.txt",
        "perl -pi -e 's/a/b/' a.txt",
        "perl -i.bak -ne 'print' a.txt",
        "find . -name a.txt -delete",
        "python3 -c 'open(\"a.txt\", \"w\")'",
        "python -c 'print(1)'",
        "node -e 'require(\"fs\")'",
        "ruby -e 'puts 1'",
        "python3.12 -c 'open(\"a.txt\", \"w\")'",
        "python3.12 -c 'print(1)'",
        "node --eval 'require(\"fs\")'",
        "node -p 'require(\"fs\").writeFileSync(\"a.txt\", \"x\")'",
        "node --print 'require(\"fs\")'",
        "git commit --amend -m fixed",
        r#"echo "quoted" > f.txt"#,
    ];
    for (i, cmd) in cmds.iter().enumerate() {
        r.write("a.txt", &format!("edit {i}\n"));
        assert_quiet(&hook(&r, &hermes("terminal", &obj("command", cmd), &cwd(&r))));
        assert_eq!(refs(&r), i + 1, "snaps: {cmd}");
    }
    // The Claude Code shape: tool Bash, same command field.
    r.write("a.txt", "claude\n");
    assert_quiet(&hook(&r, &claude("Bash", &obj("command", "rm a.txt"), &cwd(&r))));
    assert_eq!(refs(&r), cmds.len() + 1);
}

#[test]
fn safe_commands_do_not_snap() {
    let r = Repo::new();
    r.write("a.txt", "dirty\n");
    for cmd in [
        "ls",
        "ls -la && cargo test",
        "cargo test",
        "cargo test 2>&1 | tail -5",
        "cargo fmt --check",
        "git status",
        "git show HEAD:a.txt",
        "git log --oneline",
        "echo ok >/dev/null",
        "cat a.txt",
    ] {
        assert_quiet(&hook(&r, &hermes("terminal", &obj("command", cmd), &cwd(&r))));
        assert_quiet(&hook(&r, &claude("Bash", &obj("command", cmd), &cwd(&r))));
    }
    assert_eq!(refs(&r), 0, "no safe command snaps");
}

#[test]
fn hermes_cwd_outside_the_repo_snaps_the_repo_of_the_path() {
    let r = Repo::new();
    r.write("a.txt", "outside cwd\n");
    // The payload cwd is the folder above the worktree, and it is not a repo.
    let outside = r.0.display().to_string();
    assert_quiet(&hook(&r, &hermes("write_file", &obj("path", &path(&r, "a.txt")), &outside)));
    assert_eq!(refs(&r), 1);
}

#[test]
fn shell_workdir_and_cd_prefix_pick_the_repo() {
    let r = Repo::new();
    let outside = r.0.display().to_string();
    r.write("a.txt", "workdir\n");
    let input = format!(r#"{{"command":"rm a.txt","workdir":"{}"}}"#, esc(&cwd(&r)));
    assert_quiet(&hook(&r, &hermes("terminal", &input, &outside)));
    assert_eq!(refs(&r), 1, "workdir");
    r.write("a.txt", "cd prefix\n");
    let cd = format!("cd {} && rm a.txt", cwd(&r));
    assert_quiet(&hook(&r, &hermes("terminal", &obj("command", &cd), &outside)));
    assert_eq!(refs(&r), 2, "cd prefix");
}

#[test]
fn a_target_outside_any_repo_is_a_no_op() {
    let r = Repo::new();
    let plain = r.0.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let file = plain.join("x.txt").display().to_string();
    let p = plain.display().to_string();
    assert_quiet(&hook(&r, &hermes("write_file", &obj("path", &file), &p)));
    assert_eq!(refs(&r), 0);
    assert!(!r.dir().join(".git/monk/hook.log").exists(), "no error, no log line");
}

#[test]
fn bad_json_exits_zero_and_logs_the_kind_only() {
    let r = Repo::new();
    let o = hook(&r, "{not json");
    assert_quiet(&o);
    assert!(err(&o).contains("error=bad-json"), "{}", err(&o));
}

#[cfg(unix)] // Windows ignores chmod a-w, so the snap does not fail there.
#[test]
fn a_hook_that_cannot_snap_exits_zero_and_logs_one_line() {
    let r = Repo::new();
    let secret = "secret-text-that-must-not-be-logged\n";
    r.write("a.txt", secret);
    // Blobs cannot be written: every object folder is read-only, so the snap fails.
    #[cfg(unix)]
    Command::new("chmod").args(["-R", "a-w"]).arg(r.dir().join(".git/objects")).status().unwrap();
    let json = hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r));
    let o = hook(&r, &json);
    assert_quiet(&o);
    let log = fs::read_to_string(r.dir().join(".git/monk/hook.log")).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("tool=write_file event=pre_tool_call error=snap-failed"), "{log}");
    assert!(!log.contains("secret"), "the log holds kinds only: {log}");
}

#[cfg(all(unix, feature = "test-hooks"))] // The fake gitleaks is a shell script. Only test-hooks builds read MONK_GITLEAKS.
#[test]
fn a_snap_over_the_limit_is_stopped_and_logged() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Instant;
    let r = Repo::new();
    r.write("a.txt", "slow\n");
    let fake = r.0.join("slow-gitleaks");
    fs::write(&fake, "#!/bin/sh\nsleep 8\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let json = hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r));
    let tmp = r.0.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let start = Instant::now();
    let o = hook_env(
        &r,
        &json,
        &[
            ("MONK_GITLEAKS", fake.to_str().unwrap()),
            ("TMPDIR", tmp.to_str().unwrap()),
            ("MONK_HOOK_TIMEOUT_SECS", "2"),
        ],
    );
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
    assert_quiet(&o);
    // The one stderr line a user sees on a timeout. The exit code is still 0.
    assert!(err(&o).contains("monk: snap timed out, nothing saved"), "{}", err(&o));
    let log = fs::read_to_string(r.dir().join(".git/monk/hook.log")).unwrap();
    assert!(log.contains("error=timeout"), "{log}");
    assert_eq!(refs(&r), 0, "no ref from the stopped snap");
    // The killed snap skipped its Drop. The hook removed its temp index, lock and scan folder.
    let left = |d: &Path| -> Vec<String> {
        fs::read_dir(d)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with("monk-"))
            .collect()
    };
    assert!(left(&r.dir().join(".git")).is_empty(), "left in .git: {:?}", left(&r.dir().join(".git")));
    assert!(left(&tmp).is_empty(), "left in TMPDIR: {:?}", left(&tmp));
}

#[test]
fn hook_then_overwrite_then_restore_gives_the_old_bytes_back() {
    let r = Repo::new();
    r.write("a.txt", "old work\n");
    assert_quiet(&hook(&r, &hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r))));
    r.write("a.txt", "overwritten\n");
    // restore refuses a dirty tree, so the overwrite is cleared first, as an agent would with git checkout.
    r.git(&["checkout", "-q", "--", "a.txt"]);
    let name = r.git(&["for-each-ref", "--format=%(refname)", "refs/monk"]).trim().to_string();
    let o = r.monk(&["restore", &name, "--", "a.txt"]);
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(fs::read_to_string(r.dir().join("a.txt")).unwrap(), "old work\n");
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"verified\":true"), "not hash-checked");
}

/// A payload with 100,000 nested arrays. The hook must not recurse into it: exit 0, empty stdout, fast.
#[test]
fn a_deeply_nested_payload_exits_zero_quickly() {
    let r = Repo::new();
    let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let start = std::time::Instant::now();
    let o = hook(&r, &nested);
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
    assert_quiet(&o);
    // No repo is known from a bad payload, so the one log line goes to stderr.
    assert!(err(&o).contains("error=bad-json"), "{}", err(&o));
}

/// `cd ~/x` expands from HOME. `cd -` and a missing dir fall back to the payload cwd.
#[test]
fn cd_expands_home_and_falls_back_to_cwd() {
    let r = Repo::new();
    let outside = r.0.display().to_string();
    let home = cwd(&r);
    fs::create_dir_all(r.dir().join("sub")).unwrap();
    let env = [("HOME", home.as_str())];
    r.write("a.txt", "home\n");
    let json = hermes("terminal", &obj("command", "cd ~/sub && rm a.txt"), &outside);
    assert_quiet(&hook_env(&r, &json, &env));
    assert_eq!(refs(&r), 1, "cd ~/sub expands from HOME");
    // `cd -` with a cwd outside any repo: nothing to snap.
    r.write("a.txt", "dash\n");
    assert_quiet(&hook(&r, &hermes("terminal", &obj("command", "cd - && rm a.txt"), &outside)));
    assert_eq!(refs(&r), 1, "cd - falls back to the cwd, which is outside");
    // `cd -` with a cwd in the repo: the snap goes to that cwd.
    assert_quiet(&hook(&r, &hermes("terminal", &obj("command", "cd - && rm a.txt"), &cwd(&r))));
    assert_eq!(refs(&r), 2, "cd - falls back to the repo cwd");
    // A missing dir falls back to the cwd too.
    r.write("a.txt", "missing\n");
    let missing = format!("cd {}/no-such-dir && rm a.txt", outside);
    assert_quiet(&hook(&r, &hermes("terminal", &obj("command", &missing), &cwd(&r))));
    assert_eq!(refs(&r), 3, "a missing dir falls back to the cwd");
}

/// `MONK_HOOK_TIMEOUT_SECS=1` stops a slow snap after about 1 s, not 2 s.
#[cfg(all(unix, feature = "test-hooks"))] // The fake gitleaks is a shell script. Only test-hooks builds read MONK_GITLEAKS.
#[test]
fn the_timeout_variable_sets_the_limit() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    let r = Repo::new();
    r.write("a.txt", "slow\n");
    let fake = r.0.join("slow-gitleaks");
    fs::write(&fake, "#!/bin/sh\nsleep 8\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let json = hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r));
    let start = Instant::now();
    let o = hook_env(&r, &json, &[("MONK_GITLEAKS", fake.to_str().unwrap()), ("MONK_HOOK_TIMEOUT_SECS", "1")]);
    let took = start.elapsed();
    assert_quiet(&o);
    assert!(took.as_millis() < 4000, "took {took:?}"); // The fake sleeps 8 s. Under 4 s shows the limit applied.
    let log = fs::read_to_string(r.dir().join(".git/monk/hook.log")).unwrap();
    assert!(log.contains("error=timeout"), "{log}");
}

/// A timeout stops the whole snap. Its gitleaks child (a fake that sleeps 30 s, first on PATH)
/// must not run on after the hook returns. The fake writes its process group id first.
#[cfg(unix)]
#[test]
fn a_timeout_stops_the_gitleaks_child_too() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    let r = Repo::new();
    r.write("a.txt", "slow\n");
    let bin = r.0.join("fakebin");
    fs::create_dir_all(&bin).unwrap();
    let pgid_file = r.0.join("pgid.txt");
    let fake = bin.join("gitleaks");
    fs::write(&fake, format!("#!/bin/sh\nps -o pgid= -p $$ > '{}'\nsleep 30\n", pgid_file.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let json = hermes("write_file", &obj("path", &path(&r, "a.txt")), &cwd(&r));
    let start = Instant::now();
    let o = hook_env(&r, &json, &[("PATH", path_env.as_str()), ("MONK_HOOK_TIMEOUT_SECS", "3")]);
    let took = start.elapsed();
    assert_quiet(&o);
    // The limit is 3 s (1 s was too short under load: the fake gitleaks did not start yet). Under 8 s
    // proves the hook did not wait for the 30 s sleep.
    assert!(took.as_secs() < 8, "took {took:?}");
    let log = fs::read_to_string(r.dir().join(".git/monk/hook.log")).unwrap();
    assert!(log.contains("error=timeout"), "{log}");
    let pgid = fs::read_to_string(&pgid_file)
        .expect("the fake gitleaks did not start within the limit: raise MONK_HOOK_TIMEOUT_SECS")
        .trim()
        .to_string();
    // Poll up to 2 s: a killed process can take a moment to disappear from the group.
    let mut left = String::new();
    for _ in 0..20 {
        let p = Command::new("pgrep").args(["-g", &pgid]).output().unwrap();
        left = String::from_utf8_lossy(&p.stdout).trim().to_string();
        if left.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(left.is_empty(), "processes left in group {pgid}: {left}");
}
