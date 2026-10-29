//! Statement termination by newlines (`docs/02-grammar.md` §3.2, ADR-0011), checked on real
//! token streams with `nolos_syntax::newline_ends_statement`.

#![allow(clippy::unwrap_used)]

use nolos_currency::CurrencyTable;
use nolos_lexer::lex;
use nolos_span::SourceMap;
use nolos_syntax::newline_ends_statement;

/// The source text of every token before which a newline ends a statement.
fn terminators(src: &str) -> Vec<String> {
    let mut map = SourceMap::new();
    let file = map.add("t.nolos", src).unwrap();
    let tokens = lex(file, src, &CurrencyTable::iso()).tokens;
    tokens
        .windows(2)
        .filter(|pair| newline_ends_statement(pair[0].kind, pair[1]))
        .map(|pair| src[pair[1].span.range()].to_owned())
        .collect()
}

#[test]
fn closing_brace_then_else_on_the_next_line_continues_the_if() {
    let src = "\
if a > b {
  x
}
else {
  y
}
let z = 1";
    // Only `let` starts a new statement. `x` and `y` follow `{`; `}` and `else` are
    // continuation tokens.
    assert_eq!(terminators(src), ["let"]);
}

#[test]
fn leading_dot_method_chain_continues_the_expression() {
    let src = "\
let total = staff
  .map(e -> e.salary)
  .sum()
let n = 1";
    assert_eq!(terminators(src), ["let"]);
}

#[test]
fn a_complete_expression_ends_at_the_newline() {
    assert_eq!(terminators("let a = 1\nlet b = 2"), ["let"]);
    // A leading `-` is not a continuation token: it starts a new statement.
    assert_eq!(terminators("a\n-b"), ["-"]);
}

#[test]
fn trailing_operators_and_open_brackets_continue_the_statement() {
    assert_eq!(terminators("let a = 1 +\n  2"), Vec::<String>::new());
    assert_eq!(terminators("let a =\n  1"), Vec::<String>::new());
    assert_eq!(terminators("f(\n  a,\n  b\n)"), Vec::<String>::new());
    assert_eq!(terminators("[\n  1,\n  2\n]"), Vec::<String>::new());
    assert_eq!(terminators("x ->\n  y"), Vec::<String>::new());
    assert_eq!(
        terminators("Committed(r) =>\n  hold.post(r)"),
        Vec::<String>::new()
    );
    assert_eq!(terminators("a &&\n  b ||\n  c"), Vec::<String>::new());
}

#[test]
fn closing_brackets_on_their_own_line_do_not_terminate() {
    assert_eq!(terminators("{\n  a\n}"), Vec::<String>::new());
    assert_eq!(terminators("f(a\n)"), Vec::<String>::new());
    assert_eq!(terminators("[a\n]"), Vec::<String>::new());
}

#[test]
fn comments_between_lines_still_count_as_line_breaks() {
    assert_eq!(terminators("let a = 1 // one\nlet b = 2"), ["let"]);
    assert_eq!(terminators("let a = 1 /*\n*/ let b = 2"), ["let"]);
    assert_eq!(
        terminators("let a = 1 /* same line */ let b = 2"),
        Vec::<String>::new()
    );
}
