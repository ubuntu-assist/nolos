//! Source files, `FileId`, `Span` and the `SourceMap`.
//!
//! Every AST, HIR and IR node carries a [`Span`]: a byte range in one source file. Spans never
//! store line or column numbers; those are computed on demand by [`SourceMap::line_col`], so
//! that diagnostics are the only place where human-facing positions appear.
//!
//! See `docs/04-compiler-architecture.md` §2–§3.

#![deny(unsafe_code)]

use std::fmt;
use std::ops::Range;

/// Identifies a file registered in a [`SourceMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    /// The index of this file in its [`SourceMap`].
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A half-open byte range `start..end` in one source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    /// The file the range belongs to.
    pub file: FileId,
    /// Byte offset of the first byte.
    pub start: u32,
    /// Byte offset one past the last byte.
    pub end: u32,
}

impl Span {
    /// Creates a span. If `end < start` the bounds are swapped, so a span is always well-formed.
    pub fn new(file: FileId, start: u32, end: u32) -> Self {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        Self { file, start, end }
    }

    /// Length in bytes.
    pub fn len(self) -> u32 {
        self.end - self.start
    }

    /// Whether the span covers no bytes.
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// The byte range, for slicing source text.
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// A 1-based line and column.
///
/// Columns count Unicode scalar values, so a tab or a multi-byte character is one column
/// (`docs/02-grammar.md` §1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineCol {
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// One source file: its display name, its text and the byte offset of each line start.
#[derive(Debug)]
pub struct SourceFile {
    name: String,
    text: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    /// The display name (usually the path as given on the command line).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The full source text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Number of lines. A file always has at least one (possibly empty) line.
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// 0-based index of the line containing byte `offset`, or `None` past the end of the file.
    /// The end-of-file offset belongs to the last line.
    pub fn line_index(&self, offset: u32) -> Option<usize> {
        if offset as usize > self.text.len() {
            return None;
        }
        Some(match self.line_starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next - 1,
        })
    }

    /// Byte range of the 0-based line `line`, including its terminator (`\n` or `\r\n`).
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        let start = *self.line_starts.get(line)? as usize;
        let end = self
            .line_starts
            .get(line + 1)
            .map_or(self.text.len(), |&next| next as usize);
        Some(start..end)
    }

    /// Line and column of byte `offset`, or `None` if it is past the end of the file or not on
    /// a UTF-8 character boundary.
    pub fn line_col(&self, offset: u32) -> Option<LineCol> {
        let line = self.line_index(offset)?;
        let line_start = self.line_starts[line] as usize;
        let before = self.text.get(line_start..offset as usize)?;
        Some(LineCol {
            line: u32::try_from(line + 1).ok()?,
            col: u32::try_from(before.chars().count() + 1).ok()?,
        })
    }
}

/// Returned by [`SourceMap::add`] when a file is too large for `u32` byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTooLarge {
    /// Name of the rejected file.
    pub name: String,
    /// Its size in bytes.
    pub len: usize,
}

impl fmt::Display for FileTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "source file `{}` is {} bytes; the limit is {} bytes",
            self.name,
            self.len,
            u32::MAX
        )
    }
}

impl std::error::Error for FileTooLarge {}

/// Owns every source file in a compilation and resolves spans to lines and columns.
#[derive(Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// Creates an empty source map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a file and returns its id.
    pub fn add(
        &mut self,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<FileId, FileTooLarge> {
        let name = name.into();
        let text = text.into();
        if u32::try_from(text.len()).is_err() {
            return Err(FileTooLarge {
                name,
                len: text.len(),
            });
        }
        let id = u32::try_from(self.files.len())
            .map(FileId)
            .map_err(|_| FileTooLarge {
                name: name.clone(),
                len: text.len(),
            })?;
        // Lengths were checked above, so these offsets fit in u32.
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i as u32 + 1))
            .collect();
        self.files.push(SourceFile {
            name,
            text,
            line_starts,
        });
        Ok(id)
    }

    /// The file with the given id, or `None` if it belongs to another source map.
    pub fn get(&self, file: FileId) -> Option<&SourceFile> {
        self.files.get(file.index())
    }

    /// Line and column of byte `offset` in `file`.
    pub fn line_col(&self, file: FileId, offset: u32) -> Option<LineCol> {
        self.get(file)?.line_col(offset)
    }

    /// The source text covered by `span`.
    pub fn snippet(&self, span: Span) -> Option<&str> {
        self.get(span.file)?.text.get(span.range())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(text: &str) -> (SourceMap, FileId) {
        let mut map = SourceMap::new();
        let id = map.add("test.nolos", text).unwrap();
        (map, id)
    }

    fn lc(line: u32, col: u32) -> Option<LineCol> {
        Some(LineCol { line, col })
    }

    #[test]
    fn first_byte_is_line_1_col_1() {
        let (map, f) = source("flow p2p() {}");
        assert_eq!(map.line_col(f, 0), lc(1, 1));
        assert_eq!(map.line_col(f, 5), lc(1, 6));
    }

    #[test]
    fn newline_starts_a_new_line() {
        let (map, f) = source("let a = 1\nlet b = 2\n");
        assert_eq!(map.line_col(f, 9), lc(1, 10)); // the `\n` itself
        assert_eq!(map.line_col(f, 10), lc(2, 1));
        assert_eq!(map.line_col(f, 14), lc(2, 5));
    }

    #[test]
    fn crlf_line_endings() {
        let (map, f) = source("a\r\nb");
        assert_eq!(map.line_col(f, 1), lc(1, 2)); // the `\r`
        assert_eq!(map.line_col(f, 3), lc(2, 1));
        assert_eq!(map.get(f).unwrap().line_range(0), Some(0..3));
    }

    #[test]
    fn tab_and_multibyte_chars_count_as_one_column() {
        let (map, f) = source("\tx\n\"é\" y");
        assert_eq!(map.line_col(f, 1), lc(1, 2));
        // `"` is 1 byte, `é` is 2 bytes, `"` is 1 byte, then a space.
        assert_eq!(map.line_col(f, 3 + 5), lc(2, 5));
    }

    #[test]
    fn end_of_file_offset_is_valid() {
        let (map, f) = source("ab\n");
        assert_eq!(map.line_col(f, 3), lc(2, 1));
        let (map, f) = source("");
        assert_eq!(map.line_col(f, 0), lc(1, 1));
    }

    #[test]
    fn out_of_range_or_mid_char_offsets_are_none() {
        let (map, f) = source("é");
        assert_eq!(map.line_col(f, 1), None); // inside the 2-byte `é`
        assert_eq!(map.line_col(f, 3), None); // past the end
    }

    #[test]
    fn unknown_file_is_none() {
        let (map, _) = source("x");
        assert!(map.get(FileId(1)).is_none());
        assert_eq!(map.line_col(FileId(1), 0), None);
    }

    #[test]
    fn line_ranges_cover_the_file() {
        let (map, f) = source("ab\ncd");
        let file = map.get(f).unwrap();
        assert_eq!(file.line_count(), 2);
        assert_eq!(file.line_range(0), Some(0..3));
        assert_eq!(file.line_range(1), Some(3..5));
        assert_eq!(file.line_range(2), None);
    }

    #[test]
    fn span_normalises_and_slices() {
        let (map, f) = source("let hold = x");
        let span = Span::new(f, 8, 4);
        assert_eq!((span.start, span.end, span.len()), (4, 8, 4));
        assert_eq!(map.snippet(span), Some("hold"));
        assert!(Span::new(f, 3, 3).is_empty());
    }
}
