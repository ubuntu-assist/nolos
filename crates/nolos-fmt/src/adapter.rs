//! The adapter formatter (`02` §7.2): the dialect is line-oriented, so each line keeps its
//! tokens and comments, and only its indentation and spacing change. A line is indented two
//! spaces per open brace, and two more inside an `op` section (its `custody`, `http`, `request`
//! … clauses); runs of spaces outside strings and comments become one; at most one blank line
//! is kept, and none right after `{` or right before `}`.

use nolos_span::SourceMap;

use crate::FormatError;

/// Formats adapter `text`. It must load with no error.
pub fn format_adapter(text: &str) -> Result<String, FormatError> {
    let mut sources = SourceMap::new();
    let file = sources
        .add("input.rail.nolos", text.to_owned())
        .map_err(|e| FormatError {
            messages: vec![e.to_string()],
        })?;
    if let Err(diags) = nolos_rails::load(file, text) {
        return Err(FormatError {
            messages: diags
                .iter()
                .map(|d| d.render(&sources).unwrap_or_else(|_| d.message.clone()))
                .collect(),
        });
    }
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut in_op = false;
    let mut blank = false;
    for raw in text.lines() {
        let line = normalize(raw.trim());
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        let (opens, closes) = braces(&line);
        let level = if line.starts_with('}') {
            depth - 1
        } else {
            depth
        };
        if level <= 0 {
            in_op = false;
        }
        if level == 1 && line.starts_with("op ") {
            in_op = true;
        }
        let extra = i32::from(in_op && level >= 1 && !line.starts_with("op "));
        let after_open = out.trim_end().ends_with('{');
        if blank && !after_open && !line.starts_with('}') {
            out.push('\n');
        }
        blank = false;
        for _ in 0..(level.max(0) + extra) {
            out.push_str("  ");
        }
        out.push_str(&line);
        out.push('\n');
        depth += opens - closes;
    }
    Ok(out)
}

/// `line` with single spaces between its tokens outside strings and comments, and one space
/// before a trailing comment.
fn normalize(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    let mut space = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if space && !out.is_empty() {
                    out.push(' ');
                }
                space = false;
                out.push('"');
                while let Some(d) = chars.next() {
                    out.push(d);
                    if d == '\\' {
                        if let Some(e) = chars.next() {
                            out.push(e);
                        }
                    } else if d == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push('/');
                out.extend(chars.by_ref());
                break;
            }
            ' ' | '\t' => space = true,
            _ => {
                if space && !out.is_empty() {
                    out.push(' ');
                }
                space = false;
                out.push(c);
            }
        }
    }
    out
}

/// The `{` and `}` of `line` outside strings and comments.
fn braces(line: &str) -> (i32, i32) {
    let (mut open, mut close) = (0, 0);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                while let Some(d) = chars.next() {
                    if d == '\\' {
                        chars.next();
                    } else if d == '"' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => break,
            '{' => open += 1,
            '}' => close += 1,
            _ => {}
        }
    }
    (open, close)
}
