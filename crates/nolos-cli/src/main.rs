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
        Command::Build { paths, target, out } => build(&paths, target, &out),
        Command::Test { .. } => not_implemented("test"),
        Command::Fmt { .. } => not_implemented("fmt"),
        Command::Explain { code } => explain(&code),
        Command::Ir { file } => ir(&file),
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

/// Prints the IR of `file`, or its diagnostics. A debugging command: another module's errors
/// should not stop it, so if the package does not compile it tries the file alone.
fn ir(file: &Path) -> u8 {
    let currencies = CurrencyTable::iso();
    let Ok(canonical) = file.canonicalize() else {
        eprintln!("error: cannot read `{}`: no such file", file.display());
        return EXIT_ERRORS;
    };
    let package = match discover(file) {
        Ok(package) => package,
        Err(e) => {
            eprintln!(
                "error: cannot read the package of `{}`: {e}",
                file.display()
            );
            return EXIT_ERRORS;
        }
    };
    let alone: Vec<(String, PathBuf)> = package
        .modules
        .iter()
        .filter(|(_, f)| f.canonicalize().ok().as_ref() == Some(&canonical))
        .cloned()
        .collect();
    let Some((path, _)) = alone.first().cloned() else {
        eprintln!("error: `{}` is not a module", file.display());
        return EXIT_ERRORS;
    };
    let mut result = ir_of(&package.modules, &path, &canonical, &currencies);
    if matches!(result, Ok(None)) {
        result = ir_of(&alone, &path, &canonical, &currencies);
    }
    match result {
        Ok(Some(text)) => {
            print!("{text}");
            EXIT_OK
        }
        Ok(None) => EXIT_ERRORS,
        Err(Failure::Read(message)) => {
            eprintln!("error: {message}");
            EXIT_ERRORS
        }
        Err(Failure::Ice(ice)) => {
            eprintln!("{ice}");
            EXIT_ICE
        }
    }
}

/// Writes the TypeScript of each file to `out` (ADR-0036). Kotlin and Go arrive with M6 and M7.
fn build(paths: &[PathBuf], target: Target, out: &Path) -> u8 {
    if !matches!(target, Target::Ts) {
        return not_implemented("build for this target");
    }
    let currencies = CurrencyTable::iso();
    // The requested files, as given and canonical, and the one package they belong to: one
    // output directory holds one package's modules, `index.ts` and manifest.
    let mut package: Option<PackageFiles> = None;
    let mut wanted: Vec<(PathBuf, PathBuf)> = Vec::new();
    for file in collect_sources(paths) {
        let Ok(canonical) = file.canonicalize() else {
            eprintln!("error: cannot read `{}`: no such file", file.display());
            return EXIT_ERRORS;
        };
        let found = match discover(&file) {
            Ok(found) => found,
            Err(e) => {
                eprintln!(
                    "error: cannot read the package of `{}`: {e}",
                    file.display()
                );
                return EXIT_ERRORS;
            }
        };
        if !found
            .modules
            .iter()
            .any(|(_, f)| f.canonicalize().ok().as_ref() == Some(&canonical))
        {
            eprintln!("error: `{}` is not a module", file.display());
            return EXIT_ERRORS;
        }
        match &package {
            Some(p) if p.root != found.root => {
                eprintln!(
                    "error: `{}` is in another package than the files before it: build each \
                     package into its own directory",
                    file.display()
                );
                return EXIT_ERRORS;
            }
            Some(_) => {}
            None => package = Some(found),
        }
        if !wanted.iter().any(|(_, c)| *c == canonical) {
            wanted.push((file, canonical));
        }
    }
    let Some(package) = package else {
        eprintln!("error: nothing to build");
        return EXIT_ERRORS;
    };
    let canonical: Vec<PathBuf> = wanted.iter().map(|(_, c)| c.clone()).collect();
    let chosen: Vec<(String, PathBuf)> = package
        .modules
        .iter()
        .filter(|(_, f)| f.canonicalize().is_ok_and(|c| canonical.contains(&c)))
        .cloned()
        .collect();
    // The whole package first, with its `nolos.toml` (N0907, N0908, ADR-0026). If only
    // modules that were not asked for fail, the requested ones are built on their own.
    let mut result = lowered(
        &package.modules,
        package.config.as_deref(),
        &canonical,
        &currencies,
    );
    if matches!(result, Ok(Lowered::OthersFailed)) {
        result = lowered(&chosen, None, &canonical, &currencies);
    }
    let ir = match result {
        Ok(Lowered::Built(module)) => module,
        Ok(Lowered::Failed | Lowered::OthersFailed) => return EXIT_ERRORS,
        Err(Failure::Read(message)) => {
            eprintln!("error: {message}");
            return EXIT_ERRORS;
        }
        Err(Failure::Ice(ice)) => {
            eprintln!("{ice}");
            return EXIT_ICE;
        }
    };
    // Module paths in package order, each named by the path it was given as.
    let modules: Vec<(String, String)> = chosen
        .iter()
        .map(|(path, f)| {
            let c = f.canonicalize().ok();
            let given = wanted
                .iter()
                .find(|(_, w)| Some(w) == c.as_ref())
                .map_or_else(|| f.display().to_string(), |(g, _)| g.display().to_string());
            (path.clone(), given)
        })
        .collect();
    let files = match nolos_codegen_ts::package(&ir, &modules, env!("CARGO_PKG_VERSION")) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("internal compiler error: TypeScript backend: {e}");
            return EXIT_ICE;
        }
    };
    for f in files {
        let path = out.join(&f.path);
        let written = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&path, &f.text));
        if let Err(e) = written {
            eprintln!("error: cannot write `{}`: {e}", path.display());
            return EXIT_ERRORS;
        }
    }
    EXIT_OK
}

