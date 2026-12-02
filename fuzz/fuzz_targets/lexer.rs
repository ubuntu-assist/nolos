//! Lexer fuzz target: the lexer must never panic, and its output must stay well-formed on any
//! input (`docs/10-testing.md`, M1).

#![no_main]
#![deny(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use nolos_currency::CurrencyTable;
use nolos_diagnostics::codes;
use nolos_lexer::lex_with;
use nolos_span::SourceMap;
use nolos_syntax::{Keywords, TokenKind};

fuzz_target!(|data: &[u8]| {
    // Source files are UTF-8; invalid bytes become U+FFFD, which the lexer must also handle.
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

    // Exactly one Eof, at the end.
    assert_eq!(lexed.tokens.last().map(|t| t.kind), Some(TokenKind::Eof));
    let eofs = lexed
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Eof)
        .count();
    assert_eq!(eofs, 1);

    // Spans are in order, do not overlap, and lie on character boundaries.
    let mut prev_end = 0;
    for token in &lexed.tokens {
        assert!(token.span.start >= prev_end, "overlapping token {token:?}");
        assert!(src.get(token.span.range()).is_some(), "bad span {token:?}");
        prev_end = token.span.end;
    }
    assert!(lexed.tokens.first().is_some_and(|t| !t.preceded_by_newline));

    // Every Error token has its diagnostic, and every diagnostic points into the source. The
    // one exception is N0017, on a keyword token: at most once, only with French allowed, and
    // only once the module has a language.
    let errors = lexed
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Error)
        .count();
    let mixed = lexed
        .diagnostics
        .iter()
        .filter(|d| d.code == codes::N0017)
        .count();
    assert_eq!(errors + mixed, lexed.diagnostics.len());
    assert!(mixed <= 1);
    assert!(mixed == 0 || (keywords == Keywords::EnglishAndFrench && lexed.language.is_some()));
    if keywords == Keywords::English {
        assert!(lexed.language.is_none_or(|l| l == nolos_syntax::Lang::En));
    }
    for diagnostic in &lexed.diagnostics {
        let labels = std::iter::once(&diagnostic.primary).chain(&diagnostic.secondary);
        for label in labels {
            assert!(src.get(label.span.range()).is_some(), "{diagnostic:?}");
        }
    }
    // Rendering is ~5x the cost of lexing, so render only the first two per input; across
    // the corpus every kind of diagnostic still gets rendered.
    for diagnostic in lexed.diagnostics.iter().take(2) {
        assert!(diagnostic.render(&map).is_ok(), "{diagnostic:?}");
    }
});
