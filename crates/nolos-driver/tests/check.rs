//! `tests/check/`: name resolution and type checking end to end (ADR-0026, ADR-0027).
//!
//! - `pass/`: each `.nolos` file, or directory (a package, maybe with a `nolos.toml`), checks
//!   without errors. The snapshot is its HIR, the type of every local, and any notes.
//! - `fail/`: each case reports at least one error, including every `N####` code in its name.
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
    types: String,
    diagnostics: Vec<Diagnostic>,
    rendered: String,
}

/// Resolves `case`: a single file is a package of one module; a directory is a package.
/// File names in diagnostics are relative to `base`, so snapshots do not depend on the
/// checkout path.
fn run(case: &Path, base: &Path, skip: &[&str]) -> Run {
    let (modules, config, signature_files) = if case.is_dir() {
        let package = discover(case).unwrap();
        (package.modules, package.config, package.signature_files)
    } else {
        let stem = case.file_stem().unwrap().to_string_lossy().into_owned();
        (vec![(stem, case.to_path_buf())], None, Vec::new())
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
        let mut config = Config::parse(id, &text)
            .map_err(|d| config_error = Some(*d))
            .ok()?;
        // The package's own adapter files (ADR-0062), named relative to `base` too.
        let relative = PathBuf::from(display(case));
        nolos_driver::read_adapters(&mut config, &relative, &mut sources, &|p| {
            fs::read_to_string(base.join(p))
        });
        Some(config)
    });
    let mut signature_errors = Vec::new();
    for path in &signature_files {
        let id = sources.add(display(path), String::new()).unwrap();
        signature_errors.push(nolos_driver::signature_file_error(id));
    }
    let mut checked =
        nolos_driver::check(&sources, &inputs, config.as_ref(), &CurrencyTable::iso()).unwrap();
    checked.diagnostics.extend(config_error);
    checked.diagnostics.extend(signature_errors);
    let rendered = checked
        .diagnostics
        .iter()
        .map(|d| d.render(&sources).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    Run {
        hir: nolos_hir::print(&checked.package),
        types: nolos_typeck::print(&checked.package, &checked.types, &checked.tcx),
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
fn pass_cases_check_without_errors() {
    let base = root().join("tests/check");
    for case in cases(&base.join("pass")) {
        let run = run(&case, &base, &[]);
        assert!(
            errors(&run).is_empty(),
            "{}:\n{}",
            case.display(),
            run.rendered
        );
        let mut content = run.hir;
        content.push('\n');
        content.push_str(&run.types);
        if !run.rendered.is_empty() {
            content.push('\n');
            content.push_str(&run.rendered);
        }
        snapshot(&format!("pass@{}", case_name(&case)), &content);
    }
}

#[test]
fn fail_cases_report_their_codes() {
    let base = root().join("tests/check");
    for case in cases(&base.join("fail")) {
        let name = case_name(&case);
        let run = run(&case, &base, &[]);
        // A warning is a case too (N0208): the codes below are what is checked.
        let warned = run
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Warning);
        assert!(
            !errors(&run).is_empty() || warned,
            "{name}: nothing reported"
        );
        for code in codes_in(&name) {
            assert!(
                run.diagnostics.iter().any(|d| d.code.to_string() == code),
                "{name}: {code} not reported:\n{}",
                run.rendered
            );
        }
        snapshot(&format!("fail@{name}"), &run.rendered);
    }
}

/// ADR-0042: a hold used after a terminal transition is N0103 only. One mistake never gets both
/// N0101 and N0103 at the same place, in any fail case.
#[test]
fn a_use_after_settling_is_never_both_n0101_and_n0103() {
    let base = root().join("tests/check");
    let mut checked = 0;
    for case in cases(&base.join("fail")) {
        let run = run(&case, &base, &[]);
        let at = |code: &str| -> Vec<(u32, u32)> {
            run.diagnostics
                .iter()
                .filter(|d| d.code.to_string() == code)
                .map(|d| (d.primary.span.start, d.primary.span.end))
                .collect()
        };
        let (n0101, n0103) = (at("N0101"), at("N0103"));
        for span in &n0103 {
            assert!(
                !n0101.contains(span),
                "{}: N0101 and N0103 at {span:?}",
                case_name(&case)
            );
        }
        checked += n0103.len();
    }
    assert!(checked >= 7, "only {checked} N0103 checked");
}

#[test]
fn examples_resolve_without_errors() {
    let base = root().join("examples");
    let skip: Vec<&str> = SKIPPED_EXAMPLES.iter().map(|(f, _)| *f).collect();
    let run = run(&base, &base, &skip);
    assert!(errors(&run).is_empty(), "{}", run.rendered);
    let mut content = run.hir;
    content.push('\n');
    content.push_str(&run.types);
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

/// ADR-0052, replacing ADR-0026 settled point (a)'s tripwire: session step bodies are resolved
/// and checked, and N0004 is retired. No program, the examples included, ever gets it again, and
/// the code is never reused.
#[test]
fn session_bodies_are_checked_and_n0004_is_retired() {
    let base = root().join("examples");
    let run = run(&base, &base, &["offline.nolos"]);
    assert!(
        !run.diagnostics
            .iter()
            .any(|d| d.code.to_string() == "N0004"),
        "N0004 is retired (ADR-0052): session step bodies are checked"
    );
    let registry = fs::read_to_string(root().join("docs/09-diagnostics.md")).unwrap();
    let row = registry
        .lines()
        .find(|l| l.starts_with("| N0004 |"))
        .expect("09 keeps N0004's row, so the code is never reused");
    assert!(row.contains("retired (ADR-0052)"), "{row}");
}

/// The negative example of `docs/12-examples.md` is rejected as it is written there.
#[test]
fn the_remainder_example_is_the_documented_one() {
    let doc = fs::read_to_string(root().join("docs/12-examples.md")).unwrap();
    let case =
        fs::read_to_string(root().join("tests/check/fail/N0102_remainder_dropped.nolos")).unwrap();
    assert!(
        doc.contains(&case),
        "the case differs from docs/12-examples.md"
    );
}

/// Every member of the prelude with its receiver mode (ADR-0028 decision 7): a wrong
/// signature could weaken G1, so any change to this table must be reviewed.
#[test]
fn prelude_members_are_pinned() {
    let prelude = nolos_driver::load_prelude(&CurrencyTable::iso()).unwrap();
    snapshot("prelude", &prelude.print());
}

/// The M3 roadmap item that implements `code`, by code range (`09` §2), for pending cases.
fn phase_of(code: &str) -> &'static str {
    match &code[..3] {
        "N01" => "- [x] **Linearity (G1)**",
        "N03" => "- [x] Bidirectional type checker",
        _ => panic!("no pending phase for {code}: add its roadmap item to `phase_of`"),
    }
}

/// ADR-0027 settled point (d), as amended, and ADR-0047 decision 3: the test prelude is
/// type-checked, and N0006 is retired. No program, the examples' `@test` functions included,
/// ever gets it again, and the code is never reused.
#[test]
fn test_prelude_is_checked_and_n0006_is_retired() {
    let base = root().join("examples");
    let run = run(&base, &base, &["offline.nolos"]);
    assert!(
        !run.diagnostics
            .iter()
            .any(|d| d.code.to_string() == "N0006"),
        "N0006 is retired (ADR-0047): the test prelude is type-checked"
    );
    let registry = fs::read_to_string(root().join("docs/09-diagnostics.md")).unwrap();
    let row = registry
        .lines()
        .find(|l| l.starts_with("| N0006 |"))
        .expect("09 keeps N0006's row, so the code is never reused");
    assert!(row.contains("retired (ADR-0047)"), "{row}");
}

/// ADR-0026 decision 9 and settled point (g): the pending negative tests become real as soon
/// as the roadmap item of their code is ticked.
#[test]
fn pending_cases_fail_once_their_phase_exists() {
    let base = root().join("tests/check");
    let m3 = roadmap_section("M3");
    // Git keeps no empty folder, so `pending/` exists only while something is pending.
    let pending = base.join("pending");
    let pending = if pending.is_dir() {
        cases(&pending)
    } else {
        Vec::new()
    };
    for case in pending {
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
                     implement it and move this case to tests/check/fail/"
                );
            } else {
                // Until then the case may already be rejected by an interim error (e.g. N0312
                // before N0308), but it must resolve, so it is a well-formed program.
                let resolve_errors: Vec<_> = errors(&run)
                    .into_iter()
                    .filter(|d| d.code.number() < 100)
                    .collect();
                assert!(resolve_errors.is_empty(), "{name}:\n{}", run.rendered);
            }
        }
    }
}

/// The lexer, parser and formatter tests read `examples/` with both keyword tables, since they
/// cannot depend on the driver; this pins what they assume: `examples/nolos.toml` allows French
/// keywords (ADR-0056), and a file outside any package is English.
#[test]
fn the_examples_package_allows_french_keywords() {
    use nolos_syntax::Keywords;
    let keywords = |p: &str| nolos_driver::package_keywords(&root().join(p)).unwrap();
    assert_eq!(
        keywords("examples/p2p_fr.nolos"),
        Keywords::EnglishAndFrench
    );
    assert_eq!(
        keywords("tests/check/pass/french/francais.nolos"),
        Keywords::EnglishAndFrench
    );
    assert_eq!(
        keywords("tests/check/pass/package/billing.nolos"),
        Keywords::English
    );
    let bad = nolos_driver::package_keywords(
        &root().join("tests/check/fail/N0909_bad_keywords/main.nolos"),
    );
    assert!(bad.is_err_and(|e| e.contains("N0909")));
}
