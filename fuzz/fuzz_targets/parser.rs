//! Parser fuzz target: the parser must never panic, must always return a module, and every
//! node and diagnostic span must lie inside the source on character boundaries
//! (`docs/02-grammar.md` §4, M2).

#![no_main]
#![deny(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use nolos_currency::CurrencyTable;
use nolos_lexer::lex_with;
use nolos_parser::parse;
use nolos_span::{SourceMap, Span};
use nolos_syntax::Keywords;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let mut map = SourceMap::new();
    let Ok(file) = map.add("fuzz.nolos", src.as_ref()) else {
        return;
    };
    // An odd first byte allows French keywords too (ADR-0056).
    let keywords = if data.first().is_some_and(|b| b & 1 == 1) {
        Keywords::EnglishAndFrench
    } else {
        Keywords::English
    };
    let lexed = lex_with(file, &src, &CurrencyTable::iso(), keywords);
    let parsed = parse(file, &src, &lexed.tokens);
    let m = &parsed.module;

    let in_source = |span: Span| src.get(span.range()).is_some();
    assert!(in_source(m.span));
    let spans = m
        .item_arena
        .iter()
        .map(|(_, n)| n.span)
        .chain(m.expr_arena.iter().map(|(_, n)| n.span))
        .chain(m.stmt_arena.iter().map(|(_, n)| n.span))
        .chain(m.pat_arena.iter().map(|(_, n)| n.span))
        .chain(m.type_arena.iter().map(|(_, n)| n.span))
        .chain(m.block_arena.iter().map(|(_, n)| n.span));
    for span in spans {
        assert!(in_source(span), "node span {span:?} outside the source");
    }

    for diagnostic in &parsed.diagnostics {
        let labels = std::iter::once(&diagnostic.primary).chain(&diagnostic.secondary);
        for label in labels {
            assert!(in_source(label.span), "{diagnostic:?}");
        }
    }
    // Rendering is costly; render a couple per input (see the lexer target).
    for diagnostic in parsed.diagnostics.iter().take(2) {
        assert!(diagnostic.render(&map).is_ok(), "{diagnostic:?}");
    }
});
