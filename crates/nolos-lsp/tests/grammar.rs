//! The VS Code grammar (`editors/vscode`) knows every keyword of the lexer's table
//! (`02` §2.2): a keyword added to the language is highlighted, or this fails.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use nolos_syntax::Kw;

#[test]
fn the_grammar_highlights_every_keyword() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../editors/vscode/syntaxes/nolos.tmLanguage.json");
    let grammar: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let words: Vec<String> = grammar["repository"]["keywords"]["patterns"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["match"].as_str())
        .flat_map(|m| {
            m.trim_start_matches("\\b(")
                .trim_end_matches(")\\b")
                .split('|')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    let missing: Vec<&str> = Kw::ALL
        .iter()
        .map(|k| k.as_str())
        .filter(|k| !words.iter().any(|w| w == k))
        .collect();
    assert!(missing.is_empty(), "not highlighted: {missing:?}");
    let extra: Vec<&String> = words
        .iter()
        .filter(|w| !Kw::ALL.iter().any(|k| k.as_str() == w.as_str()))
        .collect();
    assert!(extra.is_empty(), "not keywords: {extra:?}");
}
