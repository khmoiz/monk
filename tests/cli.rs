//! The binary: version and the clap usage error.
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
fn unknown_subcommand_is_the_usage_error_2() {
    let usage = Command::new(BIN).arg("no-such-subcommand").output().unwrap();
    assert_eq!(usage.status.code(), Some(2), "clap usage error");
}
