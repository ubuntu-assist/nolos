//! Property: the lexer's MSISDN rule treats newlines exactly as the parser's §3.2 rule does
//! (ADR-0020).
//!
//! Random programs nest blocks, parentheses, brackets, calls and string interpolations. In
//! each context a line-start `+…` is placed where the parser's newline rule decides its
//! meaning:
//! - inside `( )`, `[ ]` and interpolations newlines are insignificant, so `+12345678`
//!   continues an addition (8 digits is also a valid MSISDN length, so the lexer must decide);
//! - in a block, a line break ends the statement, so `+237670000000` is a new MSISDN
//!   statement.
//!
//! The programs are valid by construction, so they must parse with no diagnostics. If the
//! lexer chose the wrong token either way, the parser would report an error.

#![allow(clippy::unwrap_used)]

use nolos_currency::CurrencyTable;
use nolos_lexer::lex;
use nolos_parser::parse;
use nolos_span::SourceMap;
use proptest::prelude::*;

fn expr() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        Just("a".to_owned()),
        Just("1".to_owned()),
        Just("5000 XAF".to_owned()),
        Just("x.y".to_owned()),
        Just("f()".to_owned()),
        Just("r?".to_owned()),
        Just("\"text\"".to_owned()),
    ];
    leaf.prop_recursive(5, 48, 2, |inner| {
        prop_oneof![
            // Insignificant newlines: the line-start `+` continues the expression.
            inner.clone().prop_map(|e| format!("({e}\n+12345678)")),
            inner.clone().prop_map(|e| format!("[{e}\n+12345678]")),
            inner
                .clone()
                .prop_map(|e| format!("\"{{{e}\n+12345678}}\"")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("f({a},\n{b}\n+12345678)")),
            // Significant newlines: the line-start `+…` is a new MSISDN statement.
            inner
                .clone()
                .prop_map(|e| format!("{{\n{e}\n+237670000000\n}}")),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| format!("{{\nlet v = {a}\n+237670000000\n{b}\n}}")),
            // Same-line operators, to vary what precedes each line break.
            (inner.clone(), inner).prop_map(|(a, b)| format!("{a} + {b}")),
        ]
    })
}

/// 512 cases by default; set `PROPTEST_CASES` for longer runs (e.g. nightly).
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(512)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn lexer_and_parser_agree_on_line_start_plus(body in expr()) {
        let src = format!("fn t() {{\n{body}\n+237670000000\n}}\n");
        let mut map = SourceMap::new();
        let file = map.add("prop.nolos", src.as_str()).unwrap();
        let lexed = lex(file, &src, &CurrencyTable::iso());
        let parsed = parse(file, &src, &lexed.tokens);
        let rendered: Vec<String> = lexed
            .diagnostics
            .iter()
            .chain(&parsed.diagnostics)
            .map(|d| d.render(&map).unwrap())
            .collect();
        prop_assert!(rendered.is_empty(), "\n{src}\n{}", rendered.join("\n"));
    }
}
