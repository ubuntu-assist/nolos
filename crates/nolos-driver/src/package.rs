//! Finding a package on disk (ADR-0026 decision 6): its root, `nolos.toml` and modules.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The package configuration file.
pub const CONFIG_FILE: &str = "nolos.toml";

/// The extension that selects the signature dialect (ADR-0028).
pub const SIGNATURE_EXTENSION: &str = ".sig.nolos";

/// A package found by [`discover`].
#[derive(Clone, Debug)]
pub struct PackageFiles {
    /// The package root: the directory of `nolos.toml`, or the starting directory if there is
    /// none.
    pub root: PathBuf,
    /// `nolos.toml`, if the package has one.
    pub config: Option<PathBuf>,
    /// Every module, as `(module path, file)`, sorted by file.
    pub modules: Vec<(String, PathBuf)>,
    /// `*.sig.nolos` files found below the root. They are never modules: the signature
    /// dialect is the compiler's own, so each one is reported (N0910, ADR-0028).
    pub signature_files: Vec<PathBuf>,
}

/// The package containing `path` (a `.nolos` file or a directory): the nearest ancestor with a
/// `nolos.toml`, else the directory itself. Every `.nolos` file below the root is a module,
/// except rail adapters (`*.rail.nolos`), signature files (`*.sig.nolos`), hidden or `target`
/// directories, and nested packages: a directory below the root with its own `nolos.toml`
/// (ADR-0067).
pub fn discover(path: &Path) -> io::Result<PackageFiles> {
    let start = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    let found = start
        .ancestors()
        .find(|dir| dir.join(CONFIG_FILE).is_file())
        .map(Path::to_path_buf);
    let (root, config) = match found {
        Some(root) => {
            let config = root.join(CONFIG_FILE);
            (root, Some(config))
        }
        None => (start, None),
    };
    let mut files = Vec::new();
    walk(&root, &mut files)?;
    let (signature_files, files): (Vec<PathBuf>, Vec<PathBuf>) = files
        .into_iter()
        .partition(|f| f.to_string_lossy().ends_with(SIGNATURE_EXTENSION));
    let modules = files
        .into_iter()
        .map(|f| (module_path(&root, &f), f))
        .collect();
    Ok(PackageFiles {
        root,
        config,
        modules,
        signature_files,
    })
}

/// The package the editor checks `file` in (ADR-0063): [`discover`]'s when a `nolos.toml` is
/// above it, else `file` alone. A folder with no `nolos.toml` is usually a set of independent
/// programs (tests, fixtures), which checked together would clash.
pub fn discover_file(file: &Path) -> io::Result<PackageFiles> {
    let start = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if file.is_dir() || start.ancestors().any(|dir| dir.join(CONFIG_FILE).is_file()) {
        return discover(file);
    }
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let (modules, signature_files) = if name.ends_with(SIGNATURE_EXTENSION) {
        (Vec::new(), vec![file.to_path_buf()])
    } else if name.ends_with(".nolos") && !name.ends_with(".rail.nolos") {
        (
            vec![(module_path(start, file), file.to_path_buf())],
            Vec::new(),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(PackageFiles {
        root: start.to_path_buf(),
        config: None,
        modules,
        signature_files,
    })
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if child.is_dir() {
            let nested = child.join(CONFIG_FILE).is_file();
            if !name.starts_with('.') && name != "target" && !nested {
                walk(&child, out)?;
            }
        } else if name.ends_with(".nolos") && !name.ends_with(".rail.nolos") {
            out.push(child);
        }
    }
    Ok(())
}

/// The module path of `file` in the package at `root`: its relative path without the
/// extension, with `::` between directories (`payments/p2p.nolos` is `payments::p2p`).
pub fn module_path(root: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(root).unwrap_or(file).with_extension("");
    relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("::")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_paths_use_double_colons() {
        let root = Path::new("/pkg");
        assert_eq!(module_path(root, Path::new("/pkg/p2p.nolos")), "p2p");
        assert_eq!(
            module_path(root, Path::new("/pkg/payments/p2p.nolos")),
            "payments::p2p"
        );
    }

    /// `examples/pilot` has its own `nolos.toml`: it is its own package, not modules of
    /// `examples` (ADR-0067).
    #[test]
    fn a_nested_package_is_not_part_of_its_parent() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let outer = discover(&examples).unwrap();
        assert!(outer.modules.iter().any(|(m, _)| m == "p2p"));
        assert!(!outer.modules.iter().any(|(m, _)| m.starts_with("pilot")));
        let pilot = discover(&examples.join("pilot/p2p.nolos")).unwrap();
        let mut names: Vec<_> = pilot.modules.iter().map(|(m, _)| m.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["merchant_pay", "p2p"]);
        assert!(pilot.root.ends_with("pilot"));
    }
}
