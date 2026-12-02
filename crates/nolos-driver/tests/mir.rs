//! MIR snapshots: one per example, and `tests/mir/` for each lowering rule (ADR-0029). Every
//! program that passes the checks must also build valid MIR.
//!
//! Some `tests/mir/` programs are invalid on purpose, to show how a mistake lowers. Each such
//! file declares what it expects in `// expect: N0102 line 14` header lines, and any other
//! diagnostic fails the test (ADR-0030).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_driver::{discover, Checked, SourceModule};
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `(code, line)` of each `// expect:` header of `source`.
fn expected(source: &str) -> Vec<(String, u32)> {
    source
        .lines()
        .filter_map(|l| l.strip_prefix("// expect: "))
        .map(|l| {
            let (code, line) = l.split_once(" line ").expect("`// expect: N0102 line 14`");
            (code.to_owned(), line.trim().parse().expect("a line number"))
        })
        .collect()
}

/// Checks `modules`, whose diagnostics must be exactly those their headers declare, and
/// verifies their MIR.
fn check(modules: &[(String, PathBuf)]) -> Checked {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, file) in modules {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let id = sources
            .add(name, fs::read_to_string(file).unwrap())
            .unwrap();
        inputs.push(SourceModule {
            path: path.clone(),
            file: id,
        });
    }
    // The package's keyword tables (ADR-0056): `examples/` allows French.
    let keywords = modules
        .first()
        .map(|(_, f)| nolos_driver::package_keywords(f).unwrap())
        .unwrap_or_default();
    let checked =
        nolos_driver::check_with_keywords(&sources, &inputs, keywords, &CurrencyTable::iso())
            .unwrap();
    let mut want = Vec::new();
    for (_, file) in modules {
        want.extend(expected(&fs::read_to_string(file).unwrap()));
    }
    let mut found: Vec<(String, u32)> = checked
        .diagnostics
        .iter()
        .map(|d| {
            let span = d.primary.span;
            let line = sources.line_col(span.file, span.start).unwrap().line;
            (d.code.to_string(), line)
        })
        .collect();
    want.sort();
    found.sort();
    let rendered: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|d| d.render(&sources).unwrap())
        .collect();
    assert_eq!(found, want, "{modules:?}:\n{}", rendered.join("\n"));
    let mir = checked.mir.as_ref().expect("no errors, so MIR is built");
    for (_, body) in mir.bodies.iter() {
        body.verify().unwrap();
    }
    checked
}

fn module_text(checked: &Checked, path: &str) -> String {
    let mir = checked.mir.as_ref().unwrap();
    let module = checked
        .package
        .modules
        .iter()
        .find(|m| m.path == path)
        .unwrap();
    nolos_mir::print_module(mir, &checked.package, &checked.tcx, module)
}

fn snapshot(name: &str, content: &str) {
    insta::with_settings!({
        snapshot_path => root().join("tests/mir/snapshots"),
        prepend_module_to_snapshot => false,
        omit_expression => true,
    }, {
        insta::assert_snapshot!(name, content);
    });
}

fn nolos_files(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    out.sort();
    out
}

#[test]
fn every_example_has_a_mir_snapshot() {
    let package = discover(&root().join("examples")).unwrap();
    // `offline.nolos` is skipped until M8 (ADR-0023 H4), as in `tests/check`.
    let modules: Vec<_> = package
        .modules
        .into_iter()
        .filter(|(path, _)| path != "offline")
        .collect();
    // Six examples, and `p2p_fr` (`p2p` in French keywords, ADR-0056).
    assert_eq!(modules.len(), 7);
    let checked = check(&modules);
    for (path, _) in &modules {
        snapshot(&format!("example@{path}"), &module_text(&checked, path));
    }
}

#[test]
fn lowering_rules() {
    for file in nolos_files(&root().join("tests/mir")) {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let checked = check(&[(stem.clone(), file)]);
        snapshot(&format!("mir@{stem}"), &module_text(&checked, &stem));
    }
}

/// Every single-file program of `tests/check/pass/` builds valid MIR.
#[test]
fn passing_programs_build_valid_mir() {
    for file in nolos_files(&root().join("tests/check/pass")) {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        check(&[(stem, file)]);
    }
}

/// MIR needs the types, so a program with errors has none.
#[test]
fn programs_with_errors_have_no_mir() {
    let mut sources = SourceMap::new();
    let id = sources.add("bad.nolos", "fn f() { nope }").unwrap();
    let inputs = [SourceModule {
        path: "bad".to_owned(),
        file: id,
    }];
    let checked = nolos_driver::check(&sources, &inputs, None, &CurrencyTable::iso()).unwrap();
    assert!(checked.mir.is_none());
}
