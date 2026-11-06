//! The `nolos` command-line compiler.
//!
//! See `docs/04-compiler-architecture.md` §5. Exit codes: 0 ok, 1 diagnostics with errors
//! (or a usage error), 2 internal compiler error. Commands that are not implemented yet also
//! exit with 2, as required by milestone M0. `check` runs lexing, parsing and name resolution
//! (M3).

#![deny(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use nolos_currency::CurrencyTable;
use nolos_driver::{discover, signature_file_error, Config, Ice, PackageFiles, SourceModule};
use nolos_span::SourceMap;

mod explanations {
    include!(concat!(env!("OUT_DIR"), "/explanations.rs"));
}

const EXIT_OK: u8 = 0;
const EXIT_ERRORS: u8 = 1;
const EXIT_ICE: u8 = 2;

/// Nolos — the programming language where a lost transaction won't compile.
#[derive(Parser)]
#[command(name = "nolos", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check programs and report diagnostics.
    Check {
        /// `.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Compile programs to host-language source.
    Build {
        /// `.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Host language to generate.
        #[arg(long, value_enum)]
        target: Target,
        /// Output directory.
        #[arg(long)]
        out: PathBuf,
    },
    /// Run `@test` functions on the rail simulator.
    Test {
        /// `.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Comma-separated faults to inject, e.g. `timeout,late_success`.
        #[arg(long)]
        simulate: Option<String>,
    },
    /// Format source files.
    Fmt {
        /// `.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Report unformatted files instead of rewriting them.
        #[arg(long)]
        check: bool,
    },
    /// Print the long-form explanation of a diagnostic code.
    Explain {
        /// A diagnostic code, e.g. `N0102`.
        code: String,
    },
    /// Dump the Nolos IR of a file (debugging).
    Ir {
        /// A `.nolos` file.
        file: PathBuf,
    },
    /// Start the language server on stdio.
    Lsp,
}

#[derive(Clone, Copy, ValueEnum)]
enum Target {
    Ts,
    Kotlin,
    Go,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // clap exits with 2 on usage errors, which would read as an ICE; use 1 instead.
            let _ = err.print();
            return ExitCode::from(if err.use_stderr() {
                EXIT_ERRORS
            } else {
                EXIT_OK
            });
        }
    };

    let code = match cli.command {
        Command::Check { paths } => check(&paths),
        Command::Build { .. } => not_implemented("build"),
        Command::Test { .. } => not_implemented("test"),
        Command::Fmt { .. } => not_implemented("fmt"),
        Command::Explain { code } => explain(&code),
        Command::Ir { .. } => not_implemented("ir"),
        Command::Lsp => not_implemented("lsp"),
    };
    ExitCode::from(code)
}

fn not_implemented(command: &str) -> u8 {
    eprintln!("error: `nolos {command}` is not implemented");
    EXIT_ICE
}

/// Checks the packages containing `paths` and reports the diagnostics of the requested files
/// (plus those of `nolos.toml`). Other modules of a package are loaded for its imports only.
fn check(paths: &[PathBuf]) -> u8 {
    let currencies = CurrencyTable::iso();
    let mut packages: Vec<PackageFiles> = Vec::new();
    let mut requested: Vec<PathBuf> = Vec::new();
    let mut failed = false;
    for file in collect_sources(paths) {
        let Ok(canonical) = file.canonicalize() else {
            eprintln!("error: cannot read `{}`: no such file", file.display());
            failed = true;
            continue;
        };
        requested.push(canonical.clone());
        let known = packages.iter().any(|p| {
            p.modules
                .iter()
                .map(|(_, f)| f)
                .chain(&p.signature_files)
                .any(|f| f.canonicalize().ok().as_ref() == Some(&canonical))
        });
        if !known {
            match discover(&file) {
                Ok(package) => packages.push(package),
                Err(e) => {
                    eprintln!(
                        "error: cannot read the package of `{}`: {e}",
                        file.display()
                    );
                    failed = true;
                }
            }
        }
    }
    if failed {
        return EXIT_ERRORS;
    }

    let mut errors = 0usize;
    for package in &packages {
        match check_package(package, &requested, &currencies) {
            Ok(n) => errors += n,
            Err(Failure::Read(message)) => {
                eprintln!("error: {message}");
                return EXIT_ERRORS;
            }
            Err(Failure::Ice(ice)) => {
                eprintln!("{ice}");
                return EXIT_ICE;
            }
        }
    }
    if errors > 0 {
        eprintln!("error: {errors} error(s) found");
        EXIT_ERRORS
    } else {
        EXIT_OK
    }
}

