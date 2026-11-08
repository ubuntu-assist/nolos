//! The adapter dialect's lexer (`02` §7.2, ADR-0037 decision 3).
//!
//! It is separate from the program lexer: strings have `{name}` placeholders instead of
//! interpolation, `$…` is a response path, and `//` (including `///`) starts a comment.

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, Span};

/// One token of an adapter file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    /// A name or keyword: `adapter`, `op`, `debit`, `_`, `true`, …
    Ident(String),
    /// A string literal, escapes resolved.
    Str(String),
    /// An integer literal, `_` separators removed.
    Int(u64),
    /// A duration literal, in milliseconds.
    Duration(u64),
    /// A response path as written, from `$` to the next delimiter; the parser checks it.
    Path(String),
    /// One of `{ } ( ) [ ] < > , : = | .`.
    Punct(char),
    /// `->`.
    Arrow,
    /// `=>`.
    FatArrow,
    /// The end of the file.
    Eof,
}

impl Tok {
    /// How the token is named in an error message.
    pub(crate) fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("`{s}`"),
            Tok::Str(_) => "a string".to_owned(),
            Tok::Int(_) => "an integer".to_owned(),
            Tok::Duration(_) => "a duration".to_owned(),
            Tok::Path(p) => format!("the path `{p}`"),
            Tok::Punct(c) => format!("`{c}`"),
            Tok::Arrow => "`->`".to_owned(),
            Tok::FatArrow => "`=>`".to_owned(),
            Tok::Eof => "the end of the file".to_owned(),
        }
    }
}

/// A token and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) tok: Tok,
    pub(crate) span: Span,
}

/// N0913 for a malformed adapter file.
pub(crate) fn malformed(span: Span, message: impl Into<String>, label: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        codes::N0913,
        message,
        Label::new(span, label),
        "see the adapter grammar in `docs/02-grammar.md` §7.2 (ADR-0037)",
    ))
}

/// Lexes `text`, stopping at the first error.
pub(crate) fn lex(file: FileId, text: &str) -> Result<Vec<Token>, Box<Diagnostic>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let span = |a: usize, b: usize| Span::new(file, a as u32, b as u32);
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        match c {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'"' => {
                let (s, end) = string(bytes, i, file)?;
                i = end;
                out.push(Token {
                    tok: Tok::Str(s),
                    span: span(start, i),
                });
                continue;
            }
            b'$' => {
                i += 1;
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}')
                {
                    i += 1;
                }
                let raw = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                out.push(Token {
                    tok: Tok::Path(raw),
                    span: span(start, i),
                });
                continue;
            }
            b'-' if bytes.get(i + 1) == Some(&b'>') => {
                i += 2;
                out.push(Token {
                    tok: Tok::Arrow,
                    span: span(start, i),
                });
                continue;
            }
            b'=' if bytes.get(i + 1) == Some(&b'>') => {
                i += 2;
                out.push(Token {
                    tok: Tok::FatArrow,
                    span: span(start, i),
                });
                continue;
            }
            b'{' | b'}' | b'(' | b')' | b'[' | b']' | b'<' | b'>' | b',' | b':' | b'=' | b'|'
            | b'.' => {
                i += 1;
                out.push(Token {
                    tok: Tok::Punct(c as char),
                    span: span(start, i),
                });
                continue;
            }
            b'0'..=b'9' => {
                let (tok, end) = number(bytes, i, file)?;
                i = end;
                out.push(Token {
                    tok,
                    span: span(start, i),
                });
                continue;
            }
            c if c == b'_' || c.is_ascii_alphabetic() => {
                while i < bytes.len() && (bytes[i] == b'_' || bytes[i].is_ascii_alphanumeric()) {
                    i += 1;
                }
                let s = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                out.push(Token {
                    tok: Tok::Ident(s),
                    span: span(start, i),
                });
                continue;
            }
            _ => {
                let len = text[i..].chars().next().map_or(1, char::len_utf8);
                return Err(malformed(
                    span(i, i + len),
                    "unexpected character in an adapter file",
                    "not part of the adapter dialect",
                ));
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        span: span(bytes.len(), bytes.len()),
    });
    Ok(out)
}

/// A string from the `"` at `i`; returns its value and the index after the closing quote.
fn string(bytes: &[u8], i: usize, file: FileId) -> Result<(String, usize), Box<Diagnostic>> {
    let mut out = Vec::new();
    let mut j = i + 1;
    loop {
        match bytes.get(j) {
            None | Some(b'\n') => {
                return Err(malformed(
                    Span::new(file, i as u32, j as u32),
                    "unterminated string",
                    "this string has no closing `\"`",
                ))
            }
            Some(b'"') => break,
            Some(b'\\') => {
                let e = match bytes.get(j + 1) {
                    Some(b'"') => b'"',
                    Some(b'\\') => b'\\',
                    Some(b'n') => b'\n',
                    Some(b't') => b'\t',
                    _ => {
                        return Err(malformed(
                            Span::new(file, j as u32, (j + 2).min(bytes.len()) as u32),
                            "unknown escape in a string",
                            "only `\\\"`, `\\\\`, `\\n` and `\\t` are escapes",
                        ))
                    }
                };
                out.push(e);
                j += 2;
            }
            Some(&b) => {
                out.push(b);
                j += 1;
            }
        }
    }
    // The input is a `&str` and escapes are ASCII, so the bytes stay UTF-8.
    let s = String::from_utf8(out).map_err(|_| {
        malformed(
            Span::new(file, i as u32, j as u32),
            "a string is not UTF-8",
            "here",
        )
    })?;
    Ok((s, j + 1))
}

/// An integer or a duration from the digit at `i`.
fn number(bytes: &[u8], i: usize, file: FileId) -> Result<(Tok, usize), Box<Diagnostic>> {
    let mut j = i;
    let mut value: u64 = 0;
    let too_big = |j: usize| {
        malformed(
            Span::new(file, i as u32, j as u32),
            "number too large",
            "does not fit in 64 bits",
        )
    };
    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'_') {
        if bytes[j] != b'_' {
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(u64::from(bytes[j] - b'0')))
                .ok_or_else(|| too_big(j + 1))?;
        }
        j += 1;
    }
    let unit_start = j;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
        j += 1;
    }
    let factor: u64 = match &bytes[unit_start..j] {
        b"" => return Ok((Tok::Int(value), j)),
        b"ms" => 1,
        b"s" => 1_000,
        b"m" => 60_000,
        b"h" => 3_600_000,
        b"d" => 86_400_000,
        _ => {
            return Err(malformed(
                Span::new(file, unit_start as u32, j as u32),
                "unknown duration unit",
                "expected `ms`, `s`, `m`, `h` or `d`",
            ))
        }
    };
    let ms = value.checked_mul(factor).ok_or_else(|| too_big(j))?;
    Ok((Tok::Duration(ms), j))
}
