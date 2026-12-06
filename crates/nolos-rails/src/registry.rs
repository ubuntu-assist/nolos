//! The adapters a package can use (ADR-0062): the built-ins, then the package's own
//! `*.rail.nolos` files named by `nolos.toml` `[rails] adapters` (pilot precondition P1.1).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, Span};

use crate::{builtins, load, Adapter};

/// One adapter file and the rail package it makes importable.
#[derive(Clone, Debug)]
pub struct RailFile {
    /// The import path, `rails::<stem>`, e.g. `rails::gsma` or `rails::mtn_cm`.
    pub package: &'static str,
    /// The client's name: the file name without `.rail.nolos`, e.g. `gsma_mm_v1_2` or
    /// `mtn_cm`. Generated clients are `rails/<stem>.ts`.
    pub stem: String,
    /// Where the file is: `rails/<file>` for a built-in, the path as `nolos.toml` writes it for
    /// a package's own.
    pub source: String,
    /// The loaded adapter.
    pub adapter: Arc<Adapter>,
    /// Built into the compiler.
    pub builtin: bool,
}

/// The adapters one package can use: the built-ins and its own, every name unique.
#[derive(Clone, Debug, Default)]
pub struct Rails {
    files: Vec<RailFile>,
}

/// The import path of each built-in rail package, by its file (ADR-0037 decision 8).
const BUILTIN_PACKAGES: &[(&str, &str)] = &[
    ("aggregator_generic.rail.nolos", "rails::aggregator"),
    ("gsma_mm_v1_2.rail.nolos", "rails::gsma"),
    ("mojaloop_fspiop_v1_1.rail.nolos", "rails::mojaloop"),
];

impl Rails {
    /// The built-in adapters only. `Err` is a broken built-in: an internal compiler error.
    pub fn builtin() -> Result<Rails, String> {
        let mut files = Vec::new();
        for b in builtins()? {
            let package = BUILTIN_PACKAGES
                .iter()
                .find(|(file, _)| *file == b.file)
                .map(|(_, p)| *p)
                .ok_or_else(|| format!("the built-in adapter `rails/{}` has no package", b.file))?;
            files.push(RailFile {
                package,
                stem: b.stem().to_owned(),
                source: format!("rails/{}", b.file),
                adapter: Arc::clone(&b.adapter),
                builtin: true,
            });
        }
        Ok(Rails { files })
    }

    /// Every adapter file: the built-ins, then the package's own in `nolos.toml` order.
    pub fn files(&self) -> &[RailFile] {
        &self.files
    }

    /// The adapter called `name`.
    pub fn find(&self, name: &str) -> Option<&RailFile> {
        self.files.iter().find(|f| f.adapter.name == name)
    }

    /// The rail package imported as `path`, e.g. `rails::mtn_cm`.
    pub fn package(&self, path: &str) -> Option<&RailFile> {
        self.files.iter().find(|f| f.package == path)
    }

    /// Loads the package's own adapter file `source` (its path as `nolos.toml` writes it),
    /// whose text is `text`, read as `file`. `entry` is the span of its entry in `nolos.toml`.
    ///
    /// The loader's errors (N0902–N0917) have spans in the adapter file. Its import path is
    /// `rails::<stem>`: a stem another file has is N0921, and an adapter name another file
    /// declares, a built-in's included, is N0920 (ADR-0062 decisions 1 and 2).
    pub fn add(
        &mut self,
        file: FileId,
        source: &str,
        text: &str,
        entry: Span,
    ) -> Result<(), Vec<Diagnostic>> {
        let name = source.rsplit(['/', '\\']).next().unwrap_or(source);
        let Some(stem) = name.strip_suffix(".rail.nolos").filter(|s| is_ident(s)) else {
            return Err(vec![Diagnostic::error(
                codes::N0921,
                format!("`{source}` is not a usable adapter file name"),
                Label::new(entry, "this adapter file"),
                "name the file `<name>.rail.nolos`, where `<name>` is lowercase letters, digits \
                 and `_` and starts with a letter: programs import it as `rails::<name>` \
                 (ADR-0062)",
            )]);
        };
        let package = format!("rails::{stem}");
        if let Some(other) = self.package(&package) {
            return Err(vec![Diagnostic::error(
                codes::N0921,
                format!("rail package `{package}` already exists"),
                Label::new(entry, "this adapter file"),
                format!(
                    "`{}` is already imported as `{package}`; rename this file: its name \
                     without `.rail.nolos` is its import path (ADR-0062)",
                    other.source
                ),
            )]);
        }
        let adapter = load(file, text)?;
        if let Some(other) = self.find(&adapter.name) {
            let span = declaration(text, &adapter.name)
                .map_or(Span::new(file, 0, 0), |(s, e)| Span::new(file, s, e));
            let what = if other.builtin {
                "built into the compiler".to_owned()
            } else {
                format!("declared by `{}`", other.source)
            };
            return Err(vec![Diagnostic::error(
                codes::N0920,
                format!("adapter `{}` is already {what}", adapter.name),
                Label::new(span, "a second adapter with this name"),
                "give this adapter its own name, e.g. with the operator's suffix \
                 (`GsmaMM_v1_2_CM`), so a binding says which one it runs (ADR-0062)",
            )]);
        }
        self.files.push(RailFile {
            package: intern(&package),
            stem: stem.to_owned(),
            source: source.to_owned(),
            adapter: Arc::new(adapter),
            builtin: false,
        });
        Ok(())
    }
}

/// `[a-z][a-z0-9_]*`: a file stem that can be an import path segment.
fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The byte range of `name` after `adapter` in an adapter file's text.
pub fn declaration(text: &str, name: &str) -> Option<(u32, u32)> {
    let mut from = 0;
    while let Some(i) = text[from..].find("adapter") {
        let at = from + i + "adapter".len();
        let rest = &text[at..];
        let trimmed = rest.trim_start();
        let start = at + (rest.len() - trimmed.len());
        if trimmed.starts_with(name)
            && !trimmed[name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            let start = u32::try_from(start).ok()?;
            let end = start.checked_add(u32::try_from(name.len()).ok()?)?;
            return Some((start, end));
        }
        from = at;
    }
    None
}

/// `s` for the life of the process: import paths and adapter names of a package's own files,
/// which resolution names as the built-ins' `&'static str`. Each distinct text is kept once.
pub fn intern(s: &str) -> &'static str {
    static SEEN: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let mut seen = match seen.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(found) = seen.get(s) {
        return found;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    seen.insert(leaked);
    leaked
}
