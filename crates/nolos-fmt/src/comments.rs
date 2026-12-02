//! Comments, recovered from the source: the lexer skips them, so they are whatever lies between
//! tokens that is not whitespace (`02` §2.1: `//` line comments, nestable `/* */` blocks).

/// A comment and where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Comment {
    /// Its byte range in the source.
    pub(crate) start: u32,
    pub(crate) end: u32,
    /// Its text, verbatim.
    pub(crate) text: String,
    /// Whether code precedes it on its line: it is printed at the end of that line.
    pub(crate) trailing: bool,
}

/// The comments in `gap`, the source between two tokens, which starts at byte `base`. `after_code`
/// says whether a token ends right where the gap starts.
pub(crate) fn in_gap(gap: &str, base: u32, after_code: bool, out: &mut Vec<Comment>) {
    let b = gap.as_bytes();
    let mut i = 0;
    let mut line_has_code = after_code;
    while i < b.len() {
        match b[i] {
            b'\n' => {
                line_has_code = false;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = gap[i..].find('\n').map_or(b.len(), |n| i + n);
                push(gap, base, i, end, line_has_code, out);
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                // Nestable (`02` §2.1).
                let (mut j, mut depth) = (i + 2, 1);
                while j < b.len() && depth > 0 {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                push(gap, base, i, j, line_has_code, out);
                line_has_code = true;
                i = j;
            }
            _ => i += 1,
        }
    }
}

fn push(gap: &str, base: u32, a: usize, b: usize, trailing: bool, out: &mut Vec<Comment>) {
    let off = |n: usize| base + u32::try_from(n).unwrap_or(u32::MAX);
    out.push(Comment {
        start: off(a),
        end: off(b),
        text: gap[a..b].trim_end().to_owned(),
        trailing,
    });
}
