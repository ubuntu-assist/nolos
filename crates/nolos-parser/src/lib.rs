//! Recursive-descent parser: tokens to AST (`docs/02-grammar.md` §3, §4).
//!
//! The parser never fails hard: it always returns a complete [`Module`], with `Error` nodes
//! where input could not be parsed, plus N0020 diagnostics. After an error inside an item it
//! skips to the next item keyword (`flow fn rail session type tariff account import`) or `@`, skipping
//! `{ … }` groups whole. A token the lexer already rejected (`TokenKind::Error`) is never
//! reported a second time.
//!
//! `///` doc comments are collected before an item, interleaved with annotations or not
//! (ADR-0015), and attached to it; anywhere else they are ignored.
//!
//! Newlines end statements (§3.2): in a block or a list of arms, a binary operator or postfix
//! (`(`, `.`, `?`) that starts a new line is not consumed when
//! [`nolos_syntax::newline_ends_statement`] says the line is complete. Inside `( )`, `[ ]`,
//! call arguments and string interpolations, newlines are insignificant.

#![deny(unsafe_code)]

mod exprs;
mod items;
mod sig;
mod stmts;
mod types;

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, Span};
use nolos_syntax::ast::{LitKind, Module, Name, ScalarLit};
use nolos_syntax::{newline_ends_statement, Kw, Token, TokenKind, P};

pub use sig::{parse_signatures, ParsedSignatures};

/// The output of [`parse`].
#[derive(Debug)]
pub struct Parsed {
    /// The module; always complete, possibly with `Error` nodes.
    pub module: Module,
    /// Syntax errors, in source order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses the tokens of `src` (the text of `file`), as produced by `nolos_lexer::lex`.
pub fn parse(file: FileId, src: &str, tokens: &[Token]) -> Parsed {
    let len = u32::try_from(src.len()).unwrap_or(u32::MAX);
    let mut parser = Parser::new(file, src, tokens, Module::new(Span::new(file, 0, len)));
    parser.module();
    Parsed {
        module: parser.m,
        diagnostics: parser.diags,
    }
}

pub(crate) struct Parser<'a> {
    file: FileId,
    src: &'a str,
    /// Tokens without doc comments; always ends with `Eof`.
    toks: Vec<Token>,
    /// For each token in `toks`, the span of the `///` lines directly before it, if any.
    docs: Vec<Option<Span>>,
    pos: usize,
    /// End of the last consumed token.
    prev_end: u32,
    pub(crate) m: Module,
    diags: Vec<Diagnostic>,
    /// The construct being parsed, for help messages (e.g. "rail declaration").
    context: &'static str,
    /// Token index of the last reported error, to avoid two diagnostics at one place.
    last_error: Option<usize>,
    /// Kind of the last consumed token, for the newline rule.
    prev_kind: TokenKind,
    /// Whether a line break can end the current expression (§3.2).
    newline_significant: bool,
}

impl<'a> Parser<'a> {
    fn new(file: FileId, src: &'a str, tokens: &[Token], m: Module) -> Self {
        let mut toks = Vec::with_capacity(tokens.len());
        let mut docs = Vec::with_capacity(tokens.len());
        let mut pending: Option<Span> = None;
        for &token in tokens {
            if token.kind == TokenKind::DocComment {
                pending = Some(match pending {
                    Some(doc) => Span::new(file, doc.start, token.span.end),
                    None => token.span,
                });
            } else {
                toks.push(token);
                docs.push(pending.take());
            }
        }
        if toks.last().map(|t| t.kind) != Some(TokenKind::Eof) {
            let end = m.span.end;
            toks.push(Token {
                kind: TokenKind::Eof,
                span: Span::new(file, end, end),
                preceded_by_newline: false,
            });
            docs.push(pending.take());
        }
        Self {
            file,
            src,
            toks,
            docs,
            pos: 0,
            prev_end: 0,
            m,
            diags: Vec::new(),
            context: "module",
            last_error: None,
            prev_kind: TokenKind::Eof,
            newline_significant: true,
        }
    }

    /// `module = { item } EOF`.
    fn module(&mut self) {
        while !self.at(TokenKind::Eof) {
            let before = self.pos;
            let item = self.item();
            self.m.items.push(item);
            if self.pos == before {
                // Nothing could be parsed here; skip one token so parsing always advances.
                self.bump();
            }
        }
    }

    // --- cursor ----------------------------------------------------------------------------

