//! The binary: version, and the subcommand that exits 3 until it is built.
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_monk");

#[test]
fn version_prints_the_crate_version() {
    let out = Command::new(BIN).arg("--version").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.trim(), format!("monk {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn unbuilt_subcommands_exit_3_not_the_usage_error_2() {
    let out = Command::new(BIN).arg("brief").output().unwrap();
    assert_eq!(out.status.code(), Some(3), "subcommand brief");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("not built yet"), "subcommand brief: {err}");
    let usage = Command::new(BIN).arg("no-such-subcommand").output().unwrap();
    assert_eq!(usage.status.code(), Some(2), "clap usage error");
}
