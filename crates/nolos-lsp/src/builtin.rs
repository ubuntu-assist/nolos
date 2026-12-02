//! Files compiled into `nolos` that go-to-definition can land in (ADR-0055 L3): the built-in
//! rail adapters and the prelude.
//!
//! An adapter is shown from the workspace's `rails/<file>` when a workspace folder has one, and
//! otherwise as the read-only virtual document `nolos-rail:/<file>`, whose text the client asks
//! for with the `nolos/railSource` request. The prelude is never a workspace file: it is always
//! `nolos-prelude:/prelude.sig.nolos`, served by `nolos/preludeSource`.

use std::path::{Path, PathBuf};

use lsp_types::Url;
use nolos_driver::{PRELUDE_FILE, PRELUDE_TEXT};

/// The scheme of a built-in adapter shown read-only.
pub const RAIL_SCHEME: &str = "nolos-rail";
/// The scheme of the prelude, shown read-only.
pub const PRELUDE_SCHEME: &str = "nolos-prelude";
/// The request for a `nolos-rail:` document's text: params `{ "uri": … }`, result a string.
pub const RAIL_SOURCE: &str = "nolos/railSource";
/// The request for a `nolos-prelude:` document's text: params `{ "uri": … }`, result a string.
pub const PRELUDE_SOURCE: &str = "nolos/preludeSource";

/// The text of the built-in adapter `file` (e.g. `gsma_mm_v1_2.rail.nolos`), as compiled in.
pub(crate) fn rail_text(file: &str) -> Option<&'static str> {
    nolos_rails::BUILTIN_FILES
        .iter()
        .find(|(name, _)| *name == file)
        .map(|(_, text)| *text)
}

/// The text of a virtual document, if `uri` is one, for `method`.
pub(crate) fn virtual_text(method: &str, uri: &Url) -> Option<&'static str> {
    let file = uri.path().trim_start_matches('/');
    match (method, uri.scheme()) {
        (RAIL_SOURCE, RAIL_SCHEME) => rail_text(file),
        (PRELUDE_SOURCE, PRELUDE_SCHEME) if file == PRELUDE_FILE => Some(PRELUDE_TEXT),
        _ => None,
    }
}

/// Where the built-in adapter `file` is shown, and the text positions are computed in: the
/// first workspace folder's `rails/<file>` (its unsaved text if it is open), else the virtual
/// document.
pub(crate) fn rail_document(
    roots: &[PathBuf],
    file: &str,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<(Url, String)> {
    for root in roots {
        let path = root.join("rails").join(file);
        if let Some(text) = read(&path) {
            if let Ok(uri) = Url::from_file_path(&path) {
                return Some((uri, text));
            }
        }
    }
    let text = rail_text(file)?;
    let uri = Url::parse(&format!("{RAIL_SCHEME}:/{file}")).ok()?;
    Some((uri, text.to_owned()))
}

/// The prelude's virtual document.
pub(crate) fn prelude_document() -> Option<(Url, String)> {
    let uri = Url::parse(&format!("{PRELUDE_SCHEME}:/{PRELUDE_FILE}")).ok()?;
    Some((uri, PRELUDE_TEXT.to_owned()))
}

/// The byte range of `name` where a line declares it as `keyword name` (`adapter Name`,
/// `op name(`, `sig Name<`), after any indentation; the first such line.
pub(crate) fn declaration(text: &str, keyword: &str, name: &str) -> Option<(u32, u32)> {
    let mut start = 0usize;
    for line in text.split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        let rest = &line[indent..];
        if let Some(after) = rest
            .strip_prefix(keyword)
            .filter(|r| r.starts_with([' ', '\t']))
        {
            let gap = after.len() - after.trim_start().len();
            let word = &after[gap..];
            let ends = word[name.len().min(word.len())..]
                .chars()
                .next()
                .map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
            if word.starts_with(name) && ends {
                let at = start + indent + keyword.len() + gap;
                return Some((to_u32(at), to_u32(at + name.len())));
            }
        }
        start += line.len();
    }
    None
}

/// The declaration line of `op name` in an adapter's text, trimmed: its signature.
pub(crate) fn op_signature(text: &str, name: &str) -> Option<String> {
    let (at, _) = declaration(text, "op", name)?;
    let at = usize::try_from(at).ok()?;
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[line_start..].lines().next()?;
    Some(line.trim().to_owned())
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_found_by_keyword_and_whole_name() {
        let text = "adapter A {\n  op credit_all(x: IdemKey)\n  op credit(x: IdemKey)\n}\n";
        let (s, e) = declaration(text, "op", "credit").unwrap_or((0, 0));
        assert_eq!(&text[s as usize..e as usize], "credit");
        assert!(text[..s as usize].contains("credit_all"));
        assert_eq!(declaration(text, "adapter", "A"), Some((8, 9)));
        assert_eq!(declaration(text, "op", "debit"), None);
        assert_eq!(
            op_signature(text, "credit").as_deref(),
            Some("op credit(x: IdemKey)")
        );
    }

    #[test]
    fn every_builtin_has_a_virtual_document() {
        for (file, text) in nolos_rails::BUILTIN_FILES {
            let uri =
                Url::parse(&format!("{RAIL_SCHEME}:/{file}")).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(virtual_text(RAIL_SOURCE, &uri), Some(*text));
            assert_eq!(virtual_text(PRELUDE_SOURCE, &uri), None);
        }
        let (uri, text) = prelude_document().unwrap_or_else(|| panic!("no prelude"));
        assert_eq!(virtual_text(PRELUDE_SOURCE, &uri), Some(text.as_str()));
    }
}