    pub(crate) fn current(&self) -> Token {
        let last = self.toks.len() - 1;
        self.toks[self.pos.min(last)]
    }

    pub(crate) fn kind(&self) -> TokenKind {
        self.current().kind
    }

    /// The kind of the token `n` positions ahead (0 is the current token).
    pub(crate) fn nth_kind(&self, n: usize) -> TokenKind {
        let last = self.toks.len() - 1;
        self.toks[(self.pos + n).min(last)].kind
    }

    /// Whether a line break before the current token ends the expression being parsed
    /// (§3.2, ADR-0011). Always false where newlines are insignificant.
    pub(crate) fn line_ends_here(&self) -> bool {
        self.newline_significant && newline_ends_statement(self.prev_kind, self.current())
    }

    /// Runs `f` with newlines significant (`true`, in blocks and arm lists) or not (`false`,
    /// inside brackets), restoring the previous setting afterwards.
    pub(crate) fn with_newlines<T>(
        &mut self,
        significant: bool,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let saved = std::mem::replace(&mut self.newline_significant, significant);
        let result = f(self);
        self.newline_significant = saved;
        result
    }

    pub(crate) fn at(&self, kind: TokenKind) -> bool {
        self.kind() == kind
    }

    pub(crate) fn at_p(&self, p: P) -> bool {
        self.at(TokenKind::Punct(p))
    }

    pub(crate) fn at_kw(&self, kw: Kw) -> bool {
        self.at(TokenKind::Keyword(kw))
    }

    /// Whether the current token is the identifier `text` (a contextual keyword such as
    /// `as` or `round`).
    pub(crate) fn at_contextual(&self, text: &str) -> bool {
        self.at(TokenKind::Ident) && self.text(self.current()) == text
    }

    /// The doc comment directly before the current token, if any.
    pub(crate) fn doc_here(&self) -> Option<Span> {
        self.docs.get(self.pos).copied().flatten()
    }

    /// Consumes the current token (never moves past `Eof`).
    pub(crate) fn bump(&mut self) -> Token {
        let token = self.current();
        if token.kind != TokenKind::Eof {
            self.pos += 1;
            self.prev_end = token.span.end;
            self.prev_kind = token.kind;
        }
        token
    }

    pub(crate) fn eat(&mut self, kind: TokenKind) -> Option<Token> {
        self.at(kind).then(|| self.bump())
    }

    pub(crate) fn eat_p(&mut self, p: P) -> Option<Token> {
        self.eat(TokenKind::Punct(p))
    }

    /// Consumes a token of `kind`, or reports "expected `what`" and returns `None`.
    pub(crate) fn expect(&mut self, kind: TokenKind, what: &str) -> Option<Token> {
        let token = self.eat(kind);
        if token.is_none() {
            self.error_expected(what);
        }
        token
    }

    pub(crate) fn expect_p(&mut self, p: P) -> Option<Token> {
        self.expect(TokenKind::Punct(p), &format!("`{p}`"))
    }

    pub(crate) fn expect_kw(&mut self, kw: Kw) -> Option<Token> {
        self.expect(TokenKind::Keyword(kw), &format!("`{kw}`"))
    }

    /// `IDENT`, as a [`Name`].
    pub(crate) fn ident(&mut self, what: &str) -> Option<Name> {
        let token = self.expect(TokenKind::Ident, what)?;
        Some(self.name(token))
    }

    /// A single-token literal of the given token kind.
    pub(crate) fn scalar(&mut self, token_kind: TokenKind, what: &str) -> Option<ScalarLit> {
        let token = self.expect(token_kind, what)?;
        Some(self.scalar_from(token))
    }

    // --- building nodes ---------------------------------------------------------------------

