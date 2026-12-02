//! The VS Code grammar (`editors/vscode`) knows every keyword of the lexer's tables, English and
//! French (`02` §2.2, ADR-0056): a keyword added to the language is highlighted, or this fails.
//! The grammar cannot read `nolos.toml`, so it highlights the French words in every package.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use nolos_syntax::Kw;

#[test]
fn the_grammar_highlights_every_keyword_in_both_languages() {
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
    let spellings: Vec<&str> = Kw::ALL
        .iter()
        .flat_map(|k| [k.as_str(), k.french()])
        .collect();
    let missing: Vec<&&str> = spellings
        .iter()
        .filter(|k| !words.iter().any(|w| w == *k))
        .collect();
    assert!(missing.is_empty(), "not highlighted: {missing:?}");
    let extra: Vec<&String> = words
        .iter()
        .filter(|w| !spellings.contains(&w.as_str()))
        .collect();
    assert!(extra.is_empty(), "not keywords: {extra:?}");
}
