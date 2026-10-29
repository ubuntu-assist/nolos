//! `docs/12-examples.md` stays consistent with the parser and with `examples/`:
//! - every negative example parses (it must fail in a later phase, not in parsing) and cites
//!   only registered diagnostic codes;
//! - every canonical example's code block is identical to its file in `examples/`
//!   (CLAUDE.md rule 5).

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use nolos_currency::CurrencyTable;
use nolos_lexer::lex;
use nolos_parser::parse;
use nolos_span::SourceMap;
use nolos_syntax::print;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The ```` ```nolos ```` code blocks after each `## heading`, as `(heading, code)`.
fn code_blocks(doc: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut lines = doc.lines();
    while let Some(line) = lines.next() {
        if let Some(h) = line.strip_prefix("## ") {
            heading = h.trim().to_owned();
        } else if line.trim() == "```nolos" {
            let code: Vec<&str> = lines.by_ref().take_while(|l| l.trim() != "```").collect();
            blocks.push((heading.clone(), code.join("\n") + "\n"));
        }
    }
    blocks
}

/// Splits the negative examples at each `// N…` header line: `(codes, snippet)`.
fn negative_snippets(code: &str) -> Vec<(Vec<String>, String)> {
    let mut snippets: Vec<(Vec<String>, String)> = Vec::new();
    for line in code.lines() {
        if let Some(header) = line.trim().strip_prefix("// N") {
            let codes = format!("N{header}")
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|w| {
                    w.len() == 5 && w.starts_with('N') && w[1..].bytes().all(|b| b.is_ascii_digit())
                })
                .map(str::to_owned)
                .collect();
            snippets.push((codes, String::new()));
        } else if let Some((_, text)) = snippets.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    snippets
}

#[test]
fn negative_examples_parse() {
    let doc = fs::read_to_string(root().join("docs/12-examples.md")).unwrap();
    let registry = fs::read_to_string(root().join("docs/09-diagnostics.md")).unwrap();
    let (_, code) = code_blocks(&doc)
        .into_iter()
        .find(|(heading, _)| heading.starts_with("Negative examples"))
        .expect("docs/12-examples.md has a negative examples section");
    let snippets = negative_snippets(&code);
    assert!(
        snippets.len() >= 4,
        "found {} negative examples",
        snippets.len()
    );

    // Snapshots are numbered: two negative examples may cite the same codes.
    for (index, (codes, snippet)) in snippets.into_iter().enumerate() {
        assert!(
            !codes.is_empty(),
            "negative example without a code:\n{snippet}"
        );
        for c in &codes {
            assert!(
                registry.contains(&format!("| {c} |")),
                "{c} is not registered in 09-diagnostics.md"
            );
        }
        // Statement fragments are wrapped in a function body; items parse as they are.
        let starts_item =
            snippet.trim_start().starts_with("fn ") || snippet.trim_start().starts_with("flow ");
        let src = if starts_item {
            snippet.clone()
        } else {
            format!("fn negative() {{\n{snippet}}}\n")
        };

        let mut map = SourceMap::new();
        let file = map.add("negative.nolos", src.as_str()).unwrap();
        let lexed = lex(file, &src, &CurrencyTable::iso());
        let parsed = parse(file, &src, &lexed.tokens);
        let errors: Vec<String> = lexed
            .diagnostics
            .iter()
            .chain(&parsed.diagnostics)
            .map(|d| d.render(&map).unwrap())
            .collect();
        assert!(
            errors.is_empty(),
            "negative example for {codes:?} does not parse:\n{src}\n{}",
            errors.join("\n")
        );

        insta::with_settings!({
            snapshot_path => "../../../tests/parser/snapshots",
            prepend_module_to_snapshot => false,
            omit_expression => true,
            description => src.as_str(),
        }, {
            insta::assert_snapshot!(format!("negative@{}_{}", index + 1, codes.join("_")), print(&parsed.module));
        });
    }
}

#[test]
fn canonical_examples_match_their_files() {
    let doc = fs::read_to_string(root().join("docs/12-examples.md")).unwrap();
    let mut checked = 0;
    for (heading, code) in code_blocks(&doc) {
        let Some(name) = heading
            .split_whitespace()
            .next()
            .filter(|n| n.ends_with(".nolos"))
        else {
            continue;
        };
        let file = fs::read_to_string(root().join("examples").join(name)).unwrap_or_else(|_| {
            panic!("examples/{name} is missing (documented in 12-examples.md)")
        });
        assert_eq!(
            file, code,
            "examples/{name} differs from its block in docs/12-examples.md"
        );
        checked += 1;
    }
    assert_eq!(checked, 7, "expected the 7 canonical examples");
}