/// What lowering a set of modules gave.
enum Lowered {
    /// Verified IR.
    Built(nolos_ir::Module),
    /// Errors in a requested file or in `nolos.toml`, printed.
    Failed,
    /// Errors only in modules nobody asked for; nothing printed.
    OthersFailed,
}

/// Checks `modules` (with `config`, when given) and lowers them to verified IR. Errors are
/// printed only for the `requested` files and the configuration.
fn lowered(
    modules: &[(String, PathBuf)],
    config: Option<&Path>,
    requested: &[PathBuf],
    currencies: &CurrencyTable,
) -> Result<Lowered, Failure> {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    let mut shown = Vec::new();
    for (name, source) in modules {
        let text = fs::read_to_string(source)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        let id = sources
            .add(source.display().to_string(), text)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        if source.canonicalize().is_ok_and(|c| requested.contains(&c)) {
            shown.push(id);
        }
        inputs.push(SourceModule {
            path: name.clone(),
            file: id,
        });
    }
    let print = |d: &nolos_diagnostics::Diagnostic, sources: &SourceMap| match d.render(sources) {
        Ok(text) => eprint!("{text}"),
        Err(e) => eprintln!("error: {e}"),
    };
    let config = match config {
        Some(path) => {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            let id = sources
                .add(path.display().to_string(), text.clone())
                .map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
            shown.push(id);
            match Config::parse(id, &text) {
                Ok(config) => Some(config),
                // N0909: a broken configuration is never worked around.
                Err(d) => {
                    print(&d, &sources);
                    return Ok(Lowered::Failed);
                }
            }
        }
        None => None,
    };
    let checked = nolos_driver::check(&sources, &inputs, config.as_ref(), currencies)
        .map_err(Failure::Ice)?;
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    if errors.is_empty() {
        return nolos_driver::lower_ir(&checked, currencies)
            .map(Lowered::Built)
            .map_err(Failure::Ice);
    }
    let ours: Vec<_> = errors
        .iter()
        .filter(|d| shown.contains(&d.primary.span.file))
        .collect();
    if ours.is_empty() {
        return Ok(Lowered::OthersFailed);
    }
    for d in ours {
        print(d, &sources);
    }
    Ok(Lowered::Failed)
}

/// The `.kir` of module `path`, or `None` after printing the errors of `file`, if any.
fn ir_of(
    modules: &[(String, PathBuf)],
    path: &str,
    file: &Path,
    currencies: &CurrencyTable,
) -> Result<Option<String>, Failure> {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    let mut shown = Vec::new();
    for (name, source) in modules {
        let text = fs::read_to_string(source)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        let id = sources
            .add(source.display().to_string(), text)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        if source.canonicalize().ok().as_deref() == Some(file) {
            shown.push(id);
        }
        inputs.push(SourceModule {
            path: name.clone(),
            file: id,
        });
    }
    let checked = nolos_driver::check(&sources, &inputs, None, currencies).map_err(Failure::Ice)?;
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        for d in &checked.diagnostics {
            if shown.contains(&d.primary.span.file) && d.is_error() {
                match d.render(&sources) {
                    Ok(text) => eprint!("{text}"),
                    Err(e) => eprintln!("error: {e}"),
                }
            }
        }
        return Ok(None);
    }
    let module = nolos_driver::lower_ir(&checked, currencies).map_err(Failure::Ice)?;
    Ok(Some(nolos_ir::print(&module.only(path))))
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
