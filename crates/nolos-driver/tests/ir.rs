//! IR tests (`docs/10-testing.md`): one `.kir` snapshot per example, every passing program lowers
//! to verified IR that round-trips through `.kir`, and each verifier rule rejects a bad module.
//! A deferred rule has a tripwire on the roadmap item it waits for (ADR-0033 decision 16).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_driver::{discover, Checked, SourceModule};
use nolos_ir::verify::{verify, DEFERRED};
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn compile(modules: &[(String, PathBuf)]) -> Option<Checked> {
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
    let checked = nolos_driver::check(&sources, &inputs, None, &CurrencyTable::iso()).unwrap();
    (!checked.diagnostics.iter().any(|d| d.is_error())).then_some(checked)
}

fn lowered(checked: &Checked) -> nolos_ir::Module {
    nolos_driver::lower_ir(checked, &CurrencyTable::iso()).unwrap_or_else(|e| panic!("{e}"))
}

/// Printing, parsing and printing again changes nothing, and the result is still valid.
fn round_trip(module: &nolos_ir::Module, what: &str) -> String {
    let text = nolos_ir::print(module);
    let parsed = nolos_ir::parse(&text).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
    assert_eq!(nolos_ir::print(&parsed), text, "{what}: the text changed");
    // Parsing numbers values in the order it meets them, so compare two parsed modules.
    assert_eq!(
        nolos_ir::parse(&text).unwrap(),
        parsed,
        "{what}: not stable"
    );
    verify(&parsed).unwrap_or_else(|e| panic!("{what}: {}", e.join("\n")));
    text
}

fn snapshot(name: &str, content: &str) {
    insta::with_settings!({
        snapshot_path => root().join("tests/ir/snapshots"),
        prepend_module_to_snapshot => false,
        omit_expression => true,
    }, {
        insta::assert_snapshot!(name, content);
    });
}

fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .collect();
    out.sort();
    out
}

fn stem(file: &Path) -> String {
    file.file_stem().unwrap().to_string_lossy().into_owned()
}

#[test]
fn every_example_has_an_ir_snapshot() {
    let package = discover(&root().join("examples")).unwrap();
    // `offline.nolos` is skipped until M8 (ADR-0023 H4), as in `tests/check`.
    let modules: Vec<_> = package
        .modules
        .into_iter()
        .filter(|(path, _)| path != "offline")
        .collect();
    assert_eq!(modules.len(), 6);
    let checked = compile(&modules).unwrap();
    let module = lowered(&checked);
    round_trip(&module, "the examples");
    for (path, _) in &modules {
        let part = module.only(path);
        snapshot(&format!("example@{path}"), &round_trip(&part, path));
    }
}

#[test]
fn lowering_rules() {
    for file in files(&root().join("tests/ir"), "nolos") {
        let name = stem(&file);
        let checked = compile(&[(name.clone(), file)]).unwrap();
        let module = lowered(&checked);
        snapshot(&format!("ir@{name}"), &round_trip(&module, &name));
    }
}

/// Every single-file program that compiles lowers to verified IR, including the MIR tests.
#[test]
fn passing_programs_lower_to_valid_ir() {
    let mut programs = files(&root().join("tests/check/pass"), "nolos");
    programs.extend(files(&root().join("tests/mir"), "nolos"));
    let mut lowered_count = 0;
    for file in programs {
        let name = stem(&file);
        if let Some(checked) = compile(&[(name.clone(), file)]) {
            round_trip(&lowered(&checked), &name);
            lowered_count += 1;
        }
    }
    assert!(lowered_count > 20, "only {lowered_count} programs lowered");
}

