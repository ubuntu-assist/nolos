//! Expressions (`docs/02-grammar.md` §3, precedence in §3.1, tightest first):
//!
//! ```ebnf
//! expr        = or_expr ;
//! or_expr     = and_expr { "||" and_expr } ;
//! and_expr    = cmp_expr { "&&" cmp_expr } ;
//! cmp_expr    = add_expr [ ( "==" | "!=" | "<" | ">" | "<=" | ">=" ) add_expr ] ;
//! add_expr    = mul_expr { ( "+" | "-" ) mul_expr } ;
//! mul_expr    = unary { ( "*" | "/" ) unary } ;
//! unary       = [ "!" | "-" ] postfix ;
//! postfix     = primary { call_suffix | "." IDENT | "?" } ;
//! call_suffix = "(" [ arg { "," arg } [ "," ] ] ")" ;
//! arg         = named_arg | expr ;
//! named_arg   = IDENT "=" expr ;
//! primary     = literal | path | "[" [ expr { "," expr } ] "]"
//!             | "(" ")" | "(" expr ")" | "(" expr "," expr { "," expr } ")"
//!             | block | if_expr | match_expr | lambda | "escalate" "(" expr [ "," expr ] ")"
//!             | defer_expr ;
//! defer_expr  = "defer" "reconcile" "(" expr { "," named_arg } ")" "{" { arm } "}" ;
//! lambda      = IDENT "->" expr ;
//! if_expr     = "if" expr block [ "else" ( if_expr | block ) ] ;
//! match_expr  = "match" expr "{" { arm } "}" ;
//! arm         = pattern "=>" ( expr | block ) [ "," ] ;
//! ```
//!
//! Comparisons do not chain (N0021). `x.f(args)` builds a `Method` node; `x.f` a `Field`.

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_syntax::ast::*;
use nolos_syntax::{Kw, TokenKind, P};

use crate::Parser;

