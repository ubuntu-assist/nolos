//! Hand-written lexer: source text to token stream (`docs/02-grammar.md` §2).
//!
//! The lexer never fails hard. Invalid input becomes an [`TokenKind::Error`] token plus a
//! diagnostic, and lexing continues; a run of adjacent invalid characters is reported once.
//! Whitespace and ordinary comments are skipped; `///` doc comments are kept, and each token
//! records whether a line break came before it (ADR-0011).
//!
//! Number-like literals (`INT`, `DECIMAL`, `PERCENT`, `DURATION`, `SIZE`, `MONEY`, `MSISDN`)
//! are recognised by shape only: tokens carry no value, so money is never converted to a
//! number here. Unit rules follow ADR-0013.
//!
//! Strings become `StringStart`, `StringText`, `StringEnd`, with each `{expr}` interpolation
//! lexed as ordinary tokens between `InterpStart` and `InterpEnd` (see [`string`]).

#![deny(unsafe_code)]

mod string;

use std::ops::Range;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, Span};
use nolos_syntax::{Keywords, Kw, Lang, Token, TokenKind, P};

/// The output of [`lex`].
#[derive(Debug, Default)]
pub struct Lexed {
    /// Every token in source order, always ending with [`TokenKind::Eof`].
    pub tokens: Vec<Token>,
    /// Lexical errors, in source order.
    pub diagnostics: Vec<Diagnostic>,
    /// The module's keyword language: that of its first keyword spelled differently in
    /// English and French; `None` when it has none (ADR-0056).
    pub language: Option<Lang>,
}

/// Lexes `src`, the text of `file`, recognising the currency codes in `currencies` and the
/// English keywords.
///
/// `src` must fit in `u32` byte offsets, which `SourceMap::add` guarantees.
pub fn lex(file: FileId, src: &str, currencies: &CurrencyTable) -> Lexed {
    lex_with(file, src, currencies, Keywords::English)
}

/// [`lex`] with the keyword tables of the package (`01` §15, ADR-0056). Under
/// [`Keywords::EnglishAndFrench`] a module uses one language: a keyword of the other one is
/// N0017, reported once, at the first such keyword.
pub fn lex_with(file: FileId, src: &str, currencies: &CurrencyTable, keywords: Keywords) -> Lexed {
    let mut lexer = Lexer {
        file,
        src,
        currencies,
        keywords,
        first: None,
        mixed: false,
        pos: 0,
        newline: false,
        delims: Vec::new(),
        error_start: None,
        modes: Vec::new(),
        out: Lexed::default(),
    };
    lexer.run();
    lexer.out
}

struct Lexer<'s> {
    file: FileId,
    src: &'s str,
    currencies: &'s CurrencyTable,
    keywords: Keywords,
    /// The first keyword that is spelled differently in English and French, and its language.
    first: Option<(Lang, Span)>,
    /// Whether N0017 was reported.
    mixed: bool,
    pos: usize,
    /// Whether a `\n` was skipped since the last token.
    newline: bool,
    /// Open delimiters, innermost last (ADR-0019, ADR-0020).
    delims: Vec<Delim>,
    /// Start of the current run of invalid characters, if any.
    error_start: Option<usize>,
    /// Open strings and interpolations, innermost last. Empty at the top level.
    modes: Vec<Mode>,
    out: Lexed,
}

/// An open delimiter, for the MSISDN line-start rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delim {
    /// `(` or `[`: newlines are insignificant, as in the parser.
    Bracket,
    /// `{` of a block: newlines end statements.
    Brace,
    /// An `{expr}` interpolation: the parser treats its newlines as insignificant, so it acts
    /// like `(` for this rule (ADR-0020).
    Interp,
}

/// What the lexer is inside of.
#[derive(Clone, Copy, Debug)]
enum Mode {
    /// String text; `open` is the byte offset of the opening `"`.
    Str { open: usize },
    /// An `{expr}` interpolation; `depth` counts unclosed `{` within it, and `delims` is the
    /// height of the delimiter stack below its `Delim::Interp` marker, restored at its
    /// closing `}`.
    Interp { depth: u32, delims: usize },
}

