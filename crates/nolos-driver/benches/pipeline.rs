//! The pipeline benchmark (ADR-0053): the full check (sources → parse → resolve → typeck → MIR
//! checks → effects and budgets → verified IR, no code generation) and the full build (the
//! same, then TypeScript), on each example, on the whole examples package, and on a synthetic
//! package of 50 flows, 20 fns, 5 sessions, 5 tariffs and 3 adapters. Each case starts from
//! source text, so nothing is cached between iterations. `scripts/bench-report.py` turns
//! criterion's samples into the median and p95 of one run.

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Duration;

use criterion::{criterion_group, criterion_main, Criterion};
use nolos_currency::CurrencyTable;
use nolos_driver::{check_modules, lower_ir, Config, SourceModule};
use nolos_span::SourceMap;

#[path = "synthetic.rs"]
mod synthetic;

/// A package: its modules (path, source) and its `nolos.toml`, if any.
struct Package {
    modules: Vec<(String, String)>,
    config: Option<String>,
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example(names: &[&str]) -> Package {
    let dir = root().join("examples");
    Package {
        modules: names
            .iter()
            .map(|n| {
                let text = std::fs::read_to_string(dir.join(format!("{n}.nolos"))).unwrap();
                ((*n).to_owned(), text)
            })
            .collect(),
        config: Some(std::fs::read_to_string(dir.join("nolos.toml")).unwrap()),
    }
}

/// Checks `pkg` from source to verified IR, and with `build`, generates its TypeScript.
fn run(pkg: &Package, build: bool, currencies: &CurrencyTable) -> usize {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, text) in &pkg.modules {
        let file = sources.add(format!("{path}.nolos"), text.clone()).unwrap();
        inputs.push(SourceModule {
            path: path.clone(),
            file,
        });
    }
    let config = pkg.config.as_ref().map(|text| {
        let id = sources.add("nolos.toml", text.clone()).unwrap();
        Config::parse(id, text).unwrap()
    });
    // Not the whole package (`nolos build` with a list, ADR-0038): the examples' `nolos.toml`
    // maps accounts of modules a case leaves out.
    let checked = check_modules(&sources, &inputs, config.as_ref(), false, currencies).unwrap();
    assert!(
        !checked.diagnostics.iter().any(|d| d.is_error()),
        "the benchmark package has errors"
    );
    let ir = lower_ir(&checked, currencies).unwrap();
    if !build {
        return ir.functions.len();
    }
    let modules: Vec<(String, String)> = pkg
        .modules
        .iter()
        .map(|(p, _)| (p.clone(), format!("{p}.nolos")))
        .collect();
    nolos_codegen_ts::package(&ir, &modules, "bench", &checked.package.rails)
        .unwrap()
        .len()
}

fn pipeline(c: &mut Criterion) {
    let currencies = CurrencyTable::iso();
    let mut cases: Vec<(String, Package)> =
        ["p2p", "cash_out", "merchant_pay", "payroll", "remittance"]
            .iter()
            .map(|n| ((*n).to_owned(), example(&[n])))
            .collect();
    cases.push((
        "examples".to_owned(),
        example(&[
            "cash_out",
            "merchant_pay",
            "p2p",
            "payroll",
            "remittance",
            "tests",
        ]),
    ));
    cases.push((
        "synthetic".to_owned(),
        Package {
            modules: synthetic::modules(),
            config: None,
        },
    ));
    for (what, build) in [("check", false), ("build", true)] {
        let mut group = c.benchmark_group(what);
        group.sample_size(50);
        group.warm_up_time(Duration::from_millis(500));
        group.measurement_time(Duration::from_secs(3));
        for (name, pkg) in &cases {
            group.bench_function(name.as_str(), |b| {
                b.iter(|| black_box(run(pkg, build, &currencies)));
            });
        }
        group.finish();
    }
}

criterion_group!(benches, pipeline);
criterion_main!(benches);