impl Parser<'_> {
    /// `expr`. On failure reports N0020 and returns an `ExprKind::Error` node.
    pub(crate) fn expr(&mut self) -> ExprId {
        self.left_assoc(Self::and_expr, &[(P::OrOr, BinOp::Or)])
    }

    fn and_expr(&mut self) -> ExprId {
        self.left_assoc(Self::cmp_expr, &[(P::AndAnd, BinOp::And)])
    }

    /// `cmp_expr = add_expr [ cmp_op add_expr ]`. A second comparison is N0021; it is still
    /// parsed (left-associatively) so that recovery continues after it.
    fn cmp_expr(&mut self) -> ExprId {
        let start = self.current().span.start;
        let mut lhs = self.add_expr();
        let mut count = 0;
        while !self.line_ends_here() {
            let Some(op) = self.cmp_op() else {
                break;
            };
            let token = self.bump();
            if count == 1 {
                self.diags.push(Diagnostic::error(
                    codes::N0021,
                    "comparison operators cannot be chained",
                    Label::new(token.span, "second comparison"),
                    "compare twice and combine with `&&`, e.g. `a < b && b < c`",
                ));
            }
            let rhs = self.add_expr();
            lhs = self.alloc_expr(ExprKind::Binary { op, lhs, rhs }, start);
            count += 1;
        }
        lhs
    }

    fn cmp_op(&self) -> Option<BinOp> {
        Some(match self.kind() {
            TokenKind::Punct(P::EqEq) => BinOp::Eq,
            TokenKind::Punct(P::NotEq) => BinOp::Ne,
            TokenKind::Punct(P::Lt) => BinOp::Lt,
            TokenKind::Punct(P::Gt) => BinOp::Gt,
            TokenKind::Punct(P::Le) => BinOp::Le,
            TokenKind::Punct(P::Ge) => BinOp::Ge,
            _ => return None,
        })
    }

    fn add_expr(&mut self) -> ExprId {
        self.left_assoc(
            Self::mul_expr,
            &[(P::Plus, BinOp::Add), (P::Minus, BinOp::Sub)],
        )
    }

    fn mul_expr(&mut self) -> ExprId {
        self.left_assoc(
            Self::unary,
            &[(P::Star, BinOp::Mul), (P::Slash, BinOp::Div)],
        )
    }

    /// `operand { op operand }`, left-associative. Stops at a line break that ends the
    /// statement (§3.2).
    fn left_assoc(&mut self, operand: fn(&mut Self) -> ExprId, ops: &[(P, BinOp)]) -> ExprId {
        let start = self.current().span.start;
        let mut lhs = operand(self);
        while !self.line_ends_here() {
            let Some(&(_, op)) = ops.iter().find(|(p, _)| self.at_p(*p)) else {
                break;
            };
            self.bump();
            let rhs = operand(self);
            lhs = self.alloc_expr(ExprKind::Binary { op, lhs, rhs }, start);
        }
        lhs
    }

    /// `unary = [ "!" | "-" ] postfix`: at most one prefix operator.
    fn unary(&mut self) -> ExprId {
        let start = self.current().span.start;
        let op = match self.kind() {
            TokenKind::Punct(P::Bang) => UnOp::Not,
            TokenKind::Punct(P::Minus) => UnOp::Neg,
            _ => return self.postfix(),
        };
        self.bump();
        let operand = self.postfix();
        self.alloc_expr(ExprKind::Unary { op, operand }, start)
    }

    /// `postfix = primary { call_suffix | "." IDENT | "?" }`; `.IDENT` directly followed by
    /// a call is a `Method`.
    fn postfix(&mut self) -> ExprId {
        let start = self.current().span.start;
        let mut expr = self.primary();
        // A failed primary is not extended; statement recovery skips the rest.
        if self.m[expr].kind == ExprKind::Error {
            return expr;
        }
        while !self.line_ends_here() {
            let kind = match self.kind() {
                TokenKind::Punct(P::LParen) => ExprKind::Call {
                    callee: expr,
                    args: self.call_args(),
                },
                TokenKind::Punct(P::Dot) => {
                    self.bump();
                    let Some(name) = self.ident("a field or method name") else {
                        return self.alloc_expr(ExprKind::Error, start);
                    };
                    if self.at_p(P::LParen) && !self.line_ends_here() {
                        ExprKind::Method {
                            receiver: expr,
                            method: name,
                            args: self.call_args(),
                        }
                    } else {
                        ExprKind::Field {
                            base: expr,
                            field: name,
                        }
                    }
                }
                TokenKind::Punct(P::Question) => {
                    self.bump();
                    ExprKind::Try(expr)
                }
                _ => break,
            };
            expr = self.alloc_expr(kind, start);
        }
        expr
    }

    /// `call_suffix = "(" [ arg { "," arg } [ "," ] ] ")"`. Newlines are insignificant inside.
    fn call_args(&mut self) -> Vec<Arg> {
        self.bump();
        self.with_newlines(false, |p| {
            let mut args = Vec::new();
            while !p.at_p(P::RParen) && !p.at(TokenKind::Eof) {
                args.push(p.arg());
                if p.eat_p(P::Comma).is_none() {
                    break;
                }
            }
            p.expect_p(P::RParen);
            args
        })
    }

    /// `arg = named_arg | expr`: `IDENT "="` (not `==`) starts a named argument.
    fn arg(&mut self) -> Arg {
        if self.at(TokenKind::Ident) && self.nth_kind(1) == TokenKind::Punct(P::Eq) {
            if let Some(arg) = self.named_arg() {
                return arg;
            }
        }
        let start = self.current().span.start;
        let value = self.expr();
        Arg {
            name: None,
            value,
            span: self.span_from(start),
        }
    }

    /// `named_arg = IDENT "=" expr`, e.g. `round = up`, `expires = 120s`.
    fn named_arg(&mut self) -> Option<Arg> {
        let start = self.current().span.start;
        let name = self.ident("an argument name")?;
        self.expect_p(P::Eq)?;
        let value = self.expr();
        Some(Arg {
            name: Some(name),
            value,
            span: self.span_from(start),
        })
    }

    fn primary(&mut self) -> ExprId {
        let start = self.current().span.start;
        let kind = match self.kind() {
            TokenKind::Int
            | TokenKind::Decimal
            | TokenKind::Percent
            | TokenKind::Duration
            | TokenKind::Money
            | TokenKind::Msisdn
            | TokenKind::Keyword(Kw::True | Kw::False) => {
                let token = self.bump();
                ExprKind::Lit(Lit::Scalar(self.scalar_from(token)))
            }
            TokenKind::StringStart => ExprKind::Lit(self.string_lit()),
            TokenKind::Ident if self.nth_kind(1) == TokenKind::Punct(P::Arrow) => {
                let token = self.bump();
                let param = self.name(token);
                self.bump();
                ExprKind::Lambda {
                    param,
                    body: self.expr(),
                }
            }
            TokenKind::Ident => match self.path() {
                Some(path) => ExprKind::Path(path),
                None => ExprKind::Error,
            },
            TokenKind::Punct(P::LBracket) => self.list(),
            TokenKind::Punct(P::LParen) => return self.paren_expr(),
            TokenKind::Punct(P::LBrace) => match self.block() {
                Some(block) => ExprKind::Block(block),
                None => ExprKind::Error,
            },
            TokenKind::Keyword(Kw::If) => self.if_expr(),
            TokenKind::Keyword(Kw::Match) => self.match_expr(),
            TokenKind::Keyword(Kw::Escalate) => self.escalate(),
            TokenKind::Keyword(Kw::Defer) => self.defer_expr(),
            _ => {
                self.error_expected("an expression");
                let span = self.here();
                return self.m.expr_arena.alloc(Expr {
                    kind: ExprKind::Error,
                    span,
                });
            }
        };
        self.alloc_expr(kind, start)
    }

    /// `"[" [ expr { "," expr } ] "]"`.
    fn list(&mut self) -> ExprKind {
        self.bump();
        self.with_newlines(false, |p| {
            let mut elems = Vec::new();
            if !p.at_p(P::RBracket) {
                elems.push(p.expr());
                while p.eat_p(P::Comma).is_some() {
                    elems.push(p.expr());
                }
            }
            match p.expect_p(P::RBracket) {
                Some(_) => ExprKind::List(elems),
                None => ExprKind::Error,
            }
        })
    }

    /// `()` is the unit value, `(e)` is `e`, `(a, b, …)` is a tuple of 2 or more (ADR-0016).
    fn paren_expr(&mut self) -> ExprId {
        /// Grouping returns the inner expression itself; the other forms build a node.
        enum Paren {
            Grouped(ExprId),
            Node(ExprKind),
        }
        let start = self.bump().span.start;
        let paren = self.with_newlines(false, |p| {
            if p.eat_p(P::RParen).is_some() {
                return Paren::Node(ExprKind::Tuple(Vec::new()));
            }
            let first = p.expr();
            if p.eat_p(P::Comma).is_none() {
                return match p.expect_p(P::RParen) {
                    Some(_) => Paren::Grouped(first),
                    None => Paren::Node(ExprKind::Error),
                };
            }
            let mut elems = vec![first, p.expr()];
            while p.eat_p(P::Comma).is_some() {
                elems.push(p.expr());
            }
            Paren::Node(match p.expect_p(P::RParen) {
                Some(_) => ExprKind::Tuple(elems),
                None => ExprKind::Error,
            })
        });
        match paren {
            Paren::Grouped(inner) => inner,
            Paren::Node(kind) => self.alloc_expr(kind, start),
        }
    }

    /// `if_expr = "if" expr block [ "else" ( if_expr | block ) ]`. `else` may start a new line
    /// (ADR-0011).
    fn if_expr(&mut self) -> ExprKind {
        self.bump();
        let cond = self.expr();
        let Some(then) = self.block() else {
            return ExprKind::Error;
        };
        let otherwise = if self.eat(TokenKind::Keyword(Kw::Else)).is_some() {
            let start = self.current().span.start;
            if self.at_kw(Kw::If) {
                let kind = self.if_expr();
                Some(self.alloc_expr(kind, start))
            } else {
                match self.block() {
                    Some(block) => Some(self.alloc_expr(ExprKind::Block(block), start)),
                    None => return ExprKind::Error,
                }
            }
        } else {
            None
        };
        ExprKind::If {
            cond,
            then,
            otherwise,
        }
    }

    /// `match_expr = "match" expr "{" { arm } "}"`.
    fn match_expr(&mut self) -> ExprKind {
        self.bump();
        let scrutinee = self.expr();
        match self.arm_list("match") {
            Some(arms) => ExprKind::Match { scrutinee, arms },
            None => ExprKind::Error,
        }
    }

    /// `"escalate" "(" expr [ "," expr ] ")"`: the optional second argument is the rail
    /// evidence for the same hold (ADR-0021).
    fn escalate(&mut self) -> ExprKind {
        self.bump();
        if self.expect_p(P::LParen).is_none() {
            return ExprKind::Error;
        }
        let (value, evidence) = self.with_newlines(false, |p| {
            let value = p.expr();
            let evidence = p.eat_p(P::Comma).map(|_| p.expr());
            (value, evidence)
        });
        match self.expect_p(P::RParen) {
            Some(_) => ExprKind::Escalate { value, evidence },
            None => ExprKind::Error,
        }
    }

    /// `defer_expr = "defer" "reconcile" "(" expr { "," named_arg } ")" "{" { arm } "}"`,
    /// an expression of type `()` (ADR-0015).
    fn defer_expr(&mut self) -> ExprKind {
        self.bump();
        if self.expect_kw(Kw::Reconcile).is_none() || self.expect_p(P::LParen).is_none() {
            return ExprKind::Error;
        }
        let header = self.with_newlines(false, |p| {
            let probe = p.expr();
            let mut args = Vec::new();
            while p.eat_p(P::Comma).is_some() {
                args.push(p.named_arg()?);
            }
            p.expect_p(P::RParen)?;
            Some((probe, args))
        });
        let Some((probe, args)) = header else {
            return ExprKind::Error;
        };
        match self.arm_list("reconcile") {
            Some(arms) => ExprKind::Defer { probe, args, arms },
            None => ExprKind::Error,
        }
    }

    /// `"{" { arm } "}"`, `arm = pattern "=>" ( expr | block ) [ "," ]`. Each arm ends at a
    /// line break once its body is complete; after an error, parsing resumes on the next line.
    /// Returns `None` only when the opening `{` is missing.
    ///
    /// An arm whose `=>` is followed by `}` or by a line that is itself an arm is N0022: the
    /// body is missing, and the next line is not taken as the body.
    fn arm_list(&mut self, construct: &str) -> Option<Vec<Arm>> {
        self.expect_p(P::LBrace)?;
        let arms = self.with_newlines(true, |p| {
            let mut arms = Vec::new();
            while !p.at_p(P::RBrace) && !p.at(TokenKind::Eof) && !p.at_item_start() {
                let (start, before, errors) = (p.current().span.start, p.pos, p.diags.len());
                let pat = p.pattern();
                if let Some(arrow) = p.expect_p(P::FatArrow) {
                    let body = if p.arm_body_missing() {
                        p.missing_arm_body(arrow.span, construct)
                    } else {
                        p.expr()
                    };
                    p.eat_p(P::Comma);
                    let span = p.span_from(start);
                    arms.push(Arm { pat, body, span });
                }
                if p.diags.len() > errors {
                    p.recover_stmt();
                } else if p.pos == before {
                    p.bump();
                }
            }
            arms
        });
        // A missing `}` is reported, but the arms are kept (as for blocks).
        self.expect_p(P::RBrace);
        Some(arms)
    }

    /// Just after an arm's `=>`: whether its body is missing, i.e. the next token is the closing
    /// `}`, or it starts a new line that contains a `=>` outside brackets. A body line cannot
    /// contain a top-level `=>` (nested arms sit inside braces; lambdas use `->`), so such a
    /// line is the next arm.
    fn arm_body_missing(&self) -> bool {
        let first = self.current();
        if first.kind == TokenKind::Punct(P::RBrace) {
            return true;
        }
        if !first.preceded_by_newline {
            return false;
        }
        let mut depth = 0u32;
        for (i, token) in self.toks[self.pos..].iter().enumerate() {
            if i > 0 && token.preceded_by_newline {
                return false;
            }
            match token.kind {
                TokenKind::Eof => return false,
                TokenKind::Punct(P::LParen | P::LBracket | P::LBrace) => depth += 1,
                TokenKind::Punct(P::RParen | P::RBracket | P::RBrace) if depth == 0 => {
                    return false;
                }
                TokenKind::Punct(P::RParen | P::RBracket | P::RBrace) => depth -= 1,
                TokenKind::Punct(P::FatArrow) if depth == 0 => return true,
                _ => {}
            }
        }
        false
    }

    /// Reports N0022 at an arm's `=>` and returns a placeholder body, consuming nothing.
    fn missing_arm_body(&mut self, arrow: nolos_span::Span, construct: &str) -> ExprId {
        self.diags.push(Diagnostic::error(
            codes::N0022,
            format!("{construct} arm has no body"),
            Label::new(arrow, "nothing follows this `=>`"),
            "write the arm's value after `=>`, e.g. `Committed(r) => hold.post(r)`; it may \
             continue on the next line",
        ));
        let span = self.here();
        self.m.expr_arena.alloc(Expr {
            kind: ExprKind::Error,
            span,
        })
    }

    /// Whether the current token can begin an expression.
    pub(crate) fn can_start_expr(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Ident
                | TokenKind::Int
                | TokenKind::Decimal
                | TokenKind::Percent
                | TokenKind::Duration
                | TokenKind::Money
                | TokenKind::Msisdn
                | TokenKind::StringStart
                | TokenKind::Punct(P::LParen | P::LBracket | P::LBrace | P::Bang | P::Minus)
                | TokenKind::Keyword(
                    Kw::If | Kw::Match | Kw::Escalate | Kw::Defer | Kw::True | Kw::False
                )
        )
    }

    pub(crate) fn alloc_expr(&mut self, kind: ExprKind, start: u32) -> ExprId {
        let span = self.span_from(start);
        self.m.expr_arena.alloc(Expr { kind, span })
    }

    // --- strings -----------------------------------------------------------------------------

    /// `STRING`: text pieces (escapes decoded) and `{expr}` interpolations. Lexer `Error`
    /// tokens inside the string were already reported and are skipped.
    pub(crate) fn string_lit(&mut self) -> Lit {
        self.bump();
        let mut parts = Vec::new();
        loop {
            match self.kind() {
                TokenKind::StringText => {
                    let token = self.bump();
                    let text = decode_escapes(self.text(token));
                    let text = self.m.symbols.intern(&text);
                    parts.push(StrPart::Text {
                        text,
                        span: token.span,
                    });
                }
                TokenKind::InterpStart => {
                    self.bump();
                    let expr = self.with_newlines(false, |p| p.expr());
                    if self.eat(TokenKind::InterpEnd).is_none() {
                        self.error_expected("`}` to close the interpolation");
                        self.skip_to_interp_end();
                    }
                    parts.push(StrPart::Interp(expr));
                }
                TokenKind::Error => {
                    self.bump();
                }
                TokenKind::StringEnd => {
                    self.bump();
                    return Lit::Str(parts);
                }
                // Unterminated: the lexer reported N0013.
                _ => return Lit::Str(parts),
            }
        }
    }

    /// Skips to just after the `InterpEnd` that closes the current interpolation, or to the
    /// end of the string.
    fn skip_to_interp_end(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.kind() {
                TokenKind::Eof => return,
                TokenKind::StringEnd if depth == 0 => return,
                TokenKind::InterpStart => depth += 1,
                TokenKind::InterpEnd if depth == 0 => {
                    self.bump();
                    return;
                }
                TokenKind::InterpEnd => depth -= 1,
                _ => {}
            }
            self.bump();
        }
    }
}

/// Decodes the escapes the lexer accepted (`\n \t \\ \" \{ \}` and `\u{…}`). Anything else
/// is kept as written; the lexer has already rejected it.
fn decode_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(e @ ('\\' | '"' | '{' | '}')) => out.push(e),
            Some('u') if chars.peek() == Some(&'{') => {
                chars.next();
                let hex: String = chars.by_ref().take_while(|&c| c != '}').collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(decoded) => out.push(decoded),
                    None => out.push_str(&format!("\\u{{{hex}}}")),
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::decode_escapes;

    #[test]
    fn escapes_decode() {
        assert_eq!(decode_escapes(r"a\nb\tc"), "a\nb\tc");
        assert_eq!(decode_escapes(r#"\\ \" \{ \}"#), "\\ \" { }");
        assert_eq!(decode_escapes(r"caf\u{E9} \u{1F600}"), "café 😀");
        assert_eq!(decode_escapes("plain"), "plain");
    }
}