impl Lexer<'_> {
    fn run(&mut self) {
        while let Some(b) = self.peek(0) {
            if let Some(Mode::Str { .. }) = self.modes.last() {
                self.string_text();
                continue;
            }
            let start = self.pos;
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.flush_error();
                    self.newline |= b == b'\n';
                    self.pos += 1;
                }
                b'/' if self.peek(1) == Some(b'/') => {
                    self.flush_error();
                    self.line_comment(start);
                }
                b'/' if self.peek(1) == Some(b'*') => {
                    self.flush_error();
                    self.block_comment(start);
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    self.flush_error();
                    self.ident(start);
                }
                b'0'..=b'9' => {
                    self.flush_error();
                    self.number(start);
                }
                b'"' => {
                    self.flush_error();
                    self.pos += 1;
                    self.push(TokenKind::StringStart, start);
                    self.modes.push(Mode::Str { open: start });
                }
                b'{' | b'}' if matches!(self.modes.last(), Some(Mode::Interp { .. })) => {
                    self.flush_error();
                    self.interp_brace(b, start);
                }
                b'+' if self.starts_msisdn() => {
                    self.flush_error();
                    self.pos += self.msisdn_len().unwrap_or(1);
                    self.push(TokenKind::Msisdn, start);
                }
                _ => match self.punct() {
                    Some((p, len)) => {
                        self.flush_error();
                        self.pos += len;
                        self.push(TokenKind::Punct(p), start);
                        match p {
                            P::LParen | P::LBracket => self.delims.push(Delim::Bracket),
                            P::LBrace => self.delims.push(Delim::Brace),
                            P::RParen | P::RBracket | P::RBrace => {
                                self.delims.pop();
                            }
                            _ => {}
                        }
                    }
                    None => self.invalid_char(),
                },
            }
        }
        self.flush_error();
        self.unterminated_string();
        self.push(TokenKind::Eof, self.pos);
    }

    /// `//` up to the end of the line. Exactly three slashes make a doc comment, which is
    /// kept; `////` is an ordinary comment, as in Rust (ADR-0011).
    fn line_comment(&mut self, start: usize) {
        let is_doc = self.peek(2) == Some(b'/') && self.peek(3) != Some(b'/');
        self.pos = self.src[start..]
            .find('\n')
            .map_or(self.src.len(), |i| start + i);
        if is_doc {
            self.push(TokenKind::DocComment, start);
        }
    }

    /// `/* ... */`, nestable. An unterminated comment runs to the end of the file (N0014).
    fn block_comment(&mut self, start: usize) {
        let newline_before = self.newline;
        self.pos += 2;
        let mut depth = 1u32;
        while depth > 0 {
            match (self.peek(0), self.peek(1)) {
                (Some(b'/'), Some(b'*')) => {
                    depth += 1;
                    self.pos += 2;
                }
                (Some(b'*'), Some(b'/')) => {
                    depth -= 1;
                    self.pos += 2;
                }
                // Comment bytes are only compared with ASCII, so stepping by byte is safe.
                (Some(b), _) => {
                    self.newline |= b == b'\n';
                    self.pos += 1;
                }
                (None, _) => {
                    self.newline = newline_before;
                    self.push(TokenKind::Error, start);
                    let opener = self.span(start, start + 2);
                    self.out.diagnostics.push(Diagnostic::error(
                        codes::N0014,
                        "unterminated block comment",
                        Label::new(opener, "comment starts here"),
                        "close the comment with `*/`; block comments nest, so every `/*` needs its own `*/`",
                    ));
                    return;
                }
            }
        }
    }

    /// `IDENT = ( letter | "_" ) { letter | digit | "_" }`, ASCII only; keywords are
    /// identifiers whose text is reserved.
    fn ident(&mut self, start: usize) {
        while matches!(self.peek(0), Some(b) if b.is_ascii_alphanumeric() || b == b'_') {
            self.pos += 1;
        }
        let kind = match Kw::from_ident_in(&self.src[start..self.pos], self.keywords) {
            Some((kw, lang)) => {
                if let Some(lang) = lang {
                    self.language(kw, lang, start);
                }
                TokenKind::Keyword(kw)
            }
            None => TokenKind::Ident,
        };
        self.push(kind, start);
    }

    /// A number and any unit attached to it (`docs/02-grammar.md` §2.5, ADR-0013):
    ///
    /// - `INT`, `DECIMAL`: `1_000`, `12.50`. A `.` belongs to the number only when a digit
    ///   follows it, so `1..5` is a range and `1.x` is a field access.
    /// - `PERCENT`: `1%`, `1.5%`.
    /// - `DURATION`: `30s`, `120ms`, `5m`, `2h`, `1d` (integers only).
    /// - `SIZE`: `182 chars`, `182chars` (integers only).
    /// - `MONEY`: `5000 XAF`, `12.50 USD`, checked against the currency table (N0011, N0012).
    fn number(&mut self, start: usize) {
        self.digits();
        let mut fraction = None;
        if self.peek(0) == Some(b'.') && self.peek(1).is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
            let frac_start = self.pos;
            self.digits();
            fraction = Some(frac_start..self.pos);
        }
        let is_int = fraction.is_none();

        if self.peek(0) == Some(b'%') {
            self.pos += 1;
            return self.push(TokenKind::Percent, start);
        }
        let suffix = self.word_at(self.pos);
        if is_int && matches!(suffix, "ms" | "s" | "m" | "h" | "d") {
            self.pos += suffix.len();
            return self.push(TokenKind::Duration, start);
        }

        let blanks = self.blanks_at(self.pos);
        let unit_start = self.pos + blanks;
        let unit = self.word_at(unit_start);
        if is_int && unit == "chars" {
            self.pos = unit_start + unit.len();
            return self.push(TokenKind::Size, start);
        }
        if blanks > 0 && unit.len() == 3 && unit.bytes().all(|b| b.is_ascii_uppercase()) {
            self.pos = unit_start + unit.len();
            return self.money(start, fraction, unit_start..self.pos);
        }

        let kind = if is_int {
            TokenKind::Int
        } else {
            TokenKind::Decimal
        };
        self.push(kind, start);
    }

    /// Checks a money literal against the currency table: the code must be known (N0012) and
    /// the fraction must not have more digits than the currency's scale (N0011).
    fn money(&mut self, start: usize, fraction: Option<Range<usize>>, code: Range<usize>) {
        let code_text = &self.src[code.clone()];
        let code_span = self.span(code.start, code.end);
        let Some(currency) = self.currencies.lookup(code_text) else {
            self.push(TokenKind::Error, start);
            self.out.diagnostics.push(Diagnostic::error(
                codes::N0012,
                format!("unknown currency code `{code_text}`"),
                Label::new(code_span, "not an ISO 4217 currency"),
                "use a three-letter ISO 4217 code such as `XAF`, `XOF`, `NGN` or `USD`",
            ));
            return;
        };

        let fraction = fraction.unwrap_or(start..start);
        let digits = self.src[fraction.clone()]
            .bytes()
            .filter(u8::is_ascii_digit)
            .count();
        if digits > usize::from(currency.scale) {
            let decimals = match currency.scale {
                0 => "no decimal places".to_owned(),
                1 => "1 decimal place".to_owned(),
                n => format!("{n} decimal places"),
            };
            self.push(TokenKind::Error, start);
            self.out.diagnostics.push(
                Diagnostic::error(
                    codes::N0011,
                    format!(
                        "money literal has more decimals than {code_text} scale {}",
                        currency.scale
                    ),
                    Label::new(
                        self.span(fraction.start, fraction.end),
                        format!(
                            "{digits} decimal digit{}",
                            if digits == 1 { "" } else { "s" }
                        ),
                    ),
                    format!(
                        "{code_text} amounts have {decimals}; remove the extra digits \
                         (Nolos never rounds implicitly)"
                    ),
                )
                .with_secondary(Label::new(
                    code_span,
                    format!("{code_text} has scale {}", currency.scale),
                )),
            );
            return;
        }
        self.push(TokenKind::Money, start);
    }

    /// Whether the `+` at the cursor starts an MSISDN: `+` and 8 to 15 digits, where either
    /// the previous token cannot end an expression (ADR-0013), or a line break precedes the
    /// `+` and the innermost open delimiter is a block `{` or there is none (ADR-0019,
    /// ADR-0020). In the second case §3.2 has already ended the previous statement, so `+`
    /// cannot be an addition. This must treat newlines exactly as the parser does; the
    /// `newline_agreement` property test checks it.
    fn starts_msisdn(&self) -> bool {
        let in_block = matches!(self.delims.last(), None | Some(Delim::Brace));
        let new_statement = self.newline && in_block;
        (new_statement || !self.prev_ends_expression()) && self.msisdn_len().is_some()
    }

    /// Whether the previous token can end an expression: an identifier, a literal, `)`, `]`,
    /// `}` (blocks are expressions) or a postfix `?`. After such a token, `+` is addition, so `x+12345678` is not an MSISDN while
    /// `pay(+237676000000)` is (ADR-0013).
    fn prev_ends_expression(&self) -> bool {
        if self.error_start.is_some() {
            return false;
        }
        matches!(
            self.out.tokens.last().map(|t| t.kind),
            Some(
                TokenKind::Ident
                    | TokenKind::Int
                    | TokenKind::Decimal
                    | TokenKind::Percent
                    | TokenKind::Duration
                    | TokenKind::Size
                    | TokenKind::Money
                    | TokenKind::Msisdn
                    | TokenKind::StringEnd
                    | TokenKind::Keyword(Kw::True | Kw::False)
                    | TokenKind::Punct(P::RParen | P::RBracket | P::RBrace | P::Question)
            )
        )
    }

    /// The length of an MSISDN at the cursor: `+` followed by 8 to 15 digits, not followed
    /// by another word character.
    fn msisdn_len(&self) -> Option<usize> {
        let digits = self.src.as_bytes()[self.pos + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let end = self.pos + 1 + digits;
        ((8..=15).contains(&digits) && !self.is_word_byte(end)).then_some(1 + digits)
    }

    /// The word (`[A-Za-z0-9_]*`) starting at byte `at`; empty if there is none.
    fn word_at(&self, at: usize) -> &str {
        let len = self.src.as_bytes()[at.min(self.src.len())..]
            .iter()
            .take_while(|&&b| b.is_ascii_alphanumeric() || b == b'_')
            .count();
        &self.src[at..at + len]
    }

    /// The number of spaces and tabs starting at byte `at`. Line breaks never join a number
    /// to its unit (ADR-0013).
    fn blanks_at(&self, at: usize) -> usize {
        self.src.as_bytes()[at.min(self.src.len())..]
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count()
    }

    fn is_word_byte(&self, at: usize) -> bool {
        self.src
            .as_bytes()
            .get(at)
            .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_')
    }

    fn digits(&mut self) {
        while matches!(self.peek(0), Some(b) if b.is_ascii_digit() || b == b'_') {
            self.pos += 1;
        }
    }

    /// The operator or punctuation mark at the cursor and its length, longest match first:
    /// `..=` before `..` before `.`; `=>` and `==` before `=`; `->` before `-`.
    fn punct(&self) -> Option<(P, usize)> {
        Some(match (self.peek(0)?, self.peek(1)) {
            (b'.', Some(b'.')) if self.peek(2) == Some(b'=') => (P::DotDotEq, 3),
            (b'.', Some(b'.')) => (P::DotDot, 2),
            (b'.', _) => (P::Dot, 1),
            (b'=', Some(b'>')) => (P::FatArrow, 2),
            (b'=', Some(b'=')) => (P::EqEq, 2),
            (b'=', _) => (P::Eq, 1),
            (b'-', Some(b'>')) => (P::Arrow, 2),
            (b'-', _) => (P::Minus, 1),
            (b'!', Some(b'=')) => (P::NotEq, 2),
            (b'!', _) => (P::Bang, 1),
            (b'<', Some(b'=')) => (P::Le, 2),
            (b'<', _) => (P::Lt, 1),
            (b'>', Some(b'=')) => (P::Ge, 2),
            (b'>', _) => (P::Gt, 1),
            (b'&', Some(b'&')) => (P::AndAnd, 2),
            (b'|', Some(b'|')) => (P::OrOr, 2),
            (b'|', _) => (P::Pipe, 1),
            (b':', Some(b':')) => (P::ColonColon, 2),
            (b':', _) => (P::Colon, 1),
            (b'+', _) => (P::Plus, 1),
            (b'*', _) => (P::Star, 1),
            (b'/', _) => (P::Slash, 1),
            (b'?', _) => (P::Question, 1),
            (b'{', _) => (P::LBrace, 1),
            (b'}', _) => (P::RBrace, 1),
            (b'(', _) => (P::LParen, 1),
            (b')', _) => (P::RParen, 1),
            (b'[', _) => (P::LBracket, 1),
            (b']', _) => (P::RBracket, 1),
            (b',', _) => (P::Comma, 1),
            (b';', _) => (P::Semi, 1),
            (b'@', _) => (P::At, 1),
            _ => return None,
        })
    }

    /// Adds the character at the cursor to the current run of invalid characters.
    fn invalid_char(&mut self) {
        self.error_start.get_or_insert(self.pos);
        let len = self.src[self.pos..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        self.pos += len;
    }

    /// Emits the pending run of invalid characters, if any, as one Error token and one N0010.
    fn flush_error(&mut self) {
        let Some(start) = self.error_start.take() else {
            return;
        };
        let text = &self.src[start..self.pos];
        let mut chars = text.chars();
        let message = match (chars.next(), chars.next()) {
            (Some(c), None) => format!("unexpected character {} (U+{:04X})", quote(text), c as u32),
            _ => format!("unexpected characters {}", quote(text)),
        };
        let help = if text == "&" {
            "use `&&` for logical and"
        } else if text.is_ascii() {
            "remove it"
        } else {
            "remove it; outside strings and comments, Nolos source is ASCII"
        };
        self.push(TokenKind::Error, start);
        self.out.diagnostics.push(Diagnostic::error(
            codes::N0010,
            message,
            Label::new(self.span(start, self.pos), "not valid Nolos syntax"),
            help,
        ));
    }

    /// Records keyword `kw`, spelled in `lang` at `start`: the first one sets the module's
    /// language, and one in the other language is N0017 (ADR-0056).
    fn language(&mut self, kw: Kw, lang: Lang, start: usize) {
        let span = self.span(start, self.pos);
        match self.first {
            None => {
                self.first = Some((lang, span));
                self.out.language = Some(lang);
            }
            Some((first, at)) if first != lang && !self.mixed => {
                self.mixed = true;
                self.out.diagnostics.push(
                    Diagnostic::error(
                        codes::N0017,
                        format!(
                            "this module mixes {} and {} keywords",
                            first.name(),
                            lang.name()
                        ),
                        Label::new(span, format!("{} keyword", lang.name())),
                        format!(
                            "write the whole module in {}: here, `{}`",
                            first.name(),
                            kw.spelled(first)
                        ),
                    )
                    .with_secondary(Label::new(
                        at,
                        format!("the module is {} from here", first.name()),
                    )),
                );
            }
            Some(_) => {}
        }
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        let span = self.span(start, self.pos);
        let preceded_by_newline = self.newline && !self.out.tokens.is_empty();
        self.newline = false;
        self.out.tokens.push(Token {
            kind,
            span,
            preceded_by_newline,
        });
    }

    fn span(&self, start: usize, end: usize) -> Span {
        let offset = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Span::new(self.file, offset(start), offset(end))
    }

    fn peek(&self, ahead: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + ahead).copied()
    }
}

