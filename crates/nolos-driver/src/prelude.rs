//! The embedded prelude (ADR-0028): `prelude/prelude.sig.nolos`, the one file written in the
//! signature dialect. It is compiled in, so users cannot edit it and the binary needs no
//! install path. Anything wrong with it is an internal compiler error (`04` §7).

use std::fmt;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, SourceMap, Span};
use nolos_typeck::Signatures;

/// The prelude's file name; its extension selects the dialect.
pub const PRELUDE_FILE: &str = "prelude.sig.nolos";

/// The prelude's text, as compiled in; the language server shows it for go-to-definition on a
/// prelude name (ADR-0055).
pub const PRELUDE_TEXT: &str = include_str!("../prelude/prelude.sig.nolos");
const PRELUDE: &str = PRELUDE_TEXT;

/// An internal compiler error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ice(pub String);

impl fmt::Display for Ice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "internal compiler error: {}", self.0)
    }
}

impl std::error::Error for Ice {}

/// Parses and validates the embedded prelude.
pub fn load_prelude(currencies: &CurrencyTable) -> Result<Signatures, Ice> {
    let mut sources = SourceMap::new();
    let file = sources
        .add(PRELUDE_FILE.to_owned(), PRELUDE.to_owned())
        .map_err(|e| Ice(e.to_string()))?;
    let lexed = nolos_lexer::lex(file, PRELUDE, currencies);
    let parsed = nolos_parser::parse_signatures(file, PRELUDE, &lexed.tokens);
    if let Some(d) = lexed.diagnostics.iter().chain(&parsed.diagnostics).next() {
        let text = d.render(&sources).map_err(|e| Ice(e.to_string()))?;
        return Err(Ice(format!("the prelude does not parse:\n{text}")));
    }
    Signatures::load(&parsed.signatures).map_err(|e| Ice(format!("in the prelude: {e}")))
}

/// N0910 for `file`, a `*.sig.nolos` file in a package: the dialect is the compiler's own.
pub fn signature_file_error(file: FileId) -> Diagnostic {
    Diagnostic::error(
        codes::N0910,
        "signature files are reserved for the compiler's prelude",
        Label::new(
            Span::new(file, 0, 0),
            "this file is not part of the program",
        ),
        "write ordinary `.nolos` code, or remove this file; the `.sig.nolos` dialect is not \
         available to packages (ADR-0028)",
    )
}
