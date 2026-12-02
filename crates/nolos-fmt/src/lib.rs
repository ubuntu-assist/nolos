//! Source formatter for `.nolos` programs and `.rail.nolos` adapters (ADR-0054).
//!
//! A program is printed from its syntax tree: two-space indentation, one statement, match arm,
//! step or tariff row per line, single spaces around operators and after commas, the
//! parentheses precedence needs and no others. Literals keep their source text, and string text
//! its escapes. Comments are not in the tree: they are taken from the source between tokens and
//! put back, own-line ones before the construct that follows them and trailing ones at the end
//! of the line they ended; none is ever dropped. One blank line is kept where the source had at
//! least one between two items, statements, arms or steps.
//!
//! An adapter is reformatted line by line: indentation from its braces and `op` sections, single
//! spaces outside strings, at most one blank line. Its tokens never change.
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

mod adapter;
mod comments;
mod program;

pub use adapter::format_adapter;
pub use program::{format_program, format_program_with};

/// Why a file cannot be formatted: it does not lex or parse. The formatter never guesses at the
/// layout of broken code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatError {
    /// What is wrong, as `nolos check` would say it.
    pub messages: Vec<String>,
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.messages.join("\n"))
    }
}

/// Formats `text`, a program or, when `adapter` is true, an adapter file.
pub fn format(text: &str, adapter: bool) -> Result<String, FormatError> {
    format_with(text, adapter, nolos_syntax::Keywords::English)
}

/// [`format`] for a program of a package whose `nolos.toml` allows `keywords` (ADR-0056). A
/// module keeps its keyword language; adapters have only English keywords.
pub fn format_with(
    text: &str,
    adapter: bool,
    keywords: nolos_syntax::Keywords,
) -> Result<String, FormatError> {
    if adapter {
        format_adapter(text)
    } else {
        format_program_with(text, keywords)
    }
}
