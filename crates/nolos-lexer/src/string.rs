//! String literals and `{expr}` interpolation (`docs/02-grammar.md` §2.5, ADR-0014).
//!
//! `"Paid {amt} to {m.name}"` lexes as:
//!
//! ```text
//! StringStart `"`  StringText `Paid `  InterpStart `{`  Ident `amt`  InterpEnd `}`
//! StringText ` to `  InterpStart `{`  Ident `m`  Punct(Dot)  Ident `name`  InterpEnd `}`
//! StringEnd `"`
//! ```
//!
//! Interpolations contain ordinary tokens, including nested braces (`{if ok { a } else { b }}`)
//! and nested strings (`{f("x {y}")}`). `StringText` spans the raw source, escapes included;
//! the lexer only validates escapes and the parser decodes them. Strings may span lines.

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_syntax::{TokenKind, P};

use crate::{quote, Delim, Lexer, Mode};

const VALID_ESCAPES: &str =
    "valid escapes are `\\n`, `\\t`, `\\\\`, `\\\"`, `\\{`, `\\}` and `\\u{…}` with 1 to 6 hex digits";

impl Lexer<'_> {
    /// Lexes string text from the cursor up to the next `"`, `{`, invalid escape, lone `}` or
    /// end of input, emitting `StringText` for the text and the token that ends it.
    pub(crate) fn string_text(&mut self) {
        let mut start = self.pos;
        loop {
            match (self.peek(0), self.peek(1)) {
                (None, _) => return self.push_text(start),
                (Some(b'"'), _) => {
                    self.push_text(start);
                    let quote = self.pos;
                    self.pos += 1;
                    self.push(TokenKind::StringEnd, quote);
                    self.modes.pop();
                    return;
                }
                (Some(b'{'), _) => {
                    self.push_text(start);
                    let brace = self.pos;
                    self.pos += 1;
                    self.push(TokenKind::InterpStart, brace);
                    let delims = self.delims.len();
                    self.delims.push(Delim::Interp);
                    self.modes.push(Mode::Interp { depth: 0, delims });
                    return;
                }
                (Some(b'}'), _) => {
                    self.push_text(start);
                    self.lone_close_brace();
                    start = self.pos;
                }
                (Some(b'\\'), Some(b'n' | b't' | b'\\' | b'"' | b'{' | b'}')) => self.pos += 2,
                (Some(b'\\'), Some(b'u')) => {
                    let (len, problem) = self.unicode_escape();
                    if let Some(problem) = problem {
                        self.push_text(start);
                        let text = &self.src[self.pos..self.pos + len];
                        let message = format!("invalid Unicode escape {}", quote(text));
                        self.escape_error(len, message, problem);
                        start = self.pos;
                    } else {
                        self.pos += len;
                    }
                }
                (Some(b'\\'), _) => {
                    self.push_text(start);
                    let next_len = self.src[self.pos + 1..]
                        .chars()
                        .next()
                        .map_or(0, char::len_utf8);
                    let text = &self.src[self.pos..self.pos + 1 + next_len];
                    let message = format!("unknown escape sequence {}", quote(text));
                    self.escape_error(1 + next_len, message, "not a valid escape".to_owned());
                    start = self.pos;
                }
                // Text is only split at ASCII bytes, so stepping by byte keeps spans on
                // character boundaries.
                (Some(_), _) => self.pos += 1,
            }
        }
    }

    /// `{` and `}` inside an interpolation: nested braces are ordinary punctuation; the `}`
    /// that balances the interpolation's own `{` is `InterpEnd` and resumes the string.
    pub(crate) fn interp_brace(&mut self, brace: u8, start: usize) {
        let Some(Mode::Interp { depth, delims }) = self.modes.last_mut() else {
            return;
        };
        let base = *delims;
        self.pos += 1;
        match (brace, *depth) {
            (b'{', _) => {
                *depth += 1;
                self.delims.push(Delim::Brace);
                self.push(TokenKind::Punct(P::LBrace), start);
            }
            (_, 0) => {
                // Closing the interpolation also drops anything left open inside it.
                self.modes.pop();
                self.delims.truncate(base);
                self.push(TokenKind::InterpEnd, start);
            }
            (_, _) => {
                *depth -= 1;
                self.delims.pop();
                self.push(TokenKind::Punct(P::RBrace), start);
            }
        }
    }

    /// At end of input: if a string is still open, emits an empty `Error` token and N0013
    /// pointing at the outermost unclosed `"`.
    pub(crate) fn unterminated_string(&mut self) {
        let open = self.modes.iter().find_map(|mode| match mode {
            Mode::Str { open } => Some(*open),
            Mode::Interp { .. } => None,
        });
        self.modes.clear();
        let Some(open) = open else {
            return;
        };
        self.push(TokenKind::Error, self.pos);
        self.out.diagnostics.push(Diagnostic::error(
            codes::N0013,
            "unterminated string",
            Label::new(self.span(open, open + 1), "string starts here"),
            "close the string with `\"`; write `\\{` for a literal brace and `\\\"` for a quote",
        ));
    }

    /// The length of the `\u…` escape at the cursor and, if it is invalid, why.
    ///
    /// Valid: `\u{` + 1 to 6 hex digits naming a Unicode scalar value + `}`. An invalid escape
    /// extends through its closing `}`, or stops before the next `"`, `\`, `{` or line break,
    /// so that it never starts an interpolation or leaves a stray `}` behind.
    fn unicode_escape(&self) -> (usize, Option<String>) {
        let rest = &self.src[self.pos + 2..];
        if !rest.starts_with('{') {
            return (2, Some("expected `{` after `\\u`".to_owned()));
        }
        let body_len = rest[1..]
            .find(['}', '"', '\\', '{', '\n'])
            .unwrap_or(rest.len() - 1);
        let body = &rest[1..1 + body_len];
        if !rest[1 + body_len..].starts_with('}') {
            return (3 + body_len, Some("missing closing `}`".to_owned()));
        }
        let len = 4 + body_len;
        let digits_ok =
            (1..=6).contains(&body.len()) && body.bytes().all(|b| b.is_ascii_hexdigit());
        if !digits_ok {
            return (len, Some("expected 1 to 6 hex digits".to_owned()));
        }
        let value = u32::from_str_radix(body, 16).unwrap_or(u32::MAX);
        let problem = match value {
            _ if char::from_u32(value).is_some() => None,
            0xD800..=0xDFFF => Some(format!("U+{value:04X} is a surrogate, not a character")),
            _ => Some(format!(
                "U+{value:X} is beyond the largest code point, U+10FFFF"
            )),
        };
        (len, problem)
    }

    /// A `}` in string text that does not close an interpolation: an `Error` token and N0016.
    fn lone_close_brace(&mut self) {
        let start = self.pos;
        self.pos += 1;
        self.push(TokenKind::Error, start);
        self.out.diagnostics.push(Diagnostic::error(
            codes::N0016,
            "unescaped `}` in string",
            Label::new(self.span(start, self.pos), "no interpolation to close"),
            "write \\} for a literal brace",
        ));
    }

    /// An invalid escape of `len` bytes at the cursor: an `Error` token and N0015.
    fn escape_error(&mut self, len: usize, message: String, label: String) {
        let start = self.pos;
        self.pos += len;
        self.push(TokenKind::Error, start);
        self.out.diagnostics.push(Diagnostic::error(
            codes::N0015,
            message,
            Label::new(self.span(start, self.pos), label),
            VALID_ESCAPES,
        ));
    }

    /// Emits `StringText` for `start..pos` unless it is empty.
    fn push_text(&mut self, start: usize) {
        if self.pos > start {
            self.push(TokenKind::StringText, start);
        }
    }
}
