//! Shared by the simulator's tests: verified IR of the examples and the codegen programs, and
//! the program they run as (accounts, tariff, FX rate).

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use nolos_currency::CurrencyTable;
use nolos_driver::{discover, SourceModule};
use nolos_ir::Module;
use nolos_sim::value::Decimal;
use nolos_sim::{Amount, Program, Sabotage, Value};
use nolos_span::SourceMap;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Verified IR of `modules` as one package.
pub fn compile(modules: &[(String, PathBuf)]) -> Module {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, file) in modules {
        let id = sources
            .add(
                file.display().to_string(),
                fs::read_to_string(file).unwrap(),
            )
            .unwrap();
        inputs.push(SourceModule {
            path: path.clone(),
            file: id,
        });
    }
    let currencies = CurrencyTable::iso();
    // The package's keyword tables (ADR-0056): `examples/` allows French.
    let keywords = modules
        .first()
        .map(|(_, f)| nolos_driver::package_keywords(f).unwrap())
        .unwrap_or_default();
    let checked =
        nolos_driver::check_with_keywords(&sources, &inputs, keywords, &currencies).unwrap();
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "{modules:?}: {errors:?}");
    let ir = nolos_driver::lower_ir(&checked, &currencies).unwrap_or_else(|e| panic!("{e}"));
    nolos_driver::verify_ir(&ir).unwrap_or_else(|e| panic!("{e}"));
    ir
}

/// Verified IR of the package at `dir` (under the repository), with its adapters: the built-ins
/// and its own `[rails] adapters` (ADR-0062).
pub fn package(dir: &str) -> (Module, nolos_rails::Rails) {
    let package = discover(&root().join(dir)).unwrap();
    let currencies = CurrencyTable::iso();
    let checked =
        nolos_driver::check_package(&package, &|p| fs::read_to_string(p), &currencies).unwrap();
    let errors: Vec<_> = checked.all().filter(|d| d.is_error()).collect();
    assert!(errors.is_empty(), "{dir}: {errors:?}");
    let checked = checked.checked.expect("a checked package");
    let ir = nolos_driver::lower_ir(&checked, &currencies).unwrap_or_else(|e| panic!("{e}"));
    nolos_driver::verify_ir(&ir).unwrap_or_else(|e| panic!("{e}"));
    (ir, checked.package.rails.clone())
}

/// The examples package (`offline.nolos` waits for M8), compiled once.
pub fn examples() -> Module {
    static M: OnceLock<Module> = OnceLock::new();
    M.get_or_init(|| {
        let package = discover(&root().join("examples")).unwrap();
        let modules: Vec<_> = package
            .modules
            .into_iter()
            .filter(|(p, _)| p != "offline")
            .collect();
        compile(&modules)
    })
    .clone()
}

/// A codegen test program, compiled once.
pub fn codegen(stem: &'static str) -> Module {
    static M: OnceLock<std::sync::Mutex<BTreeMap<&'static str, Module>>> = OnceLock::new();
    let cache = M.get_or_init(Default::default);
    let mut cache = cache.lock().unwrap();
    cache
        .entry(stem)
        .or_insert_with(|| {
            let file = root().join(format!("tests/codegen/ts/{stem}.nolos"));
            compile(&[(stem.to_owned(), file.canonicalize().unwrap())])
        })
        .clone()
}

pub fn xaf(n: i128) -> Value {
    Value::Amount(Amount::of(n, "XAF", 0).unwrap())
}

pub fn amt(n: i128, c: &str, s: u8) -> Amount {
    Amount::of(n, c, s).unwrap()
}

pub fn s(t: &str) -> Value {
    Value::Str(t.to_owned())
}

pub fn rec(name: &str, fields: &[(&str, Value)]) -> Value {
    Value::Record(
        name.into(),
        fields
            .iter()
            .map(|(n, v)| ((*n).to_owned(), v.clone()))
            .collect(),
    )
}

/// The program `module` runs as: the examples' accounts, tariff and FX rate.
pub fn program(module: Module, sabotage: Sabotage) -> Program {
    let mut p = Program::new(module);
    for (name, id, c) in [
        ("cash_out::revenue", "revenue", "XAF"),
        ("merchant_pay::fees", "fees", "XAF"),
        ("remittance::fx_dust", "fx_dust", "USD"),
        ("remittance::payout_pool", "payout_pool", "XAF"),
        ("split_failure::fees", "sf_fees", "XAF"),
        ("split_failure::payouts", "sf_payouts", "XAF"),
    ] {
        p.accounts.insert(name.into(), (id.into(), c.into()));
    }
    p.rates
        .insert(("USD".into(), "XAF".into()), Decimal::parse("600").unwrap());
    p.sabotage = sabotage;
    p
}

/// One row of a crash sweep's table: a flow, its effects in a run with no fault, the crash
/// points run (every `crash_after(k)` for `k` in `1..=n`, then `n + 1`, which must fail
/// loudly), and whether all of them passed.
pub struct SweepRow {
    pub flow: String,
    pub effects: usize,
    pub run: usize,
    pub passed: bool,
}

/// Prints the table of a crash sweep and records it in `target/crash-sweeps/<name>.md`.
#[allow(dead_code)]
pub fn record_sweep(name: &str, rows: &[SweepRow]) -> String {
    let mut out = format!(
        "crash sweep `{name}`\n\n| flow | n | crash points run | all passed |\n|---|---|---|---|\n"
    );
    for r in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            r.flow,
            r.effects,
            r.run,
            if r.passed { "yes" } else { "no" }
        ));
    }
    // Straight to stdout, past the test harness's capture: the table belongs in the output.
    {
        use std::io::Write;
        let mut so = std::io::stdout().lock();
        let _ = writeln!(so, "{out}");
    }
    let dir = root().join("target/crash-sweeps");
    if std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join(format!("{name}.md")), &out);
    }
    out
}
