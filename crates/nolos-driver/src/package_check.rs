//! Checking a whole package found on disk: what `nolos check` and the language server share
//! (ADR-0055), so the editor shows exactly the diagnostics the command prints.

use std::io;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_diagnostics::Diagnostic;
use nolos_span::{FileId, SourceMap};

use crate::{check, signature_file_error, skipped_checks, Checked, Config, Ice, PackageFiles};
use crate::{SourceModule, CONFIG_FILE};

/// The result of [`check_package`].
#[derive(Debug)]
pub struct PackageCheck {
    /// Every file read: the modules, then `nolos.toml`, then the package's own adapter files,
    /// then the signature files.
    pub sources: SourceMap,
    /// Each module, `nolos.toml`, each adapter file of its own and each signature file, by
    /// path, with its id in `sources`.
    pub files: Vec<(PathBuf, FileId)>,
    /// The checked package; `None` when `nolos.toml` is broken (N0909), which stops the check.
    pub checked: Option<Checked>,
    /// N0910 for each signature file: reported whichever files were asked for.
    pub signature_errors: Vec<Diagnostic>,
    /// The diagnostics of the modules and of `nolos.toml`, in phase order then source order.
    pub diagnostics: Vec<Diagnostic>,
    /// N0916 when errors kept the later checks from running: reported whichever files were
    /// asked for (ADR-0038).
    pub skipped: Option<Diagnostic>,
}

impl PackageCheck {
    /// The id of `path` in [`PackageCheck::sources`], if it is one of the package's files.
    pub fn file_id(&self, path: &Path) -> Option<FileId> {
        self.files
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, id)| *id)
    }

    /// The path of file `id`.
    pub fn path(&self, id: FileId) -> Option<&Path> {
        self.files
            .iter()
            .find(|(_, f)| *f == id)
            .map(|(p, _)| p.as_path())
    }

    /// Every diagnostic, in the order `nolos check` of the whole package prints them.
    pub fn all(&self) -> impl Iterator<Item = &Diagnostic> {
        self.signature_errors
            .iter()
            .chain(&self.diagnostics)
            .chain(&self.skipped)
    }
}

/// Why a package could not be checked at all.
#[derive(Debug)]
pub enum PackageError {
    /// A file could not be read.
    Read(String),
    /// The compiler itself is broken.
    Ice(Ice),
}

/// Checks `package`, reading each file with `read` (the disk for `nolos check`; the editor's
/// unsaved text, then the disk, for the language server). Files are named by their paths as
/// `package` gives them.
pub fn check_package(
    package: &PackageFiles,
    read: &dyn Fn(&Path) -> io::Result<String>,
    currencies: &CurrencyTable,
) -> Result<PackageCheck, PackageError> {
    let mut sources = SourceMap::new();
    let mut files = Vec::new();
    let mut modules = Vec::new();
    let add = |sources: &mut SourceMap, path: &Path, text: String| {
        sources
            .add(path.display().to_string(), text)
            .map_err(|e| PackageError::Read(format!("cannot read `{}`: {e}", path.display())))
    };
    let read_text = |path: &Path| {
        read(path).map_err(|e| PackageError::Read(format!("cannot read `{}`: {e}", path.display())))
    };
    for (module, file) in &package.modules {
        let id = add(&mut sources, file, read_text(file)?)?;
        files.push((file.clone(), id));
        modules.push(SourceModule {
            path: module.clone(),
            file: id,
        });
    }
    let config = match &package.config {
        Some(path) => {
            let text = read_text(path)?;
            let id = add(&mut sources, path, text.clone())?;
            files.push((path.clone(), id));
            match Config::parse(id, &text) {
                Ok(mut config) => {
                    // The package's own adapter files, relative to nolos.toml (ADR-0062).
                    let root = path.parent().unwrap_or(Path::new("."));
                    files.extend(crate::read_adapters(&mut config, root, &mut sources, read));
                    Some(config)
                }
                // N0909: the package cannot be checked meaningfully without its configuration.
                Err(d) => {
                    return Ok(PackageCheck {
                        sources,
                        files,
                        checked: None,
                        signature_errors: Vec::new(),
                        diagnostics: vec![*d],
                        skipped: None,
                    })
                }
            }
        }
        None => None,
    };
    let mut signature_errors = Vec::new();
    for path in &package.signature_files {
        let id = add(&mut sources, path, String::new())?;
        files.push((path.clone(), id));
        signature_errors.push(signature_file_error(id));
    }
    let checked =
        check(&sources, &modules, config.as_ref(), currencies).map_err(PackageError::Ice)?;
    let skipped = skipped_checks(&checked, &sources);
    let diagnostics = checked.diagnostics.clone();
    Ok(PackageCheck {
        sources,
        files,
        checked: Some(checked),
        signature_errors,
        diagnostics,
        skipped,
    })
}

/// Whether `path` names a package configuration file.
pub fn is_config(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == CONFIG_FILE)
}

/// The keyword tables of the package containing `file` (ADR-0056): its nearest `nolos.toml`'s
/// `[package] keywords`, English when there is none. `Err` is the rendered N0909 of a broken
/// `nolos.toml`, or why it cannot be read.
pub fn package_keywords(file: &Path) -> Result<nolos_syntax::Keywords, String> {
    let start = file.parent().unwrap_or(Path::new("."));
    let start = if start.as_os_str().is_empty() {
        Path::new(".")
    } else {
        start
    };
    let Some(config) = start
        .ancestors()
        .map(|d| d.join(CONFIG_FILE))
        .find(|p| p.is_file())
    else {
        return Ok(nolos_syntax::Keywords::English);
    };
    let text = std::fs::read_to_string(&config)
        .map_err(|e| format!("cannot read `{}`: {e}", config.display()))?;
    let mut sources = SourceMap::new();
    let id = sources
        .add(config.display().to_string(), text.clone())
        .map_err(|e| e.to_string())?;
    Config::parse(id, &text)
        .map(|c| c.keywords)
        .map_err(|d| d.render(&sources).unwrap_or_else(|_| d.message.clone()))
}
