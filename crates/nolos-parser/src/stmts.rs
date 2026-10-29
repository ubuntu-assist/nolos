//! Blocks, statements and patterns (`docs/02-grammar.md` §3):
//!
//! ```ebnf
//! block       = "{" { stmt } [ expr ] "}" ;
//! stmt        = let_stmt | for_stmt | return_stmt | expr_stmt ;
//! let_stmt    = "let" pattern [ ":" type ] "=" expr [ ";" ] ;
//! return_stmt = "return" [ expr ] [ ";" ] ;
//! for_stmt    = "for" pattern "in" expr block ;
//! expr_stmt   = expr [ ";" ] ;
//! pattern     = IDENT | "_" | "(" ")" | "(" pattern ")"
//!             | "(" pattern "," pattern { "," pattern } ")"
//!             | path [ "(" pattern { "," pattern } ")" ] ;
//! ```
//!
//! A block's final expression statement without `;` is its tail (its value). Statements end at
//! a line break when the expression is complete (§3.2); `;` is optional.

use nolos_syntax::ast::*;
use nolos_syntax::{Kw, TokenKind, P};

use crate::Parser;

impl Parser<'_> {
    /// `block = "{" { stmt } [ expr ] "}"`.
    pub(crate) fn block(&mut self) -> Option<BlockId> {
        let start = self.current().span.start;
        self.expect_p(P::LBrace)?;
        let (stmts, tail) = self.with_newlines(true, |p| p.block_body());
        // A missing `}` is reported, but the block is kept so its statements survive.
        self.expect_p(P::RBrace);
        let span = self.span_from(start);
        Some(self.m.block_arena.alloc(Block { stmts, tail, span }))
    }

    /// Statements up to (not including) the closing `}`, and the tail expression if any.
    fn block_body(&mut self) -> (Vec<StmtId>, Option<ExprId>) {
        let mut stmts = Vec::new();
        let mut tail = None;
        // An item keyword or `@` cannot occur in a body: the `}` is missing (§4).
        while !self.at_p(P::RBrace) && !self.at(TokenKind::Eof) && !self.at_item_start() {
            let (start, before, errors) = (self.current().span.start, self.pos, self.diags.len());
            let (kind, has_semi) = self.stmt();
            if self.diags.len() > errors {
                self.recover_stmt();
            } else if self.pos == before {
                self.bump();
            }
            // The last expression statement without `;` is the block's value.
            if let (StmtKind::Expr(expr), false, true) = (&kind, has_semi, self.at_p(P::RBrace)) {
                tail = Some(*expr);
                continue;
            }
            let span = self.span_from(start);
            stmts.push(self.m.stmt_arena.alloc(Stmt { kind, span }));
        }
        (stmts, tail)
    }

    /// One statement, and whether it ended with `;` (`for` takes none: its block ends it).
    fn stmt(&mut self) -> (StmtKind, bool) {
        let kind = match self.kind() {
            TokenKind::Keyword(Kw::Let) => self.let_stmt(),
            TokenKind::Keyword(Kw::Return) => self.return_stmt(),
            TokenKind::Keyword(Kw::For) => self.for_stmt(),
            _ => StmtKind::Expr(self.expr()),
        };
        let has_semi = !matches!(kind, StmtKind::For { .. }) && self.eat_p(P::Semi).is_some();
        (kind, has_semi)
    }

    /// `let_stmt = "let" pattern [ ":" type ] "=" expr`.
    fn let_stmt(&mut self) -> StmtKind {
        self.bump();
        let pat = self.pattern();
        let ty = if self.eat_p(P::Colon).is_some() {
            Some(self.ty())
        } else {
            None
        };
        if self.expect_p(P::Eq).is_none() {
            return StmtKind::Error;
        }
        let init = self.expr();
        StmtKind::Let { pat, ty, init }
    }

    /// `return_stmt = "return" [ expr ]`. The value must start on the same line.
    fn return_stmt(&mut self) -> StmtKind {
        self.bump();
        let ends = self.at_p(P::RBrace)
            || self.at_p(P::Semi)
            || self.at(TokenKind::Eof)
            || (self.newline_significant && self.current().preceded_by_newline);
        if ends || !self.can_start_expr() {
            StmtKind::Return(None)
        } else {
            StmtKind::Return(Some(self.expr()))
        }
    }

    /// `for_stmt = "for" pattern "in" expr block`.
    fn for_stmt(&mut self) -> StmtKind {
        self.bump();
        let pat = self.pattern();
        if self.expect_kw(Kw::In).is_none() {
            return StmtKind::Error;
        }
        let iter = self.expr();
        match self.block() {
            Some(body) => StmtKind::For { pat, iter, body },
            None => StmtKind::Error,
        }
    }

    /// After an error in a statement: skips to a §4 sync point, i.e. the next line, `;`, the
    /// enclosing `}`, a statement keyword (`let match defer for return`) or an item keyword,
    /// skipping bracketed groups whole. A sync token is never consumed: it begins the next
    /// statement, arm or item. (Callers skip one token if a statement consumed nothing.)
    pub(crate) fn recover_stmt(&mut self) {
        loop {
            let token = self.current();
            match token.kind {
                TokenKind::Eof | TokenKind::Punct(P::RBrace) => return,
                _ if token.preceded_by_newline
                    || self.at_stmt_keyword()
                    || self.at_item_start() =>
                {
                    return;
                }
                TokenKind::Punct(P::Semi) => {
                    self.bump();
                    return;
                }
                TokenKind::Punct(P::LBrace) => {
                    self.skip_group();
                }
                TokenKind::Punct(P::LParen | P::LBracket) => self.skip_brackets(),
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// At `(` or `[`: consumes up to the matching closer (or a `}` / end of file).
    fn skip_brackets(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.kind() {
                TokenKind::Eof | TokenKind::Punct(P::RBrace) => return,
                TokenKind::Punct(P::LParen | P::LBracket) => depth += 1,
                TokenKind::Punct(P::RParen | P::RBracket) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.bump();
                        return;
                    }
                }
                _ => {}
            }
            self.bump();
        }
    }

    // --- patterns ----------------------------------------------------------------------------

    /// `pattern`. A bare identifier is a binding when it starts with a lowercase letter or `_`,
    /// and a variant when it starts with an uppercase letter (ADR-0015, rule 3a); `_` alone is
    /// the wildcard. `( … )` follows ADR-0017.
    pub(crate) fn pattern(&mut self) -> PatId {
        let start = self.current().span.start;
        let kind = match self.kind() {
            TokenKind::Ident if self.text(self.current()) == "_" => {
                self.bump();
                PatternKind::Wild
            }
            TokenKind::Ident => self.ident_pattern(),
            TokenKind::Punct(P::LParen) => return self.paren_pattern(),
            _ => {
                self.error_expected("a pattern");
                let span = self.here();
                return self.m.pat_arena.alloc(Pattern {
                    kind: PatternKind::Error,
                    span,
                });
            }
        };
        let span = self.span_from(start);
        self.m.pat_arena.alloc(Pattern { kind, span })
    }

    fn ident_pattern(&mut self) -> PatternKind {
        let is_path = self.nth_kind(1) == TokenKind::Punct(P::ColonColon);
        let is_variant_call = self.nth_kind(1) == TokenKind::Punct(P::LParen);
        let uppercase = self
            .text(self.current())
            .starts_with(|c: char| c.is_ascii_uppercase());
        if !is_path && !is_variant_call && !uppercase {
            let token = self.bump();
            return PatternKind::Bind(self.name(token));
        }
        let Some(path) = self.path() else {
            return PatternKind::Error;
        };
        if self.eat_p(P::LParen).is_none() {
            return PatternKind::Variant { path, fields: None };
        }
        let mut fields = vec![self.with_newlines(false, |p| p.pattern())];
        while self.eat_p(P::Comma).is_some() {
            fields.push(self.with_newlines(false, |p| p.pattern()));
        }
        if self.expect_p(P::RParen).is_none() {
            return PatternKind::Error;
        }
        PatternKind::Variant {
            path,
            fields: Some(fields),
        }
    }

    /// `()` is the unit pattern, `(p)` is `p`, `(a, b, …)` is a tuple of 2 or more (ADR-0017).
    fn paren_pattern(&mut self) -> PatId {
        let start = self.bump().span.start;
        let alloc = |p: &mut Self, kind| {
            let span = p.span_from(start);
            p.m.pat_arena.alloc(Pattern { kind, span })
        };
        if self.eat_p(P::RParen).is_some() {
            return alloc(self, PatternKind::Tuple(Vec::new()));
        }
        let first = self.with_newlines(false, |p| p.pattern());
        if self.eat_p(P::Comma).is_none() {
            if self.expect_p(P::RParen).is_none() {
                return alloc(self, PatternKind::Error);
            }
            return first;
        }
        let mut elems = vec![first, self.with_newlines(false, |p| p.pattern())];
        while self.eat_p(P::Comma).is_some() {
            elems.push(self.with_newlines(false, |p| p.pattern()));
        }
        let kind = match self.expect_p(P::RParen) {
            Some(_) => PatternKind::Tuple(elems),
            None => PatternKind::Error,
        };
        alloc(self, kind)
    }
}
