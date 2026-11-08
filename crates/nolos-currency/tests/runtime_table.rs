//! `runtime/ts/src/currencies.ts` is generated from this crate's table, so the compiler and the
//! runtime agree on every scale (ADR-0034 decision 12). Regenerate it with
//! `NOLOS_UPDATE_RUNTIME=1 cargo test -p nolos-currency --test runtime_table`.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use nolos_currency::CurrencyTable;

fn generated() -> String {
    let mut out = String::from(
        "// Generated from crates/nolos-currency by its `runtime_table` test. DO NOT EDIT.\n\
         // ISO 4217 code → default scale (minor-unit digits), as the compiler uses them.\n\
         export const CURRENCY_SCALES: Readonly<Record<string, number>> = Object.freeze({\n",
    );
    for c in CurrencyTable::iso().iter() {
        out.push_str(&format!("  {}: {},\n", c.code, c.scale));
    }
    out.push_str("});\n");
    out
}

#[test]
fn the_runtime_has_the_same_currencies() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime/ts/src/currencies.ts");
    let want = generated();
    if std::env::var_os("NOLOS_UPDATE_RUNTIME").is_some() {
        fs::write(&path, &want).unwrap();
    }
    let found = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        found == want,
        "runtime/ts/src/currencies.ts is out of date: run \
         `NOLOS_UPDATE_RUNTIME=1 cargo test -p nolos-currency --test runtime_table`"
    );
}
