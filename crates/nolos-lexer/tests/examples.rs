//! Every canonical example in `examples/` lexes without errors (M1 acceptance criterion).

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use nolos_currency::CurrencyTable;
use nolos_lexer::lex_with;
use nolos_span::SourceMap;
use nolos_syntax::{Keywords, TokenKind};

#[test]
fn every_example_lexes_without_errors() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "nolos"))
        .collect();
    paths.sort();
    assert!(
        paths.len() >= 7,
        "expected the canonical examples in {}",
        dir.display()
    );

    let mut map = SourceMap::new();
    let mut failures = Vec::new();
    for path in &paths {
        let src = fs::read_to_string(path).unwrap();
        let name = format!("examples/{}", path.file_name().unwrap().to_string_lossy());
        let file = map.add(name.as_str(), src.as_str()).unwrap();
        // `examples/nolos.toml` allows French keywords (ADR-0056).
        let lexed = lex_with(
            file,
            &src,
            &CurrencyTable::iso(),
            Keywords::EnglishAndFrench,
        );

        for diagnostic in lexed.diagnostics.iter().filter(|d| d.is_error()) {
            failures.push(diagnostic.render(&map).unwrap());
        }
        let error_tokens = lexed
            .tokens
            .iter()
            .filter(|t| t.kind == TokenKind::Error)
            .count();
        if error_tokens > 0 {
            failures.push(format!("{name}: {error_tokens} Error tokens"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
