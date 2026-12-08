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

/// `check` checks the file's whole package. `examples/offline.nolos` does not compile until M8,
/// so linearity and exhaustiveness do not run, and `check` says so and exits 1 (ADR-0038), with
/// nothing to report about `p2p` itself.
#[test]
fn check_p2p_reports_the_checks_offline_stops() {
    let out = nolos(&["check", "examples/p2p.nolos"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("note[N0916]"), "{err}");
    assert!(err.contains("`examples/offline.nolos` has errors"), "{err}");
    assert!(!err.contains("error["), "{err}");
}

/// Session step bodies are checked (ADR-0052): `merchant_pay` gets no N0004, which is retired,
/// and no error of its own; only offline.nolos's N0916 stops the package.
#[test]
fn check_checks_session_bodies() {
    let out = nolos(&["check", "examples/merchant_pay.nolos"]);
    let err = stderr(&out);
    assert!(!err.contains("N0004"), "{err}");
    assert!(!err.contains("error["), "{err}");
    assert!(err.contains("`examples/offline.nolos` has errors"), "{err}");
}

/// ADR-0038: `leaks` drops a hold (N0102), which only linearity sees. While `broken` has a type
/// error, linearity does not run: `check` of `leaks` alone must not exit 0, and says why.
#[test]
fn check_never_exits_0_with_linearity_skipped() {
    let out = nolos(&["check", "tests/cli/skipped_checks/leaks.nolos"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("note[N0916]"), "{err}");
    assert!(
        err.contains("skipped_checks/broken.nolos` has errors"),
        "{err}"
    );
    assert!(
        !err.contains("error[N0301]"),
        "only the requested file's errors are shown: {err}"
    );
    // Once `broken` is not part of what is compiled, linearity runs and finds the leak.
    let out = out_dir("skipped-leaks");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "tests/cli/skipped_checks/leaks.nolos",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    let err = stderr(&run);
    assert_eq!(run.status.code(), Some(1), "{err}");
    assert!(err.contains("error[N0102]"), "{err}");
    assert!(!err.contains("N0916"), "{err}");
}

/// `build` of the whole two-module package prints the type error and the note, and exits 1.
#[test]
fn build_never_exits_0_with_linearity_skipped() {
    let out = out_dir("skipped-build");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "tests/cli/skipped_checks",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    let err = stderr(&run);
    assert_eq!(run.status.code(), Some(1), "{err}");
    assert!(err.contains("error[N0301]"), "{err}");
    assert!(err.contains("note[N0916]"), "{err}");
    assert!(!out.exists());
}

/// N0915: `nolos build` requires a `nolos.toml` (ADR-0026, ADR-0038).
#[test]
fn build_requires_nolos_toml() {
    let out = out_dir("no-config");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "tests/corpus/03_fee_never_credited.nolos",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    let err = stderr(&run);
    assert_eq!(run.status.code(), Some(1), "{err}");
    assert!(err.contains("error[N0915]"), "{err}");
    assert!(!out.exists());
}

/// A directory is a package; its modules import each other.
#[test]
fn check_accepts_a_directory() {
    let out = nolos(&["check", "tests/check/pass/package"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn check_reports_resolution_errors_with_exit_1() {
    let out = nolos(&["check", "tests/check/fail/N0001_unknown_names.nolos"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("error[N0001]: unknown name `amont`"));
    assert!(stderr(&out).contains("did you mean `amount`?"));
}

/// N0907 and N0908 come from the package's nolos.toml.
#[test]
fn check_compares_accounts_with_nolos_toml() {
    let out = nolos(&["check", "tests/check/fail/N0907_N0908_accounts"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("error[N0907]"));
    assert!(stderr(&out).contains("error[N0908]"));
}

/// A malformed nolos.toml is a diagnostic (N0909), not a crash or a plain message.
#[test]
fn check_reports_a_malformed_nolos_toml() {
    let out = nolos(&["check", "tests/check/fail/N0909_malformed_toml"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("error[N0909]: nolos.toml is not valid TOML"));
}

/// The dialect is chosen by extension, and only the compiler's prelude may use it.
#[test]
fn check_refuses_signature_files() {
    for path in [
        "tests/check/fail/N0910_signature_file",
        "tests/check/fail/N0910_signature_file/my_prelude.sig.nolos",
    ] {
        let out = nolos(&["check", path]);
        assert_eq!(out.status.code(), Some(1), "{path}");
        assert!(stderr(&out).contains("error[N0910]"), "{path}");
    }
}

#[test]
fn check_reports_unreadable_files_with_exit_1() {
    let out = nolos(&["check", "examples/does_not_exist.nolos"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("cannot read `examples/does_not_exist.nolos`"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn other_commands_are_not_implemented_with_exit_2() {
    let cases: &[&[&str]] = &[&[
        "build",
        "examples/p2p.nolos",
        "--target",
        "kotlin",
        "--out",
        "out",
    ]];
    for args in cases {
        let out = nolos(args);
        assert_eq!(out.status.code(), Some(2), "nolos {args:?}");
        assert!(stderr(&out).contains("not implemented"), "nolos {args:?}");
    }
}

/// `nolos lsp` speaks the protocol on stdio (ADR-0055): it answers `initialize` with its
/// capabilities, and exits 0 after `shutdown` and `exit`.
#[test]
fn lsp_serves_stdio_until_shutdown() {
    use std::io::Write;
    use std::process::Stdio;
    let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#,
        r#"{"jsonrpc":"2.0","method":"exit"}"#,
    ]
    .map(frame)
    .concat();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nolos"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains(r#""hoverProvider":true"#), "{text}");
    assert!(text.contains(r#""definitionProvider":true"#), "{text}");
    assert!(text.contains(r#""id":2"#), "{text}");
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `nolos test` runs `@test` functions on the simulator (ADR-0047): `examples/tests.nolos`
/// passes unchanged, with one line per test.
#[test]
fn test_runs_tests_nolos() {
    let out = nolos(&["test", "examples/tests.nolos"]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}{}", stderr(&out));
    assert!(
        text.contains("PASS tests::cash_out_survives_late_success"),
        "{text}"
    );
    assert!(text.contains("1 passed, 0 failed"), "{text}");
}

/// A file without `@test` functions: each flow runs with fixture arguments, once per
/// `--simulate` fault (ADR-0047 decision 11).
#[test]
fn test_simulates_the_flows_of_a_file_without_tests() {
    let out = nolos(&[
        "test",
        "examples/p2p.nolos",
        "--simulate",
        "timeout,late_success,crash_after(2)",
    ]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}{}", stderr(&out));
    for fault in ["timeout", "late_success", "crash_after(2)"] {
        assert!(text.contains(&format!("PASS p2p::p2p [{fault}]")), "{text}");
    }
}

/// A failure exits 1: here two faults on one facet (ADR-0047 decision 7), and an unknown fault.
#[test]
fn test_exits_1_on_a_failure() {
    let out = nolos(&[
        "test",
        "examples/tests.nolos",
        "--simulate",
        "http_5xx_but_done",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stdout(&out)
            .contains("FAIL tests::cash_out_survives_late_success [http_5xx_but_done]: fault:"),
        "{}",
        stdout(&out)
    );
    let out = nolos(&["test", "examples/p2p.nolos", "--simulate", "no_such_fault"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no fault `no_such_fault`"),
        "{}",
        stderr(&out)
    );
}

/// `forged_callback(kind)` (ADR-0069): on adapters that sign their callbacks every forgery is
/// refused and the flows pass; on a built-in adapter, which does not call back, it fails loudly;
/// a missing or unknown kind is an error.
#[test]
fn test_simulates_forged_callbacks() {
    let kinds = "forged_callback(wrong_signature),forged_callback(wrong_key),\
                 forged_callback(other_binding),forged_callback(replay)";
    let out = nolos(&[
        "test",
        "tests/packages/callbacks/pay.nolos",
        "--simulate",
        kinds,
    ]);
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}{}", stderr(&out));
    assert!(text.contains("24 passed, 0 failed"), "{text}");
    let out = nolos(&[
        "test",
        "examples/p2p.nolos",
        "--simulate",
        "forged_callback(replay)",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).contains("did not apply"), "{}", stdout(&out));
    for bad in ["forged_callback", "forged_callback(nope)"] {
        let out = nolos(&["test", "examples/p2p.nolos", "--simulate", bad]);
        assert_eq!(out.status.code(), Some(1), "{bad}");
        assert!(
            stderr(&out).contains("forged_callback"),
            "{bad}: {}",
            stderr(&out)
        );
    }
}

/// `nolos build --target ts` writes the module, the barrel and the manifest (ADR-0036).
#[test]
fn build_writes_typescript() {
    let out = std::env::temp_dir().join(format!("nolos-build-{}", std::process::id()));
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "examples/p2p.nolos",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    let code = std::fs::read_to_string(out.join("p2p.ts")).unwrap();
    assert!(!code.contains("NOT CRASH-SAFE"), "{code}");
    assert!(code.contains("export const segments"), "{code}");
    assert!(code.contains("export async function p2p("), "{code}");
    assert!(out.join("index.ts").exists() && out.join("nolos.manifest.json").exists());
    std::fs::remove_dir_all(&out).unwrap();
}

/// A package with its own adapter file (ADR-0062): `build` writes that adapter's client,
/// `test` runs its flows on the simulator against it, and `ir` names it by its import path.
#[test]
fn a_package_adapter_builds_tests_and_lowers() {
    let out = out_dir("user-adapter");
    let dir = out.to_string_lossy().into_owned();
    let file = "tests/packages/user_adapter/pay.nolos";
    let run = nolos(&["build", file, "--target", "ts", "--out", &dir]);
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    let client = std::fs::read_to_string(out.join("rails/gsma_cm.ts")).unwrap();
    assert!(client.contains("adapter: \"GsmaMM_v1_2_CM\""), "{client}");
    std::fs::remove_dir_all(&out).unwrap();

    let run = nolos(&["test", file, "--simulate", "timeout,late_success"]);
    let text = String::from_utf8_lossy(&run.stdout).into_owned();
    assert_eq!(run.status.code(), Some(0), "{text}{}", stderr(&run));
    assert!(text.contains("PASS pay::collect [late_success]"), "{text}");

    let run = nolos(&["ir", file]);
    let text = String::from_utf8_lossy(&run.stdout).into_owned();
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    assert!(
        text.contains("rail pay::Momo : rails::gsma_cm::GsmaMM_v1_2_CM"),
        "{text}"
    );
}

/// A temporary output directory for one test.
fn out_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("nolos-{name}-{}", std::process::id()))
}

/// Several files of one package are built together: `tests.nolos` uses `cash_out`'s flow.
#[test]
fn build_lowers_several_files_together() {
    let out = out_dir("build-several");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "examples/cash_out.nolos",
        "examples/tests.nolos",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    assert_eq!(run.status.code(), Some(0), "{}", stderr(&run));
    for f in ["cash_out.ts", "tests.ts", "index.ts", "nolos.manifest.json"] {
        assert!(out.join(f).exists(), "no {f}");
    }
    let index = std::fs::read_to_string(out.join("index.ts")).unwrap();
    assert!(
        index.contains("cash_out") && index.contains("tests"),
        "{index}"
    );
    std::fs::remove_dir_all(&out).unwrap();
}

/// `nolos build` checks house accounts against `nolos.toml`, like `check` (ADR-0026).
#[test]
fn build_compares_accounts_with_nolos_toml() {
    let out = out_dir("build-accounts");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "tests/check/fail/N0907_N0908_accounts",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    assert_eq!(run.status.code(), Some(1), "{}", stderr(&run));
    assert!(stderr(&run).contains("error[N0907]"), "{}", stderr(&run));
    assert!(stderr(&run).contains("error[N0908]"), "{}", stderr(&run));
    assert!(!out.exists(), "nothing is written when the build fails");
}

/// One output directory holds one package.
#[test]
fn build_refuses_files_of_two_packages() {
    let out = out_dir("build-two");
    let dir = out.to_string_lossy().into_owned();
    let run = nolos(&[
        "build",
        "examples/p2p.nolos",
        "tests/check/pass/package",
        "--target",
        "ts",
        "--out",
        &dir,
    ]);
    assert_eq!(run.status.code(), Some(1));
    assert!(stderr(&run).contains("another package"), "{}", stderr(&run));
}

/// `nolos ir` prints the verified `.kir` of a file.
#[test]
fn ir_prints_a_file() {
    let out = nolos(&["ir", "examples/p2p.nolos"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("module p2p"), "{text}");
    assert!(text.contains("checkpoint #seg_1"), "{text}");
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

/// ADR-0054: `nolos fmt --check` passes on the formatted examples and adapters, and fails, naming
/// the file and changing nothing, on one that is not formatted; `nolos fmt` then formats it.
#[test]
fn fmt_checks_and_formats() {
    let out = nolos(&["fmt", "--check", "examples", "rails"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let dir = std::env::temp_dir().join(format!("nolos-fmt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("messy.nolos");
    let messy = "flow f(a:Amount<XAF,0>)->Result<(),Insufficient>{\n    Ok(())  // done\n}\n";
    std::fs::write(&file, messy).unwrap();
    let path = file.to_str().unwrap();
    let out = nolos(&["fmt", "--check", path]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("messy.nolos"));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        messy,
        "--check changes nothing"
    );
    let out = nolos(&["fmt", path]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "flow f(a: Amount<XAF, 0>) -> Result<(), Insufficient> {\n  Ok(()) // done\n}\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
