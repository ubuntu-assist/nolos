//! Parser golden tests (`docs/02-grammar.md` §6): `tests/parser/ok/*.nolos` must parse without
//! diagnostics, `tests/parser/err/*.nolos` must report at least one. Each snapshot is the
//! S-expression AST followed by every lexer and parser diagnostic.

#![allow(clippy::unwrap_used)]

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use nolos_currency::CurrencyTable;
use nolos_diagnostics::Diagnostic;
use nolos_lexer::lex_with;
use nolos_parser::parse;
use nolos_span::SourceMap;
use nolos_syntax::{print, Keywords};

/// Lexes and parses `src`; returns the snapshot text and the number of diagnostics.
fn run(name: &str, src: &str) -> (String, usize) {
    run_with(name, src, Keywords::English)
}

/// [`run`] with the keyword tables `keywords` (ADR-0056).
fn run_with(name: &str, src: &str, keywords: Keywords) -> (String, usize) {
    let mut map = SourceMap::new();
    let file = map.add(name, src).unwrap();
    let lexed = lex_with(file, src, &CurrencyTable::iso(), keywords);
    let parsed = parse(file, src, &lexed.tokens);
    let diagnostics: Vec<&Diagnostic> = lexed
        .diagnostics
        .iter()
        .chain(&parsed.diagnostics)
        .collect();

    let mut out = print(&parsed.module);
    for diagnostic in &diagnostics {
        writeln!(out, "\n{}", diagnostic.render(&map).unwrap().trim_end()).unwrap();
    }
    (out, diagnostics.len())
}

fn snapshot(prefix: &str, path: &Path) -> usize {
    let src = fs::read_to_string(path).unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    // `examples/nolos.toml` allows French keywords (ADR-0056; checked by the driver's tests).
    let keywords = if prefix == "example" {
        Keywords::EnglishAndFrench
    } else {
        Keywords::English
    };
    let (out, count) = run_with(&name, &src, keywords);
    insta::with_settings!({
        snapshot_path => "../../../tests/parser/snapshots",
        prepend_module_to_snapshot => false,
        omit_expression => true,
    }, {
        insta::assert_snapshot!(prefix, out);
    });
    count
}

/// insta's `glob!` keeps a process-wide stack of results, so two `glob!` tests running in
/// parallel can blame a failure on the wrong test. Each one holds this lock.
static GLOB_LOCK: Mutex<()> = Mutex::new(());

fn glob_lock() -> MutexGuard<'static, ()> {
    // A failed (panicked) test poisons the lock; the next test can still run.
    GLOB_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn ok() {
    let _lock = glob_lock();
    insta::glob!("../../../tests/parser/ok", "*.nolos", |path| {
        let count = snapshot("ok", path);
        assert_eq!(
            count,
            0,
            "{} should parse without diagnostics",
            path.display()
        );
    });
}

#[test]
fn err() {
    let _lock = glob_lock();
    insta::glob!("../../../tests/parser/err", "*.nolos", |path| {
        let count = snapshot("err", path);
        assert!(count > 0, "{} should report a diagnostic", path.display());
    });
}

/// Every canonical example parses without diagnostics (M2 acceptance criterion).
#[test]
fn examples() {
    let _lock = glob_lock();
    insta::glob!("../../../examples", "*.nolos", |path| {
        let count = snapshot("example", path);
        assert_eq!(
            count,
            0,
            "{} should parse without diagnostics",
            path.display()
        );
    });
}

/// Every prefix of every golden file and example parses to a module without panicking.
#[test]
fn every_prefix_parses() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dirs = ["tests/parser/ok", "tests/parser/err", "examples"];
    for dir in dirs {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if !path.extension().is_some_and(|e| e == "nolos") {
                continue;
            }
            let src = fs::read_to_string(&path).unwrap();
            for (end, _) in src.char_indices().chain([(src.len(), ' ')]) {
                run("prefix.nolos", &src[..end]);
            }
        }
    }
}
