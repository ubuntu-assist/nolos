//! `nolos fmt [--check] <paths>` (ADR-0054): formats `.nolos` programs and `.rail.nolos`
//! adapters, given as files or found in directories. With `--check`, lists the files that are
//! not formatted and changes nothing. A file that does not parse is reported and left alone.
//! A program is read with its package's keyword tables, and keeps its language (ADR-0056).

use std::fs;
use std::path::{Path, PathBuf};

use crate::{EXIT_ERRORS, EXIT_OK};

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)
            .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        entries.sort();
        for e in entries {
            collect(&e, out);
        }
    } else if path.extension().is_some_and(|x| x == "nolos") {
        out.push(path.to_owned());
    }
}

/// Runs `nolos fmt`.
pub fn fmt(paths: &[PathBuf], check: bool) -> u8 {
    let mut files = Vec::new();
    for p in paths {
        if !p.exists() {
            eprintln!("error: `{}` does not exist", p.display());
            return EXIT_ERRORS;
        }
        collect(p, &mut files);
    }
    let mut failed = false;
    for file in files {
        let text = match fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: cannot read `{}`: {e}", file.display());
                failed = true;
                continue;
            }
        };
        let adapter = file.to_string_lossy().ends_with(".rail.nolos");
        let keywords = match nolos_driver::package_keywords(&file) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("error: `{}` is not formatted:\n{e}", file.display());
                failed = true;
                continue;
            }
        };
        let formatted = match nolos_fmt::format_with(&text, adapter, keywords) {
            Ok(f) => f,
            Err(e) => {
                eprintln!(
                    "error: `{}` does not parse, so it is not formatted:\n{e}",
                    file.display()
                );
                failed = true;
                continue;
            }
        };
        if formatted == text {
            continue;
        }
        if check {
            println!("{}", file.display());
            failed = true;
        } else if let Err(e) = fs::write(&file, formatted) {
            eprintln!("error: cannot write `{}`: {e}", file.display());
            failed = true;
        }
    }
    if failed {
        EXIT_ERRORS
    } else {
        EXIT_OK
    }
}
