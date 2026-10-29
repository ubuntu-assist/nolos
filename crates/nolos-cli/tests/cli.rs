//! End-to-end tests of the `nolos` binary.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn nolos(args: &[&str]) -> Output {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    Command::new(env!("CARGO_BIN_EXE_nolos"))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// M0 acceptance criterion (`docs/11-roadmap.md`).
#[test]
fn check_p2p_is_not_implemented_with_exit_2() {
    let out = nolos(&["check", "examples/p2p.nolos"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not implemented"));
}

#[test]
fn check_accepts_a_directory() {
    let out = nolos(&["check", "examples"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not implemented"));
}

#[test]
fn check_reports_unreadable_files_with_exit_1() {
    let out = nolos(&["check", "examples/does_not_exist.nolos"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("cannot read `examples/does_not_exist.nolos`"));
}

#[test]
fn other_commands_are_not_implemented_with_exit_2() {
    let cases: &[&[&str]] = &[
        &[
            "build",
            "examples/p2p.nolos",
            "--target",
            "ts",
            "--out",
            "out",
        ],
        &[
            "test",
            "examples/p2p.nolos",
            "--simulate",
            "timeout,late_success",
        ],
        &["fmt", "examples", "--check"],
        &["ir", "examples/p2p.nolos"],
        &["lsp"],
    ];
    for args in cases {
        let out = nolos(args);
        assert_eq!(out.status.code(), Some(2), "nolos {args:?}");
        assert!(stderr(&out).contains("not implemented"), "nolos {args:?}");
    }
}

#[test]
fn explain_prints_the_long_form_doc() {
    let expected = include_str!("../../../docs/diagnostics/N0102.md");
    for code in ["N0102", "n0102"] {
        let out = nolos(&["explain", code]);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }
}

#[test]
fn explain_unknown_code_exits_1() {
    let out = nolos(&["explain", "N9999"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("no explanation for `N9999`"));
}

#[test]
fn usage_errors_exit_1_not_2() {
    assert_eq!(nolos(&[]).status.code(), Some(1));
    assert_eq!(
        nolos(&["build", "x.nolos", "--target", "rust", "--out", "o"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(nolos(&["--help"]).status.code(), Some(0));
}
