//! `tests/check/`: name resolution end to end (ADR-0026).
//!
//! - `ok/`: each `.nolos` file, or directory (a package, maybe with a `nolos.toml`), resolves
//!   without errors. The snapshot is its HIR plus any notes.
//! - `err/`: each case reports at least one error, including every `N####` code in its name.
//!   The snapshot is the rendered diagnostics.
//! - `pending/`: negative tests whose code belongs to a later phase. They must start failing
//!   as soon as that phase is ticked on the roadmap.
//! - `examples/`: the canonical examples resolve without errors, except the files in
//!   [`SKIPPED_EXAMPLES`], and their HIR is snapshotted.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_diagnostics::{Diagnostic, Severity};
use nolos_driver::{discover, Config, SourceModule};
use nolos_span::SourceMap;

/// Examples that `nolos check` tests skip, each with the milestone and decision that explain
/// why (ADR-0026 settled point d).
const SKIPPED_EXAMPLES: &[(&str, &str)] = &[(
    "offline.nolos",
    "M8: its flows take and return the linear `Allowance`, which ADR-0023 H4 forbids in flow \
     signatures (N0309); `Allowance` returns at M8 with its own ADR (ADR-0024)",
)];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Run {
    hir: String,
    diagnostics: Vec<Diagnostic>,
    rendered: String,
}

/// Resolves `case`: a single file is a package of one module; a directory is a package.
/// File names in diagnostics are relative to `base`, so snapshots do not depend on the
/// checkout path.
fn run(case: &Path, base: &Path, skip: &[&str]) -> Run {
    let (modules, config) = if case.is_dir() {
        let package = discover(case).unwrap();
        (package.modules, package.config)
    } else {
        let stem = case.file_stem().unwrap().to_string_lossy().into_owned();
        (vec![(stem, case.to_path_buf())], None)
    };
    let display = |p: &Path| {
        p.strip_prefix(base)
            .unwrap_or(p)
            .display()
            .to_string()
            .replace('\\', "/")
    };
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, file) in &modules {
        let name = display(file);
        if skip.iter().any(|s| name.ends_with(s)) {
            continue;
        }
        let id = sources
            .add(name, fs::read_to_string(file).unwrap())
            .unwrap();
        inputs.push(SourceModule {
            path: path.clone(),
            file: id,
        });
    }
    let mut config_error = None;
    let config = config.and_then(|path| {
        let text = fs::read_to_string(&path).unwrap();
        let id = sources.add(display(&path), text.clone()).unwrap();
        Config::parse(id, &text)
            .map_err(|d| config_error = Some(*d))
            .ok()
    });
    let mut checked =
        nolos_driver::check(&sources, &inputs, config.as_ref(), &CurrencyTable::iso());
    checked.diagnostics.extend(config_error);
    let rendered = checked
        .diagnostics
        .iter()
        .map(|d| d.render(&sources).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    Run {
        hir: nolos_hir::print(&checked.package),
        diagnostics: checked.diagnostics,
        rendered,
    }
}

/// Every `.nolos` file and directory directly in `dir`, sorted.
fn cases(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() || p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    out.sort();
    out
}

fn case_name(case: &Path) -> String {
    case.file_stem().unwrap().to_string_lossy().into_owned()
}

