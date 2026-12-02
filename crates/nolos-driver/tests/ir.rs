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
    // The package's keyword tables (ADR-0056): `examples/` allows French.
    let keywords = modules
        .first()
        .map(|(_, f)| nolos_driver::package_keywords(f).unwrap())
        .unwrap_or_default();
    let checked =
        nolos_driver::check_with_keywords(&sources, &inputs, keywords, &CurrencyTable::iso())
            .unwrap();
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
    // Six examples, and `p2p_fr` (`p2p` in French keywords, ADR-0056).
    assert_eq!(modules.len(), 7);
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
        // Through the driver: a broken rule is an internal compiler error, not a diagnostic.
        match (wanted, nolos_driver::verify_ir(&module)) {
            (None, Ok(())) => {}
            (None, Err(e)) => panic!("{name} should be valid:\n{e}"),
            (Some(rule), Ok(())) => panic!("{name} should break {rule}"),
            (Some(rule), Err(ice)) => {
                let shown = ice.to_string();
                assert!(shown.starts_with("internal compiler error: "), "{shown}");
                let e: Vec<&str> = shown
                    .trim_start_matches("internal compiler error: ")
                    .lines()
                    .collect();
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
    for rule in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] {
        assert!(covered.contains(&rule), "no test breaks rule {rule}");
    }
}

