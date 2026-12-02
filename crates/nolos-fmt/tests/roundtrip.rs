//! The formatter changes layout only (ADR-0054): on every program in `examples/`, every
//! snippet of `docs/12-examples.md`, every adapter in `rails/` and every file of `tests/` that
//! parses, `format(x)` parses to the same syntax tree (or, for an adapter, loads to the same
//! adapter), keeps every comment, and is a fixed point: `format(format(x)) == format(x)`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_span::SourceMap;
use nolos_syntax::Keywords;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.map(|e| e.unwrap().path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "nolos") {
            out.push(p);
        }
    }
}

/// The syntax tree of program `text`, spans left out, if it lexes and parses with no error.
fn tree(text: &str, keywords: Keywords) -> Option<String> {
    let mut sources = SourceMap::new();
    let file = sources.add("x.nolos", text.to_owned()).unwrap();
    let lexed = nolos_lexer::lex_with(file, text, &CurrencyTable::iso(), keywords);
    let parsed = nolos_parser::parse(file, text, &lexed.tokens);
    let broken = lexed
        .diagnostics
        .iter()
        .chain(&parsed.diagnostics)
        .any(|d| d.is_error());
    (!broken).then(|| nolos_syntax::print(&parsed.module))
}

/// The adapter `text` loads to, if it loads.
fn adapter(text: &str) -> Option<nolos_rails::Adapter> {
    let mut sources = SourceMap::new();
    let file = sources.add("x.rail.nolos", text.to_owned()).unwrap();
    nolos_rails::load(file, text).ok()
}

/// Every comment of `text`, in order: `//…` to the end of the line, outside strings.
fn comments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut in_str = false;
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'/' if !in_str && b.get(i + 1) == Some(&b'/') => {
                    out.push(line[i..].trim_end().to_owned());
                    break;
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

/// Checks one source, of a package with keyword tables `keywords`; `None` if it is not
/// formattable (it does not parse or load).
fn check(name: &str, text: &str, is_adapter: bool, keywords: Keywords) -> Option<()> {
    let formatted = nolos_fmt::format_with(text, is_adapter, keywords).ok()?;
    if is_adapter {
        assert_eq!(
            adapter(&formatted),
            adapter(text),
            "{name}: the adapter changed"
        );
    } else {
        assert_eq!(
            tree(&formatted, keywords),
            tree(text, keywords),
            "{name}: the syntax tree changed"
        );
    }
    assert_eq!(
        comments(&formatted),
        comments(text),
        "{name}: a comment changed"
    );
    let again = nolos_fmt::format_with(&formatted, is_adapter, keywords).unwrap();
    assert_eq!(again, formatted, "{name}: formatting is not idempotent");
    Some(())
}

#[test]
fn every_program_and_adapter_keeps_its_tree_and_comments() {
    let mut all = Vec::new();
    for dir in ["examples", "rails", "tests"] {
        files(&root().join(dir), &mut all);
    }
    let (mut formatted, mut skipped) = (0, Vec::new());
    for f in &all {
        let name = f.strip_prefix(root()).unwrap_or(f).display().to_string();
        let text = fs::read_to_string(f).unwrap();
        let is_adapter = name.ends_with(".rail.nolos");
        // `examples/nolos.toml` allows French keywords (ADR-0056).
        let keywords = if name.starts_with("examples") {
            Keywords::EnglishAndFrench
        } else {
            Keywords::English
        };
        match check(&name, &text, is_adapter, keywords) {
            Some(()) => formatted += 1,
            None => skipped.push(name),
        }
    }
    // Every example and built-in adapter formats; only `tests/` inputs that are broken on purpose
    // (lexer, parser and loader failures) may not.
    for s in &skipped {
        assert!(s.starts_with("tests/"), "{s} does not format");
    }
    assert!(formatted > 150, "only {formatted} files formatted");
}

#[test]
fn every_docs_snippet_keeps_its_tree_and_comments() {
    let doc = fs::read_to_string(root().join("docs/12-examples.md")).unwrap();
    let mut n = 0;
    for (i, block) in doc.split("```nolos\n").skip(1).enumerate() {
        let code = block.split("\n```").next().unwrap_or_default();
        let text = format!("{code}\n");
        // The snippets are the examples package's, which allows French keywords.
        let fr = Keywords::EnglishAndFrench;
        if check(&format!("docs/12 snippet {i}"), &text, false, fr).is_some() {
            n += 1;
        }
    }
    assert!(n >= 6, "only {n} snippets formatted");
}

/// A module keeps its keyword language (ADR-0056): French stays French, English stays English,
/// in a package that allows both; and the two print the same tree.
#[test]
fn a_module_keeps_its_keyword_language() {
    let fr = Keywords::EnglishAndFrench;
    let french = "flux f(x: Bool) -> Bool {\n  si x { renvoie vrai } sinon { faux }\n}\n";
    let english = "flow f(x: Bool) -> Bool {\n  if x { return true } else { false }\n}\n";
    let f = nolos_fmt::format_with(french, false, fr).unwrap();
    let e = nolos_fmt::format_with(english, false, fr).unwrap();
    assert!(
        f.starts_with("flux f(") && f.contains("si x") && f.contains("sinon"),
        "{f}"
    );
    assert!(
        e.starts_with("flow f(") && e.contains("if x") && e.contains("else"),
        "{e}"
    );
    assert_eq!(tree(&f, fr), tree(&e, fr));
    // Without `keywords = "fr"`, French is not a language: the module does not parse.
    assert!(nolos_fmt::format(french, false).is_err());
}

#[test]
fn broken_code_is_refused_not_guessed() {
    assert!(nolos_fmt::format("flow f( {", false).is_err());
    assert!(nolos_fmt::format("adapter X {", true).is_err());
}
