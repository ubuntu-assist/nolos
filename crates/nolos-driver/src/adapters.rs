//! The package's own adapter files (ADR-0062, pilot precondition P1.1): read into the package's
//! sources before the check, then loaded beside the built-ins.

use std::io;
use std::path::{Path, PathBuf};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_rails::Rails;
use nolos_span::SourceMap;

use crate::{Config, Ice};

/// Reads each `[rails] adapters` file of `config`, relative to `root` (the directory of
/// `nolos.toml`), with `read`, into `sources`. Returns each file read and its id; a file that
/// cannot be read is kept in `config` for the check to report (N0922).
pub fn read_adapters(
    config: &mut Config,
    root: &Path,
    sources: &mut SourceMap,
    read: &dyn Fn(&Path) -> io::Result<String>,
) -> Vec<(PathBuf, nolos_span::FileId)> {
    let mut files = Vec::new();
    for entry in &mut config.adapters {
        let path = root.join(&entry.path);
        // The kind of failure only, so the message is the same on every platform.
        let added = read(&path)
            .map_err(|e| e.kind().to_string())
            .and_then(|text| {
                sources
                    .add(path.display().to_string(), text)
                    .map_err(|e| e.to_string())
            });
        if let Ok(id) = &added {
            files.push((path, *id));
        }
        entry.file = Some(added);
    }
    files
}

/// The adapters the package can use: the built-ins, then each of `config`'s own files, with
/// the diagnostics of those that did not load. A broken built-in is an internal error.
pub(crate) fn load(
    config: Option<&Config>,
    sources: &SourceMap,
) -> Result<(Rails, Vec<Diagnostic>), Ice> {
    let mut rails = Rails::builtin().map_err(Ice)?;
    let mut diagnostics = Vec::new();
    for entry in config.map_or(&[][..], |c| c.adapters.as_slice()) {
        let text = match &entry.file {
            Some(Ok(id)) => sources.get(*id).map(|f| (*id, f.text())),
            Some(Err(why)) => {
                diagnostics.push(unreadable(entry, why));
                continue;
            }
            None => None,
        };
        let Some((id, text)) = text else {
            diagnostics.push(unreadable(entry, "it was not read"));
            continue;
        };
        if let Err(errors) = rails.add(id, &entry.path, text, entry.span) {
            diagnostics.extend(errors);
        }
    }
    Ok((rails, diagnostics))
}

/// N0922: an adapter file named in `nolos.toml` that cannot be read.
fn unreadable(entry: &crate::config::AdapterEntry, why: &str) -> Diagnostic {
    Diagnostic::error(
        codes::N0922,
        format!("cannot read adapter file `{}`: {why}", entry.path),
        Label::new(entry.span, "named here"),
        "the path is relative to nolos.toml; fix it, or remove the entry from `[rails] \
         adapters` (ADR-0062)",
    )
}