/// The `N####` codes in a case name, e.g. `N0907_N0908_accounts`.
fn codes_in(name: &str) -> Vec<String> {
    name.split('_')
        .filter(|w| {
            w.len() == 5 && w.starts_with('N') && w[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

fn errors(run: &Run) -> Vec<&Diagnostic> {
    run.diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

fn snapshot(name: &str, content: &str) {
    insta::with_settings!({
        snapshot_path => root().join("tests/check/snapshots"),
        prepend_module_to_snapshot => false,
        omit_expression => true,
    }, {
        insta::assert_snapshot!(name, content);
    });
}

#[test]
fn ok_cases_resolve_without_errors() {
    let base = root().join("tests/check");
    for case in cases(&base.join("ok")) {
        let run = run(&case, &base, &[]);
        assert!(
            errors(&run).is_empty(),
            "{}:\n{}",
            case.display(),
            run.rendered
        );
        let mut content = run.hir;
        if !run.rendered.is_empty() {
            content.push('\n');
            content.push_str(&run.rendered);
        }
        snapshot(&format!("ok@{}", case_name(&case)), &content);
    }
}

#[test]
fn err_cases_report_their_codes() {
    let base = root().join("tests/check");
    for case in cases(&base.join("err")) {
        let name = case_name(&case);
        let run = run(&case, &base, &[]);
        assert!(!errors(&run).is_empty(), "{name}: no error reported");
        for code in codes_in(&name) {
            assert!(
                run.diagnostics.iter().any(|d| d.code.to_string() == code),
                "{name}: {code} not reported:\n{}",
                run.rendered
            );
        }
        snapshot(&format!("err@{name}"), &run.rendered);
    }
}

#[test]
fn examples_resolve_without_errors() {
    let base = root().join("examples");
    let skip: Vec<&str> = SKIPPED_EXAMPLES.iter().map(|(f, _)| *f).collect();
    let run = run(&base, &base, &skip);
    assert!(errors(&run).is_empty(), "{}", run.rendered);
    let mut content = run.hir;
    content.push('\n');
    content.push_str(&run.rendered);
    snapshot("examples", &content);
}

/// ADR-0026 settled point (d): a skip names its milestone and the decision behind it, and only
/// examples marked as M8 in `docs/12-examples.md` are skipped.
#[test]
fn skipped_examples_cite_m8_and_adr_0023_h4() {
    let doc = fs::read_to_string(root().join("docs/12-examples.md")).unwrap();
    for (file, reason) in SKIPPED_EXAMPLES {
        assert!(
            root().join("examples").join(file).is_file(),
            "{file} missing"
        );
        assert!(
            reason.contains("M8") && reason.contains("ADR-0023 H4"),
            "{file}: {reason}"
        );
        assert!(
            doc.contains(&format!("## {file} (M8)")),
            "{file} is not marked (M8) in docs/12-examples.md"
        );
    }
}

/// The section of the roadmap for milestone `m` (e.g. `M5`), up to the next `## ` heading.
fn roadmap_section(m: &str) -> String {
    let roadmap = fs::read_to_string(root().join("docs/11-roadmap.md")).unwrap();
    let start = roadmap
        .find(&format!("## {m} "))
        .unwrap_or_else(|| panic!("no {m} in the roadmap"));
    let rest = &roadmap[start + 3..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    rest[..end].to_owned()
}

/// ADR-0026 settled point (a): session step bodies are unchecked until M5, and this test fails
/// as soon as any M5 item is ticked while they still are, so the gap cannot stay silent.
#[test]
fn session_bodies_are_checked_once_m5_starts() {
    let base = root().join("examples");
    let run = run(&base.join("merchant_pay.nolos"), &base, &[]);
    let unchecked = run
        .diagnostics
        .iter()
        .any(|d| d.code.to_string() == "N0004");
    let m5_started = roadmap_section("M5").contains("- [x]");
    assert!(
        !(m5_started && unchecked),
        "M5 has started, but session step bodies are still not checked (N0004): resolve and \
         type-check them, then remove N0004 (ADR-0026 decision 11)"
    );
    // Until then the note must be there: a silently unchecked body is the failure mode.
    assert!(
        m5_started || unchecked,
        "N0004 is missing for merchant_pay.nolos"
    );
}

/// The M3 roadmap item that implements `code`, by code range (`09` §2), for pending cases.
fn phase_of(code: &str) -> &'static str {
    match &code[..3] {
        "N01" => "- [x] **Linearity (G1)**",
        "N03" => "- [x] Bidirectional type checker",
        _ => panic!("no pending phase for {code}: add its roadmap item to `phase_of`"),
    }
}

/// ADR-0026 decision 9 and settled point (g): the pending negative tests become real as soon
/// as the roadmap item of their code is ticked.
#[test]
fn pending_cases_fail_once_their_phase_exists() {
    let base = root().join("tests/check");
    let m3 = roadmap_section("M3");
    for case in cases(&base.join("pending")) {
        let name = case_name(&case);
        let run = run(&case, &base, &[]);
        let codes = codes_in(&name);
        assert!(!codes.is_empty(), "{name}: pending case without a code");
        for code in codes {
            let reported = run.diagnostics.iter().any(|d| d.code.to_string() == code);
            let phase = phase_of(&code);
            if m3.contains(phase) {
                assert!(
                    reported,
                    "{name}: `{phase}` is ticked on the roadmap, but {code} is not reported; \
                     implement it and move this case to tests/check/err/"
                );
            } else {
                // Until then the case must at least resolve, so it is ready to run.
                assert!(errors(&run).is_empty(), "{name}:\n{}", run.rendered);
            }
        }
    }
}
