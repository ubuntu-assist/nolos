//! Finding a package on disk (ADR-0026 decision 6): its root, `nolos.toml` and modules.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The package configuration file.
pub const CONFIG_FILE: &str = "nolos.toml";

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
}

/// The package containing `path` (a `.nolos` file or a directory): the nearest ancestor with a
/// `nolos.toml`, else the directory itself. Every `.nolos` file below the root is a module,
/// except rail adapters (`*.rail.nolos`) and hidden or `target` directories.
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
    let modules = files
        .into_iter()
        .map(|f| (module_path(&root, &f), f))
        .collect();
    Ok(PackageFiles {
        root,
        config,
        modules,
    })
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if child.is_dir() {
            if !name.starts_with('.') && name != "target" {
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
}
