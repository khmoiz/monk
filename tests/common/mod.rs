//! Scratch repos in the temp folder for the integration tests. Names and paths are invented.
#![allow(dead_code)] // Each test file uses a different part.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

pub const BIN: &str = env!("CARGO_BIN_EXE_monk");

/// A scratch repo. Drop removes it.
pub struct Repo(pub PathBuf);

impl Drop for Repo {
    fn drop(&mut self) {
        #[cfg(unix)] // A test can make the object folder read-only. Give write access back first.
        let _ = Command::new("chmod").args(["-R", "u+w"]).arg(&self.0).output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn env(c: &mut Command, root: &Path) {
    let cfg = root.join("gitconfig");
    let _ = fs::write(&cfg, "");
    // The temp folder of every child is a scratch folder, so the snap sweep never touches the real one.
    let tmp = root.join("tmp");
    let _ = fs::create_dir_all(&tmp);
    c.env("TMPDIR", tmp).env("GIT_CONFIG_GLOBAL", cfg).env("GIT_CONFIG_NOSYSTEM", "1");
    for (k, v) in [("NAME", "Test Person"), ("EMAIL", "test@example.invalid")] {
        c.env(format!("GIT_AUTHOR_{k}"), v).env(format!("GIT_COMMITTER_{k}"), v);
    }
}

impl Repo {
    pub fn new() -> Repo {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("monk-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst));
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(root.join("w")).unwrap();
        let r = Repo(root);
        r.git(&["init", "-q", "-b", "main"]);
        r.write(".gitignore", "*.log\n");
        r.write("a.txt", "one\n");
        r.git(&["add", "-A"]);
        r.git(&["commit", "-q", "-m", "first"]);
        r
    }
    pub fn dir(&self) -> PathBuf {
        self.0.join("w")
    }
    pub fn write(&self, f: &str, s: &str) {
        fs::write(self.dir().join(f), s).unwrap();
    }
    pub fn cmd(&self, prog: &str, args: &[&str]) -> Command {
        let mut c = Command::new(prog);
        c.args(args).current_dir(self.dir());
        env(&mut c, &self.0);
        c
    }
    pub fn run(&self, prog: &str, args: &[&str]) -> Output {
        self.cmd(prog, args).output().unwrap()
    }
    pub fn git(&self, args: &[&str]) -> String {
        let o = self.run("git", args);
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
    pub fn monk(&self, args: &[&str]) -> Output {
        self.run(BIN, args)
    }
    pub fn snap(&self, args: &[&str]) -> String {
        let o = self.run(BIN, &[&["snap", "--allow-no-scan"][..], args].concat());
        assert!(o.status.success(), "snap: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
}

pub fn field(json: &str, key: &str) -> String {
    let start = json.find(&format!("\"{key}\":\"")).unwrap() + key.len() + 4;
    json[start..start + json[start..].find('"').unwrap()].to_string()
}

pub fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
