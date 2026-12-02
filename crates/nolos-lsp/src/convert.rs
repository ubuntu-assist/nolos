//! Compiler diagnostics as LSP diagnostics: the same code, severity, primary span and text that
//! `nolos check` renders (`09` §1), so the editor and the command never disagree.

use lsp_types::{DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Url};
use nolos_diagnostics::{Diagnostic, Severity};
use nolos_span::{FileId, SourceMap, Span};

use crate::lines::{self, Encoding};

/// `d` for the editor. Its message is the rendered one without the source excerpt: the message,
/// the primary label, then the notes, the witness path and the help as `nolos check` prints
/// them. Secondary labels become related information, located with `uri_of`.
pub(crate) fn diagnostic(
    d: &Diagnostic,
    sources: &SourceMap,
    enc: Encoding,
    uri_of: &dyn Fn(FileId) -> Option<Url>,
) -> lsp_types::Diagnostic {
    let mut message = d.message.clone();
    if !d.primary.message.is_empty() {
        message.push_str(&format!("\n{}", d.primary.message));
    }
    for note in &d.notes {
        message.push_str(&format!("\nnote: {note}"));
    }
    if !d.path.is_empty() {
        message.push_str(&format!("\npath: {}", d.path.join(" → ")));
    }
    message.push_str(&format!("\nhelp: {}", d.help));
    let related: Vec<DiagnosticRelatedInformation> = d
        .secondary
        .iter()
        .filter_map(|l| {
            Some(DiagnosticRelatedInformation {
                location: Location::new(uri_of(l.span.file)?, range(sources, l.span, enc)),
                message: l.message.clone(),
            })
        })
        .collect();
    lsp_types::Diagnostic {
        range: range(sources, d.primary.span, enc),
        severity: Some(match d.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
            Severity::Note => DiagnosticSeverity::INFORMATION,
        }),
        code: Some(NumberOrString::String(d.code.to_string())),
        source: Some("nolos".to_owned()),
        message,
        related_information: (!related.is_empty()).then_some(related),
        ..lsp_types::Diagnostic::default()
    }
}

/// The range of `span` in its file.
pub(crate) fn range(sources: &SourceMap, span: Span, enc: Encoding) -> lsp_types::Range {
    let text = sources.get(span.file).map_or("", |f| f.text());
    lines::range(text, span.start, span.end, enc)
}
