//! Lexer golden tests (`docs/10-testing.md` §1): every `tests/lexer/*.nolos` file and every
//! canonical example in `examples/` → token stream + diagnostics snapshot in
//! `tests/lexer/snapshots/`.

#![allow(clippy::unwrap_used)]

use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use nolos_currency::CurrencyTable;
use nolos_lexer::lex_with;
use nolos_span::SourceMap;
use nolos_syntax::Keywords;

/// insta's `glob!` keeps a process-wide stack of results, so two `glob!` tests running in
/// parallel can blame a failure on the wrong test. Each one holds this lock.
static GLOB_LOCK: Mutex<()> = Mutex::new(());

fn glob_lock() -> MutexGuard<'static, ()> {
    // A failed (panicked) test poisons the lock; the next test can still run.
    GLOB_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn golden() {
    let _lock = glob_lock();
    insta::glob!("../../../tests/lexer", "*.nolos", |path| snapshot(
        "golden", path
    ));
}

#[test]
fn golden_examples() {
    let _lock = glob_lock();
    insta::glob!("../../../examples", "*.nolos", |path| snapshot(
        "example", path
    ));
}

/// Snapshots `path` as `{prefix}@{file}.snap`.
fn snapshot(prefix: &str, path: &Path) {
    let src = fs::read_to_string(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    let mut map = SourceMap::new();
    let file = map.add(name.as_ref(), src.as_str()).unwrap();
    // `examples/nolos.toml` allows French keywords (ADR-0056; checked by the driver's tests).
    let keywords = if prefix == "example" {
        Keywords::EnglishAndFrench
    } else {
        Keywords::English
    };
    let lexed = lex_with(file, &src, &CurrencyTable::iso(), keywords);

    let mut out = String::new();
    for token in &lexed.tokens {
        let text = &src[token.span.range()];
        let at = format!("{}..{}", token.span.start, token.span.end);
        let nl = if token.preceded_by_newline {
            "nl"
        } else {
            "  "
        };
        writeln!(out, "{at:<9} {nl} {:?} {text:?}", token.kind).unwrap();
    }
    for diagnostic in &lexed.diagnostics {
        writeln!(out, "\n{}", diagnostic.render(&map).unwrap().trim_end()).unwrap();
    }

    insta::with_settings!({
        snapshot_path => "../../../tests/lexer/snapshots",
        prepend_module_to_snapshot => false,
        omit_expression => true,
    }, {
        insta::assert_snapshot!(prefix, out);
    });
}
