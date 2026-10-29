//! The `nolos` command-line compiler.
//!
//! See `docs/04-compiler-architecture.md` §5. Exit codes: 0 ok, 1 diagnostics with errors
//! (or a usage error), 2 internal compiler error. Commands that are not implemented yet also
//! exit with 2, as required by milestone M0.

#![deny(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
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

/// Loads every source file, then stops: the compiler pipeline does not exist yet.
fn check(paths: &[PathBuf]) -> u8 {
    let mut sources = SourceMap::new();
    let mut failed = false;
    for path in collect_sources(paths) {
        let loaded = fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                sources
                    .add(path.display().to_string(), text)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = loaded {
            eprintln!("error: cannot read `{}`: {e}", path.display());
            failed = true;
        }
    }
    if failed {
        return EXIT_ERRORS;
    }
    not_implemented("check")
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
