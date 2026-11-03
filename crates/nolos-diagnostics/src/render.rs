//! Rendering diagnostics as text with `codespan-reporting`.

use std::fmt;
use std::ops::Range;

use codespan_reporting::diagnostic as cs;
use codespan_reporting::files::{self, Files};
use codespan_reporting::term::{self, Chars, Config};
use nolos_span::{FileId, SourceFile, SourceMap};

use crate::{Diagnostic, Label, Severity};

/// Rendering failed because a span does not belong to the given [`SourceMap`].
#[derive(Debug)]
pub struct RenderError(files::Error);

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot render diagnostic: {}", self.0)
    }
}

impl std::error::Error for RenderError {}

impl Diagnostic {
    /// Renders the diagnostic as plain text in the format of `docs/09-diagnostics.md` §1.
    pub fn render(&self, sources: &SourceMap) -> Result<String, RenderError> {
        let config = Config {
            chars: Chars::ascii(),
            ..Config::default()
        };
        term::emit_into_string(&config, &SourceFiles(sources), &self.to_codespan())
            .map_err(RenderError)
    }

    fn to_codespan(&self) -> cs::Diagnostic<FileId> {
        let severity = match self.severity {
            Severity::Error => cs::Severity::Error,
            Severity::Warning => cs::Severity::Warning,
            Severity::Note => cs::Severity::Note,
        };
        let label = |style, l: &Label| {
            cs::Label::new(style, l.span.file, l.span.range()).with_message(&l.message)
        };
        let labels = std::iter::once(label(cs::LabelStyle::Primary, &self.primary))
            .chain(
                self.secondary
                    .iter()
                    .map(|l| label(cs::LabelStyle::Secondary, l)),
            )
            .collect();

        let mut notes = self.notes.clone();
        if !self.path.is_empty() {
            notes.push(format!("path: {}", self.path.join(" → ")));
        }
        notes.push(format!("help: {}", self.help));

        cs::Diagnostic::new(severity)
            .with_code(self.code)
            .with_message(&self.message)
            .with_labels(labels)
            .with_notes(notes)
    }
}

/// Adapts a [`SourceMap`] to `codespan-reporting`'s file database.
struct SourceFiles<'m>(&'m SourceMap);

impl SourceFiles<'_> {
    fn file(&self, id: FileId) -> Result<&SourceFile, files::Error> {
        self.0.get(id).ok_or(files::Error::FileMissing)
    }
}

impl<'a, 'm: 'a> Files<'a> for SourceFiles<'m> {
    type FileId = FileId;
    type Name = &'a str;
    type Source = &'a str;

    fn name(&'a self, id: FileId) -> Result<&'a str, files::Error> {
        Ok(self.file(id)?.name())
    }

    fn source(&'a self, id: FileId) -> Result<&'a str, files::Error> {
        Ok(self.file(id)?.text())
    }

    fn line_index(&'a self, id: FileId, byte_index: usize) -> Result<usize, files::Error> {
        let file = self.file(id)?;
        let too_large = || files::Error::IndexTooLarge {
            given: byte_index,
            max: file.text().len(),
        };
        let offset = u32::try_from(byte_index).map_err(|_| too_large())?;
        file.line_index(offset).ok_or_else(too_large)
    }

    fn line_range(&'a self, id: FileId, line_index: usize) -> Result<Range<usize>, files::Error> {
        let file = self.file(id)?;
        file.line_range(line_index)
            .ok_or(files::Error::LineTooLarge {
                given: line_index,
                max: file.line_count().saturating_sub(1),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Code;
    use nolos_span::Span;

    fn sample(map: &mut SourceMap) -> Diagnostic {
        let f = map
            .add("t.nolos", "let a = 5000 XAF + 10.00 USD\n")
            .unwrap();
        Diagnostic::error(
            Code::new(301),
            "currency mismatch: XAF vs USD",
            Label::new(Span::new(f, 19, 28), "this is USD"),
            "convert with `fx::quote` first",
        )
    }

    #[test]
    fn header_location_and_help() {
        let mut map = SourceMap::new();
        let out = sample(&mut map).render(&map).unwrap();
        assert!(out.starts_with("error[N0301]: currency mismatch: XAF vs USD\n"));
        assert!(out.contains("--> t.nolos:1:20"));
        assert!(out.contains("= help: convert with `fx::quote` first"));
        assert!(!out.contains("= path:"));
    }

    #[test]
    fn warnings_and_path_notes() {
        let mut map = SourceMap::new();
        let mut d = sample(&mut map)
            .with_note("first note")
            .with_path(["A", "B"]);
        d.severity = Severity::Warning;
        let out = d.render(&map).unwrap();
        assert!(out.starts_with("warning[N0301]"));
        // Notes come first, then the path, then help.
        let note = out.find("= first note").unwrap();
        let path = out.find("= path: A → B").unwrap();
        let help = out.find("= help:").unwrap();
        assert!(note < path && path < help);
    }

    #[test]
    fn span_from_another_source_map_is_an_error() {
        let mut map = SourceMap::new();
        let d = sample(&mut map);
        assert!(d.render(&SourceMap::new()).is_err());
    }
}