/// Quotes `text` for a message, escaping invisible characters (controls, whitespace such as a
/// pasted non-breaking space, zero-width characters and the byte-order mark). Uses backticks,
/// or single quotes when `text` itself contains a backtick.
fn quote(text: &str) -> String {
    let escaped: String = text
        .chars()
        .map(|c| {
            if c.is_control()
                || c.is_whitespace()
                || matches!(c, '\u{200B}'..='\u{200F}' | '\u{FEFF}')
            {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect();
    if escaped.contains('`') {
        format!("'{escaped}'")
    } else {
        format!("`{escaped}`")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nolos_span::SourceMap;

    fn kinds(src: &str) -> Vec<TokenKind> {
        let mut map = SourceMap::new();
        let file = map.add("t.nolos", src).unwrap();
        lex(file, src, &CurrencyTable::iso())
            .tokens
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    /// Spans are in bounds, on char boundaries, ordered and non-overlapping, and the stream
    /// ends with exactly one Eof.
    fn assert_well_formed(src: &str) {
        let mut map = SourceMap::new();
        let file = map.add("t.nolos", src).unwrap();
        let lexed = lex(file, src, &CurrencyTable::iso());
        let mut prev_end = 0;
        for token in &lexed.tokens {
            assert!(token.span.start >= prev_end, "{src:?}: {token:?}");
            assert!(src.get(token.span.range()).is_some(), "{src:?}: {token:?}");
            prev_end = token.span.end;
        }
        let eofs = lexed
            .tokens
            .iter()
            .filter(|t| t.kind == TokenKind::Eof)
            .count();
        assert_eq!(eofs, 1, "{src:?}");
        assert_eq!(lexed.tokens.last().map(|t| t.kind), Some(TokenKind::Eof));
        let errors = lexed
            .tokens
            .iter()
            .filter(|t| t.kind == TokenKind::Error)
            .count();
        assert_eq!(errors, lexed.diagnostics.len(), "{src:?}");
    }

    #[test]
    fn empty_input_is_just_eof() {
        assert_eq!(kinds(""), [TokenKind::Eof]);
        assert_eq!(kinds(" \t\r\n// c\n/* c */"), [TokenKind::Eof]);
    }

    #[test]
    fn every_prefix_of_tricky_input_is_well_formed() {
        let src =
            "/// doc\nflow f(a: Amount<XAF,0>) { 1..=2 1.5 1.x a=>b != € é_x /* /* */ */ ##& ||| +237670000000 5000.5 XAF 10 ABC 12.50\tUSD 182 chars 30ms 1.5% 5000\nXAF \"s {a {b} \"c {d}\" \\} \\q \\{ é\" } \"\\u{41} \\u{zz \\u{D800} \\u}\"";
        for (end, _) in src.char_indices().chain([(src.len(), ' ')]) {
            assert_well_formed(&src[..end]);
        }
    }

    #[test]
    fn every_ascii_byte_alone_is_well_formed() {
        for b in 0u8..=127 {
            assert_well_formed(&char::from(b).to_string());
        }
    }

    #[test]
    fn invalid_runs_produce_one_error_each() {
        let mut map = SourceMap::new();
        let src = "a €€ b # c";
        let file = map.add("t.nolos", src).unwrap();
        let lexed = lex(file, src, &CurrencyTable::iso());
        assert_eq!(lexed.diagnostics.len(), 2);
        assert_eq!(lexed.diagnostics[0].message, "unexpected characters `€€`");
        assert_eq!(
            lexed.diagnostics[1].message,
            "unexpected character `#` (U+0023)"
        );
    }

    #[test]
    fn control_characters_and_backticks_are_quoted_visibly() {
        let mut map = SourceMap::new();
        let src = "\u{7}\u{a0}x`";
        let file = map.add("t.nolos", src).unwrap();
        let messages: Vec<String> = lex(file, src, &CurrencyTable::iso())
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect();
        assert_eq!(
            messages,
            [
                "unexpected characters `\\u{7}\\u{a0}`",
                "unexpected character '`' (U+0060)"
            ]
        );
    }

    /// `(kind, preceded_by_newline)` for every token except Eof.
    fn flags(src: &str) -> Vec<(TokenKind, bool)> {
        let mut map = SourceMap::new();
        let file = map.add("t.nolos", src).unwrap();
        let mut tokens = lex(file, src, &CurrencyTable::iso()).tokens;
        tokens.pop();
        tokens
            .into_iter()
            .map(|t| (t.kind, t.preceded_by_newline))
            .collect()
    }

    #[test]
    fn newline_flag_tracks_line_breaks_in_whitespace_and_comments() {
        use TokenKind::Ident;
        assert_eq!(flags("a b"), [(Ident, false), (Ident, false)]);
        assert_eq!(flags("a\nb"), [(Ident, false), (Ident, true)]);
        assert_eq!(flags("a\r\nb"), [(Ident, false), (Ident, true)]);
        assert_eq!(flags("a // c\nb"), [(Ident, false), (Ident, true)]);
        assert_eq!(flags("a /* \n */ b"), [(Ident, false), (Ident, true)]);
        assert_eq!(flags("a /* x */ b"), [(Ident, false), (Ident, false)]);
        // A lone `\r` is not a line break.
        assert_eq!(flags("a\rb"), [(Ident, false), (Ident, false)]);
    }

    #[test]
    fn first_token_is_never_preceded_by_newline() {
        assert_eq!(
            flags("\n\n// c\nflow"),
            [(TokenKind::Keyword(Kw::Flow), false)]
        );
    }

    #[test]
    fn newline_flag_on_doc_comments_and_errors() {
        assert_eq!(
            flags("a\n/// doc\n#"),
            [
                (TokenKind::Ident, false),
                (TokenKind::DocComment, true),
                (TokenKind::Error, true),
            ]
        );
        // An unterminated block comment's Error token reports the line break before `/*`,
        // not those inside it.
        assert_eq!(
            flags("a /* \n"),
            [(TokenKind::Ident, false), (TokenKind::Error, false)]
        );
    }

    #[test]
    fn only_exactly_three_slashes_make_a_doc_comment() {
        assert_eq!(flags("/// doc"), [(TokenKind::DocComment, false)]);
        assert_eq!(flags("///"), [(TokenKind::DocComment, false)]);
        assert_eq!(flags("//// banner"), []);
        assert_eq!(flags("/////"), []);
        assert_eq!(flags("// plain"), []);
    }
}
