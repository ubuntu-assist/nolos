//! Byte offsets ↔ LSP positions. Spans are byte ranges (`04` §3); a position's character is
//! counted in the encoding agreed at `initialize`: UTF-8 bytes when the client offers it, UTF-16
//! code units otherwise (the protocol's default).

use lsp_types::{Position, Range};

/// How a position counts characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    /// Bytes.
    Utf8,
    /// UTF-16 code units.
    Utf16,
}

/// The position of byte `offset` of `text`; an offset past the end, or inside a character, is
/// moved back to a character boundary.
pub(crate) fn position(text: &str, offset: u32, enc: Encoding) -> Position {
    let mut offset = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.bytes().filter(|b| *b == b'\n').count();
    let col = match enc {
        Encoding::Utf8 => offset - line_start,
        Encoding::Utf16 => before[line_start..].encode_utf16().count(),
    };
    Position::new(to_u32(line), to_u32(col))
}

/// The range of bytes `start..end` of `text`.
pub(crate) fn range(text: &str, start: u32, end: u32, enc: Encoding) -> Range {
    Range::new(position(text, start, enc), position(text, end, enc))
}

/// The byte offset of `pos` in `text`; a position past the end of its line is the line's end,
/// and one past the last line is the end of the text.
pub(crate) fn offset(text: &str, pos: Position, enc: Encoding) -> u32 {
    let mut start = 0usize;
    for _ in 0..pos.line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return to_u32(text.len()),
        }
    }
    let line = text[start..].split('\n').next().unwrap_or("");
    let want = usize::try_from(pos.character).unwrap_or(usize::MAX);
    let mut units = 0usize;
    for (i, c) in line.char_indices() {
        if units >= want {
            return to_u32(start + i);
        }
        units += match enc {
            Encoding::Utf8 => c.len_utf8(),
            Encoding::Utf16 => c.len_utf16(),
        };
    }
    to_u32(start + line.len())
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_counts_code_units_and_utf8_bytes() {
        let text = "a\n€x😀y\n";
        // `y` is byte 2 + 3 + 1 + 4 = 10; UTF-16 column 1 + 1 + 2 = 4, UTF-8 column 8.
        assert_eq!(position(text, 10, Encoding::Utf16), Position::new(1, 4));
        assert_eq!(position(text, 10, Encoding::Utf8), Position::new(1, 8));
        assert_eq!(offset(text, Position::new(1, 4), Encoding::Utf16), 10);
        assert_eq!(offset(text, Position::new(1, 8), Encoding::Utf8), 10);
        // Past the end of a line, and past the last line.
        assert_eq!(offset(text, Position::new(0, 9), Encoding::Utf16), 1);
        assert_eq!(offset(text, Position::new(7, 0), Encoding::Utf16), 12);
        // Inside a character: moved back.
        assert_eq!(position(text, 4, Encoding::Utf8), Position::new(1, 0));
    }
}