/// `tests/ir/verify/*.kir`: each file names the rule it breaks in `; expect: rule 3`. A file
/// with no such line must be valid.
#[test]
fn the_verifier_rejects_what_each_rule_forbids() {
    let dir = root().join("tests/ir/verify");
    let mut covered = Vec::new();
    for file in files(&dir, "kir") {
        let name = stem(&file);
        let text = fs::read_to_string(&file).unwrap();
        let module = nolos_ir::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let wanted = text.lines().find_map(|l| l.strip_prefix("; expect: "));
        match (wanted, verify(&module)) {
            (None, Ok(())) => {}
            (None, Err(e)) => panic!("{name} should be valid:\n{}", e.join("\n")),
            (Some(rule), Ok(())) => panic!("{name} should break {rule}"),
            (Some(rule), Err(e)) => {
                let prefix = format!("{rule}:");
                assert!(
                    e.iter().any(|x| x.starts_with(&prefix)),
                    "{name} should break {rule}, but reported:\n{}",
                    e.join("\n")
                );
                covered.push(rule.trim_start_matches("rule ").parse::<u32>().unwrap());
            }
        }
    }
    for rule in [1, 2, 3, 5, 6, 7, 11, 12] {
        assert!(covered.contains(&rule), "no test breaks rule {rule}");
    }
}

/// The parser reports what it cannot read, however hostile, and never panics.
#[test]
fn malformed_kir_is_an_error() {
    let deep = "[".repeat(100_000);
    for src in [
        "",
        "flow",
        "module",
        "module t\nflow @f(%a) -> () effects{} {\nbb0:\n  return ()\n}",
        "module t\nfn @f() -> () effects{} {\nbb1:\n  return ()\n}",
        "module t\nfn @f() -> () effects{} {\nbb0:\n  nonsense\n}",
        "module t\nfn @f() -> () effects{} {\nbb0:\n  jump bbx\n}",
        "module t\nfn @f() -> () effects{} {\nbb0:\n  %a: Int = const.str \"open",
        "module t\nfn @f() -> () effects{} {\nbb0:\n  %a: Int = const.str \"\\u{110000}\"",
        &format!("module t\nfn @f(%a: {deep}"),
        &format!("module t\nfn @f() -> () effects{{}} {{\nbb0:\n  const.int {deep}"),
    ] {
        assert!(
            nolos_ir::parse(src).is_err(),
            "`{}` parsed",
            &src[..src.len().min(50)]
        );
    }
}

/// Spans are kept in memory and left out of `.kir`, so a comment moves nothing (ADR-0033).
#[test]
fn spans_do_not_reach_the_text() {
    let dir = std::env::temp_dir().join(format!("nolos-ir-spans-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let program = fs::read_to_string(root().join("examples/p2p.nolos")).unwrap();
    let (a, b) = (dir.join("a.nolos"), dir.join("b.nolos"));
    fs::write(&a, &program).unwrap();
    fs::write(&b, format!("// a comment\n\n{program}")).unwrap();
    let print = |file: PathBuf| {
        let checked = compile(&[("p2p".to_owned(), file)]).unwrap();
        nolos_ir::print(&lowered(&checked))
    };
    let (first, second) = (print(a), print(b));
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(first, second);
}

fn roadmap_ticks(marker: &str) -> bool {
    let roadmap = fs::read_to_string(root().join("docs/11-roadmap.md")).unwrap();
    let line = roadmap
        .lines()
        .find(|l| l.contains(marker))
        .unwrap_or_else(|| panic!("the roadmap has no item `{marker}`"));
    line.trim_start().starts_with("- [x]")
}

/// Fails when the roadmap item rule `rule` waits for is ticked while the rule is still deferred.
fn tripwire(rule: u32) {
    let Some((_, marker)) = DEFERRED.iter().find(|(r, _)| *r == rule) else {
        return;
    };
    assert!(
        !roadmap_ticks(marker),
        "`{marker}` is ticked, but verifier rule {rule} is still deferred: implement it in \
         `nolos_ir::verify` and remove it from `DEFERRED` (ADR-0033 decision 16)"
    );
}

#[test]
fn deferred_rule_4_typestate() {
    tripwire(4);
}

#[test]
fn deferred_rule_8_pending_stays_local() {
    tripwire(8);
}

#[test]
fn deferred_rule_9_effects() {
    tripwire(9);
}

#[test]
fn deferred_rule_10_idempotency() {
    tripwire(10);
}

/// A rule cannot leave `DEFERRED` by accident: the list is exactly what ADR-0033 deferred,
/// minus rules a later change implements and removes here too.
#[test]
fn the_deferred_rules_are_the_four_recorded() {
    let rules: Vec<u32> = DEFERRED.iter().map(|(r, _)| *r).collect();
    assert_eq!(rules, [4, 8, 9, 10]);
}
