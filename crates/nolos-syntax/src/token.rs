//! Tokens produced by the lexer (`docs/02-grammar.md` §2).

use std::fmt;

use nolos_span::Span;

/// A token: its kind and the source range it covers.
///
/// Tokens carry no text or value; the parser reads literals back from the source through the
/// span, so that money literals are never converted to a number here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    /// What kind of token this is.
    pub kind: TokenKind,
    /// The source range of the token.
    pub span: Span,
    /// Whether a `\n` occurs in the whitespace and comments between the previous token and
    /// this one (including inside block comments). False for the first token (ADR-0011).
    pub preceded_by_newline: bool,
}

/// Whether the line break before `next` ends the statement that `prev` belongs to
/// (`docs/02-grammar.md` §3.2). False when `next` is not preceded by a newline.
///
/// A newline does not end a statement after a binary operator, `(`, `[`, `{`, `,`, `=`, `=>`
/// or `->`, nor before `else`, `.`, `)`, `]` or `}`.
pub fn newline_ends_statement(prev: TokenKind, next: Token) -> bool {
    let continues_after = matches!(
        prev,
        TokenKind::Punct(
            P::Plus
                | P::Minus
                | P::Star
                | P::Slash
                | P::EqEq
                | P::NotEq
                | P::Lt
                | P::Gt
                | P::Le
                | P::Ge
                | P::AndAnd
                | P::OrOr
                | P::LParen
                | P::LBracket
                | P::LBrace
                | P::Comma
                | P::Eq
                | P::FatArrow
                | P::Arrow
        )
    );
    let continues_before = matches!(
        next.kind,
        TokenKind::Keyword(Kw::Else)
            | TokenKind::Punct(P::Dot | P::RParen | P::RBracket | P::RBrace)
    );
    next.preceded_by_newline && !continues_after && !continues_before
}

/// The kind of a [`Token`] (`docs/02-grammar.md` §2.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// An identifier, including contextual currency codes such as `XAF`.
    Ident,
    /// A reserved keyword.
    Keyword(Kw),
    /// `42`, `1_000`.
    Int,
    /// `12.50`.
    Decimal,
    /// `1.5%`.
    Percent,
    /// `30s`, `120ms`, `2h`.
    Duration,
    /// `182 chars`.
    Size,
    /// `5000 XAF`, `12.50 USD`.
    Money,
    /// `+237670000000`.
    Msisdn,
    /// The opening `"` of a string.
    StringStart,
    /// Literal text inside a string, escapes included.
    StringText,
    /// The `{` that opens an interpolation inside a string.
    InterpStart,
    /// The `}` that closes an interpolation inside a string.
    InterpEnd,
    /// The closing `"` of a string.
    StringEnd,
    /// An operator or punctuation mark.
    Punct(P),
    /// A `///` comment, attached to the next item.
    DocComment,
    /// End of input.
    Eof,
    /// Invalid input; the lexer has emitted a diagnostic for it.
    Error,
}

/// Defines a fieldless enum whose variants each have a fixed source spelling.
macro_rules! spelled_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $($variant:ident => $text:literal,)* }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $(
                #[doc = concat!("`", $text, "`")]
                $variant,
            )*
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The source spelling.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)*
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

spelled_enum! {
    /// A reserved, case-sensitive keyword (`docs/02-grammar.md` §2.2).
    ///
    /// Prelude names such as `Committed`, `Unknown`, `Timeout`, `Reserved` or `assert`, and the
    /// named-argument names `expires`, `every`, `until`, are identifiers, not keywords
    /// (ADR-0015).
    Kw {
        Flow => "flow",
        Rail => "rail",
        Session => "session",
        Step => "step",
        Screen => "screen",
        Let => "let",
        Type => "type",
        Fn => "fn",
        Import => "import",
        Tariff => "tariff",
        Account => "account",
        Match => "match",
        If => "if",
        Else => "else",
        Return => "return",
        For => "for",
        In => "in",
        Defer => "defer",
        Reconcile => "reconcile",
        Escalate => "escalate",
        Within => "within",
        True => "true",
        False => "false",
    }
}

impl Kw {
    /// The keyword spelled `text`, or `None` if `text` is an ordinary identifier.
    pub fn from_ident(text: &str) -> Option<Kw> {
        Kw::ALL.iter().copied().find(|kw| kw.as_str() == text)
    }
}

spelled_enum! {
    /// An operator or punctuation mark (`docs/02-grammar.md` §2.4).
    ///
    /// `<` and `>` are single tokens; the parser decides whether they are comparisons or
    /// generic brackets.
    P {
        Plus => "+",
        Minus => "-",
        Star => "*",
        Slash => "/",
        EqEq => "==",
        NotEq => "!=",
        Lt => "<",
        Gt => ">",
        Le => "<=",
        Ge => ">=",
        AndAnd => "&&",
        OrOr => "||",
        Bang => "!",
        Eq => "=",
        Arrow => "->",
        FatArrow => "=>",
        Dot => ".",
        ColonColon => "::",
        Question => "?",
        DotDot => "..",
        DotDotEq => "..=",
        LBrace => "{",
        RBrace => "}",
        LParen => "(",
        RParen => ")",
        LBracket => "[",
        RBracket => "]",
        Comma => ",",
        Colon => ":",
        Semi => ";",
        Pipe => "|",
        At => "@",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_keyword_from_the_grammar_round_trips() {
        let grammar =
            "flow rail session step screen let type fn import tariff account match if else return \
                       for in defer reconcile escalate within true false";
        let words: Vec<&str> = grammar.split_whitespace().collect();
        assert_eq!(words.len(), Kw::ALL.len());
        for word in words {
            assert_eq!(Kw::from_ident(word).map(Kw::as_str), Some(word));
        }
    }

    #[test]
    fn prelude_names_and_near_misses_are_identifiers() {
        for word in [
            "Reserved",
            "Posted",
            "Voided",
            "Expired",
            "Escalated",
            "Committed",
            "Aborted",
            "Unknown",
            "Timeout",
            "assert",
            "expires",
            "every",
            "until",
            "Flow",
            "timeout",
        ] {
            assert_eq!(Kw::from_ident(word), None, "{word}");
        }
    }

    #[test]
    fn every_punctuation_mark_from_the_grammar_is_present_once() {
        let grammar = "+ - * / == != < > <= >= && || ! = -> => . :: ? .. ..= \
                       { } ( ) [ ] < > , : ; | @";
        let expected: HashSet<&str> = grammar.split_whitespace().collect();
        let spellings: HashSet<&str> = P::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(spellings.len(), P::ALL.len(), "duplicate spelling");
        assert_eq!(spellings, expected);
    }

    #[test]
    fn display_uses_source_spelling() {
        assert_eq!(Kw::Reconcile.to_string(), "reconcile");
        assert_eq!(P::DotDotEq.to_string(), "..=");
    }
}
