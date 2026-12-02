//! The pipeline benchmark's synthetic package (ADR-0053) compiles to verified IR with no
//! diagnostic, so the benchmark measures a real check, and its size is the one ADR-0053 states.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nolos_currency::CurrencyTable;
use nolos_driver::{check, lower_ir, SourceModule};
use nolos_span::SourceMap;

#[path = "../benches/synthetic.rs"]
mod synthetic;

#[test]
fn the_synthetic_package_checks_clean_and_has_the_stated_size() {
    let currencies = CurrencyTable::iso();
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, text) in synthetic::modules() {
        let file = sources.add(format!("{path}.nolos"), text).unwrap();
        inputs.push(SourceModule { path, file });
    }
    let checked = check(&sources, &inputs, None, &currencies).unwrap();
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    let ir = lower_ir(&checked, &currencies).unwrap();
    let kind = |k: nolos_ir::FnKind, synthetic: bool| {
        ir.functions
            .iter()
            .filter(|f| f.kind == k && f.name.contains('$') == synthetic)
            .count()
    };
    assert_eq!(kind(nolos_ir::FnKind::Flow, false), 50, "flows");
    assert_eq!(kind(nolos_ir::FnKind::Fn, false), 20, "fns");
    assert_eq!(ir.sessions.len(), 5, "sessions");
    let tariffs = ir
        .functions
        .iter()
        .filter(|f| f.name.ends_with("$fee"))
        .count();
    assert_eq!(tariffs, 5, "tariffs");
    assert_eq!(
        ir.rails.len(),
        15,
        "three bindings per module, one per built-in adapter"
    );
}