/// Why a package could not be checked at all.
enum Failure {
    /// A file could not be read.
    Read(String),
    /// The compiler itself is broken.
    Ice(Ice),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Read(message)
    }
}

/// Runs the pipeline on one package and prints the relevant diagnostics; returns the number
/// of errors printed.
fn check_package(
    package: &PackageFiles,
    requested: &[PathBuf],
    currencies: &CurrencyTable,
) -> Result<usize, Failure> {
    let mut sources = SourceMap::new();
    let mut modules = Vec::new();
    let mut shown = Vec::new();
    for (path, file) in &package.modules {
        let text = fs::read_to_string(file)
            .map_err(|e| format!("cannot read `{}`: {e}", file.display()))?;
        let id = sources
            .add(file.display().to_string(), text)
            .map_err(|e| format!("cannot read `{}`: {e}", file.display()))?;
        if file.canonicalize().is_ok_and(|c| requested.contains(&c)) {
            shown.push(id);
        }
        modules.push(SourceModule {
            path: path.clone(),
            file: id,
        });
    }
    let config = match &package.config {
        Some(path) => {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            let id = sources
                .add(path.display().to_string(), text.clone())
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            shown.push(id);
            match Config::parse(id, &text) {
                Ok(config) => Some(config),
                // N0909: the package cannot be checked meaningfully without its configuration.
                Err(d) => {
                    match d.render(&sources) {
                        Ok(text) => eprint!("{text}"),
                        Err(e) => eprintln!("error: {e}"),
                    }
                    return Ok(1);
                }
            }
        }
        None => None,
    };
    let mut signature_errors = Vec::new();
    for path in &package.signature_files {
        let id = sources
            .add(path.display().to_string(), String::new())
            .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
        signature_errors.push(signature_file_error(id));
    }
    let checked = nolos_driver::check(&sources, &modules, config.as_ref(), currencies)
        .map_err(Failure::Ice)?;
    let mut errors = 0;
    let module_errors = checked
        .diagnostics
        .iter()
        .filter(|d| shown.contains(&d.primary.span.file));
    for d in signature_errors.iter().chain(module_errors) {
        match d.render(&sources) {
            Ok(text) => eprint!("{text}"),
            Err(e) => eprintln!("error: {e}"),
        }
        if d.is_error() {
            errors += 1;
        }
    }
    Ok(errors)
}

/// Expands directories into the `.nolos` files they contain (recursively, sorted). Plain paths
/// are kept as given, so a missing file is reported when it is read.
fn collect_sources(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            out.push(dir.to_path_buf());
            return;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if child.is_dir() {
                walk(&child, out);
            } else if child.extension().is_some_and(|e| e == "nolos") {
                out.push(child);
            }
        }
    }

    let mut out = Vec::new();
    for path in paths {
        if path.is_dir() {
            walk(path, &mut out);
        } else {
            out.push(path.clone());
        }
    }
    out
}

fn explain(code: &str) -> u8 {
    let code = code.to_ascii_uppercase();
    match explanations::EXPLANATIONS.iter().find(|(c, _)| *c == code) {
        Some((_, text)) => {
            print!("{text}");
            EXIT_OK
        }
        None => {
            eprintln!("error: no explanation for `{code}` in docs/diagnostics/");
            EXIT_ERRORS
        }
    }
}