    pub(crate) fn text(&self, token: Token) -> &'a str {
        self.src.get(token.span.range()).unwrap_or("")
    }

    pub(crate) fn name(&mut self, token: Token) -> Name {
        let text = self.text(token);
        self.m.name(text, token.span)
    }

    pub(crate) fn scalar_from(&mut self, token: Token) -> ScalarLit {
        let kind = match token.kind {
            TokenKind::Decimal => LitKind::Decimal,
            TokenKind::Percent => LitKind::Percent,
            TokenKind::Duration => LitKind::Duration,
            TokenKind::Size => LitKind::Size,
            TokenKind::Money => LitKind::Money,
            TokenKind::Msisdn => LitKind::Msisdn,
            TokenKind::Keyword(Kw::True | Kw::False) => LitKind::Bool,
            _ => LitKind::Int,
        };
        // `true`/`false` keep their canonical spelling whatever the module's language: the
        // tree holds canonical tokens only (`01` §15, ADR-0056).
        let text = match token.kind {
            TokenKind::Keyword(kw) => self.m.symbols.intern(kw.as_str()),
            _ => self.m.symbols.intern(self.text(token)),
        };
        ScalarLit {
            kind,
            text,
            span: token.span,
        }
    }

    /// The span from byte `start` to the end of the last consumed token.
    pub(crate) fn span_from(&self, start: u32) -> Span {
        Span::new(self.file, start, self.prev_end.max(start))
    }

    /// An empty span at the current token, for nodes that consumed nothing.
    pub(crate) fn here(&self) -> Span {
        let start = self.current().span.start;
        Span::new(self.file, start, start)
    }

    // --- errors ----------------------------------------------------------------------------

    /// Reports N0020 "expected {what}, found {current token}", unless the current token is a
    /// lexer error (already reported) or an error was already reported at this token.
    pub(crate) fn error_expected(&mut self, what: &str) {
        let token = self.current();
        if token.kind == TokenKind::Error || self.last_error == Some(self.pos) {
            return;
        }
        self.last_error = Some(self.pos);
        let found = self.describe(token);
        self.diags.push(Diagnostic::error(
            codes::N0020,
            format!("expected {what}, found {found}"),
            Label::new(token.span, format!("expected {what} here")),
            format!(
                "check the syntax of this {} in docs/02-grammar.md §3",
                self.context
            ),
        ));
    }

    fn describe(&self, token: Token) -> String {
        let text = self.text(token);
        match token.kind {
            TokenKind::Ident => format!("identifier `{text}`"),
            TokenKind::Keyword(kw) => format!("keyword `{kw}`"),
            TokenKind::Punct(p) => format!("`{p}`"),
            TokenKind::Int => format!("integer `{text}`"),
            TokenKind::Decimal => format!("number `{text}`"),
            TokenKind::Percent => format!("percentage `{text}`"),
            TokenKind::Duration => format!("duration `{text}`"),
            TokenKind::Size => format!("size `{text}`"),
            TokenKind::Money => format!("money literal `{text}`"),
            TokenKind::Msisdn => format!("phone number `{text}`"),
            TokenKind::StringStart => "a string".to_owned(),
            TokenKind::StringText | TokenKind::StringEnd => "string text".to_owned(),
            TokenKind::InterpStart => "`{`".to_owned(),
            TokenKind::InterpEnd => "`}`".to_owned(),
            TokenKind::DocComment => "a doc comment".to_owned(),
            TokenKind::Eof => "end of file".to_owned(),
            TokenKind::Error => "invalid input".to_owned(),
        }
    }

    /// Whether the current token starts an item: an item keyword or `@` (§4 sync tokens).
    /// These can never appear inside a body, so they also end an unclosed block.
    pub(crate) fn at_item_start(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Punct(P::At)
                | TokenKind::Keyword(
                    Kw::Flow
                        | Kw::Fn
                        | Kw::Rail
                        | Kw::Session
                        | Kw::Type
                        | Kw::Tariff
                        | Kw::Account
                        | Kw::Import
                )
        )
    }

    /// Whether the current token starts a statement (§4 sync tokens).
    pub(crate) fn at_stmt_keyword(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Keyword(Kw::Let | Kw::Match | Kw::Defer | Kw::For | Kw::Return)
        )
    }

    /// Skips to the start of the next item (an item keyword or `@`), skipping `{ … }` groups
    /// whole so that nothing inside a body is mistaken for an item.
    pub(crate) fn recover_to_item(&mut self) {
        loop {
            match self.kind() {
                TokenKind::Eof => return,
                _ if self.at_item_start() => return,
                TokenKind::Punct(P::LBrace) => {
                    self.skip_group();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// At `{`: consumes up to and including the matching `}` (or to end of file). Returns
    /// whether the group was closed.
    pub(crate) fn skip_group(&mut self) -> bool {
        let mut depth = 0u32;
        loop {
            match self.kind() {
                TokenKind::Eof => return false,
                TokenKind::Punct(P::LBrace) => depth += 1,
                TokenKind::Punct(P::RBrace) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.bump();
                        return true;
                    }
                }
                _ => {}
            }
            self.bump();
        }
    }
}