/// Rule 2 checks every opcode: one broken instruction per opcode, and none left out.
#[test]
fn rule_2_checks_every_instruction() {
    let cases: &[(&str, &str)] = &[
        ("const.int", r#"%v: Int = const.int "x""#),
        ("const.bool", "%v: Bool = const.bool 3"),
        ("const.str", r#"%v: Int = const.str "x""#),
        ("const.dur", "%v: Int = const.dur 30s"),
        ("const.amount", "%v: Int = const.amount 5 XAF@0"),
        ("const.percent", r#"%v: Int = const.percent "1%""#),
        ("const.decimal", r#"%v: Int = const.decimal "1""#),
        ("const.msisdn", r#"%v: Int = const.msisdn "+1""#),
        ("const.unit", "%v: Int = const.unit"),
        ("const.item", "%v: Int = const.item 5"),
        ("format", r#"%v: Int = format "a", %i"#),
        ("add.amount", "%v: Amount<XAF, 0> = add.amount %a, %u"),
        ("sub.amount", "%v: Amount<XAF, 0> = sub.amount %a, %u"),
        ("add", "%v: Int = add %i, %b"),
        ("sub", "%v: Int = sub %i, %d"),
        ("mul", "%v: Int = mul %b, %i"),
        ("div", "%v: Int = div %i, %d"),
        ("neg", "%v: Bool = neg %b"),
        ("not", "%v: Bool = not %i"),
        ("merge.money", "%v: Money<XAF, 0> = merge.money %m, %a"),
        ("split", "%v: Money<XAF, 0> = split %a, [%a]"),
        ("cmp.eq", "%v: Bool = cmp.eq %i, %b"),
        ("cmp.ne", "%v: Bool = cmp.ne %i, %b"),
        ("cmp.lt", "%v: Int = cmp.lt %i, %j"),
        ("cmp.le", "%v: Bool = cmp.le %i, %b"),
        ("cmp.gt", "%v: Bool = cmp.gt %i, %b"),
        ("cmp.ge", "%v: Bool = cmp.ge %i, %b"),
        ("read", "%v: Bool = read %t, field=0"),
        ("tuple.make", "%v: (Int, Int) = tuple.make %i, %b"),
        ("tuple.unpack", "%v: Int, %y: Int = tuple.unpack %t"),
        ("record.make", "%v: R = record.make R, %b"),
        ("record.unpack", "%v: Int, %y: Bool = record.unpack %t"),
        ("enum.make", "%v: Option<Int> = enum.make Some, %b"),
        ("list.make", "%v: [Int] = list.make %i, %b"),
        ("list.map", "%v: [Int] = list.map %l, %b"),
        ("list.len", "%v: Int = list.len %i"),
        (
            "closure.make",
            "%v: fn(Int) -> Int = closure.make @t::nope, captured=[]",
        ),
        ("call", "%v: Int = call @t::nope(%i)"),
        ("call.value", "%v: Int = call.value %fun, %b"),
        (
            "amount.percent",
            "%v: Amount<XAF, 0> = amount.percent %a, %i, round=down",
        ),
        (
            "amount.times",
            "%v: Amount<XAF, 0> = amount.times %a, %i, round=down",
        ),
        (
            "amount.divided_by",
            "%v: Amount<XAF, 0> = amount.divided_by %a, %d, round=down",
        ),
        (
            "amount.checked_sub",
            "%v: Option<Amount<XAF, 0>> = amount.checked_sub %a, %i",
        ),
        ("amount.sum", "%v: Amount<XAF, 0> = amount.sum %l"),
        (
            "quote.apply",
            "%v: Amount<XAF, 0> = quote.apply %a, %a, round=down",
        ),
        (
            "remainder.into_money",
            "%v: Money<XAF, 0> = remainder.into_money %m",
        ),
        ("idem.new", "%v: Int = idem.new"),
        ("idem.from", "%v: Int = idem.from %i"),
        ("idem.derive", "%v: IdemKey = idem.derive %i, %i"),
        (
            "ledger.reserve",
            "%v: Int = ledger.reserve %w, %a, expires=1m",
        ),
        ("ledger.expect", "%v: Int = ledger.expect R, %a, expires=1m"),
        ("ledger.post", "ledger.post %h, %i"),
        ("ledger.void", "ledger.void %h, %i"),
        ("ledger.credit", "ledger.credit %w, %a"),
        ("ledger.capture", "%v: Int = ledger.capture %h"),
        (
            "ledger.hold_funds",
            "%v: Hold<XAF, ι1> = ledger.hold_funds %w, %a, expires=1m",
        ),
        (
            "ledger.split_by",
            "%v: [Int] = ledger.split_by %i, %l, %fun",
        ),
        (
            "ledger.convert",
            "%v: Int = ledger.convert %m, %i, round=down",
        ),
        ("ledger.absorb", "ledger.absorb %m, %w"),
        ("fx.quote", "%v: Int = fx.quote USD, XAF, valid=1m, max=%u"),
        (
            "directory.verify_pin",
            "%v: Result<(), Reason> = directory.verify_pin %i, %s",
        ),
        (
            "directory.find_merchant",
            "%v: Int = directory.find_merchant %s",
        ),
        ("escalate", "escalate %i"),
        ("checkpoint", "checkpoint %i"),
        ("rail.call", "%v: Int = rail.call t::Nope::send(%h), key=%k"),
        ("probe.status", "%v: Int = probe.status %i"),
        (
            "defer.schedule",
            "defer.schedule #9, probe=%p, every=1m, until=%i, captured=[]",
        ),
        ("notify.sms", "notify.sms %i, %s"),
        ("journal.emit", "journal.emit %i, [%i]"),
    ];
    let params = "%i: Int, %j: Int, %b: Bool, %s: String, %d: Decimal, %a: Amount<XAF, 0>, \
                  %u: Amount<USD, 2>, %m: Money<XAF, 0>, %w: Wallet, %h: Hold<XAF, ι0>, \
                  %k: IdemKey, %l: [Int], %p: Probe<Int>, %t: (Int, Bool), \
                  %fun: fn(Int) -> Int";
    for op in nolos_ir::Op::ALL {
        let text = op.as_str();
        let (_, line) = cases
            .iter()
            .find(|(o, _)| *o == text)
            .unwrap_or_else(|| panic!("no rule 2 test breaks `{text}`"));
        let src = format!(
            "module t\ntype R = {{ x: Int }}\n\nfn @t::f({params}) -> () effects{{}} {{\nbb0:\n  \
             {line}\n  return ()\n}}\n"
        );
        let module = nolos_ir::parse(&src).unwrap_or_else(|e| panic!("{text}: {e}"));
        let errors = verify(&module).expect_err(text);
        let prefix = format!("rule 2: @t::f: {text}:");
        assert!(
            errors.iter().any(|e| e.starts_with(&prefix)),
            "`{line}` should break rule 2 for `{text}`, but reported:\n{}",
            errors.join("\n")
        );
    }
    assert_eq!(
        cases.len(),
        nolos_ir::Op::ALL.len(),
        "a case names no opcode"
    );
}

/// A verifier failure is an internal compiler error, never a user diagnostic (`05` §4).
#[test]
fn a_verifier_failure_is_an_ice() {
    let text = fs::read_to_string(root().join("tests/ir/verify/rule3_dropped.kir")).unwrap();
    let module = nolos_ir::parse(&text).unwrap();
    let ice = nolos_driver::verify_ir(&module).unwrap_err();
    let shown = ice.to_string();
    assert!(shown.starts_with("internal compiler error: "), "{shown}");
    assert!(shown.contains("rule 3:"), "{shown}");
}

/// `tests/ir/pending/*.kir` break a deferred rule. While it is deferred the verifier accepts
/// them, and once it is implemented it must report it: each file is then a real test.
#[test]
fn pending_rules_have_breaking_modules() {
    let mut rules = Vec::new();
    for file in files(&root().join("tests/ir/pending"), "kir") {
        let name = stem(&file);
        let text = fs::read_to_string(&file).unwrap();
        let module = nolos_ir::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        // `; expect: rule 9 (reconcile)` names a deferred part of a rule.
        let label = text
            .lines()
            .find_map(|l| l.strip_prefix("; expect: "))
            .unwrap_or_else(|| panic!("{name} names no rule"))
            .trim()
            .to_owned();
        let rule: u32 = label
            .trim_start_matches("rule ")
            .split(' ')
            .next()
            .and_then(|r| r.parse().ok())
            .unwrap_or_else(|| panic!("{name}: bad rule `{label}`"));
        let reported = verify(&module)
            .err()
            .unwrap_or_default()
            .iter()
            .any(|e| e.starts_with(&format!("{label}:")));
        let deferred = DEFERRED.iter().any(|(r, _)| *r == rule);
        assert_eq!(
            reported,
            !deferred,
            "{name}: rule {rule} is {}deferred",
            if deferred { "" } else { "not " }
        );
        rules.push(rule);
    }
    for (rule, _) in DEFERRED {
        assert!(rules.contains(rule), "no pending module breaks rule {rule}");
    }
}

/// Inputs the fuzzer found that once printed text the parser could not read back.
#[test]
fn printed_text_parses_back() {
    // A non-enum switch with only `otherwise` printed `%o, , otherwise: bb1` (CI run 42457143708).
    let found =
        "; expect5\nmodule t\n\nfn @t::f(%o: Outcomcheckpointe<Int>) -> () effects{} {\nbb0:\n  \
                 switch.outcome %o, otherwise: bb1\nbb1(%n: Int):\n  return ()\n}\n";
    let module = nolos_ir::parse(found).unwrap();
    let text = nolos_ir::print(&module);
    let again = nolos_ir::parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(nolos_ir::print(&again), text);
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
    // The item itself, a checkbox line, not a line that only mentions it.
    let line = roadmap
        .lines()
        .map(str::trim_start)
        .find(|l| (l.starts_with("- [ ]") || l.starts_with("- [x]")) && l.contains(marker))
        .unwrap_or_else(|| panic!("the roadmap has no item `{marker}`"));
    line.starts_with("- [x]")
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

/// Rule 10's tripwire stays tied to the **Idempotency (G5)** item. Rule 10 runs now
/// (ADR-0039), so it fires only if the rule is deferred again while the item is ticked.
#[test]
fn deferred_rule_10_idempotency() {
    tripwire(10);
}

/// A rule cannot leave `DEFERRED` by accident: the list is exactly what ADR-0033 deferred,
/// minus rules a later change implements and removes here too (rule 10, ADR-0039; rule 8,
/// ADR-0041; rule 4, ADR-0042; rule 9, ADR-0051).
#[test]
fn the_deferred_rules_are_the_ones_recorded() {
    let rules: Vec<u32> = DEFERRED.iter().map(|(r, _)| *r).collect();
    assert!(rules.is_empty(), "{rules:?}");
}
