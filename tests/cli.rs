//! The binary: version, and the subcommands that exit 2 until they are built.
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
fn unbuilt_subcommands_exit_2_with_not_built_yet() {
    for sub in ["snap", "restore", "brief", "log"] {
        let out = Command::new(BIN).arg(sub).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "subcommand {sub}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(err.contains("not built yet"), "subcommand {sub}: {err}");
    }
}
