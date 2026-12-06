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
use nolos_driver::{discover, Config, Ice, PackageFiles, SourceModule};
use nolos_span::SourceMap;

mod escalations;
mod fmt;
mod serve;
mod test;

mod explanations {
    include!(concat!(env!("OUT_DIR"), "/explanations.rs"));
}

pub(crate) const EXIT_OK: u8 = 0;
pub(crate) const EXIT_ERRORS: u8 = 1;
pub(crate) const EXIT_ICE: u8 = 2;

/// Nolos — the programming language where a lost transaction won't compile.
#[derive(Parser)]
#[command(
    name = "nolos",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("NOLOS_GIT_SHA"), ")")
)]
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
    /// The rail simulator.
    Sim {
        #[command(subcommand)]
        command: SimCommand,
    },
    /// Format source files.
    Fmt {
        /// `.nolos` and `.rail.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// List unformatted files and exit 1, instead of rewriting them.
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
    /// Review and resolve escalations with evidence (ADR-0058): `list`, `show <id>`,
    /// `resolve <id> --evidence <kind> --ref <reference> --expect <outcome>`, `approve <proposal>`,
    /// each with `--host <module.js>`. Runs the runtime's command with Node.js; `--help` after
    /// the command lists the details.
    Escalations {
        /// Where the package's `nolos.toml` is (the current directory or above by default).
        #[arg(long)]
        package: Option<PathBuf>,
        /// The command and its arguments, passed to the runtime.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum SimCommand {
    /// Serve the package's rail bindings over HTTP from the simulator, for differential testing
    /// (ADR-0050).
    Serve {
        /// `.nolos` files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// The port to listen on; 0 picks a free one, printed on the first line.
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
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
        Command::Test { paths, simulate } => test::test(&paths, simulate.as_deref()),
        Command::Sim {
            command: SimCommand::Serve { paths, port },
        } => serve::serve(&paths, port),
        Command::Fmt { paths, check } => fmt::fmt(&paths, check),
        Command::Explain { code } => explain(&code),
        Command::Ir { file } => ir(&file),
        Command::Lsp => lsp(),
        Command::Escalations { package, args } => {
            escalations::escalations(&args, package.as_deref())
        }
    };
    ExitCode::from(code)
}

/// Runs the language server on stdio (ADR-0055).
fn lsp() -> u8 {
    match nolos_lsp::stdio() {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("error: language server: {e}");
            EXIT_ERRORS
        }
    }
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
    let mut skipped = false;
    for package in &packages {
        match check_package(package, &requested, &currencies) {
            Ok((n, s)) => {
                errors += n;
                skipped |= s;
            }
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
    } else if skipped {
        // ADR-0038: the errors are in modules nobody asked about, but they stopped the checks.
        eprintln!("error: the package has errors, so some checks did not run");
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
    let config = package.config.as_deref();
    let mut result = ir_of(&package.modules, &path, &canonical, config, &currencies);
    if matches!(result, Ok(None)) {
        result = ir_of(&alone, &path, &canonical, config, &currencies);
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
    // ADR-0038: exactly the given modules, with the package's `nolos.toml`, which is required.
    let Some(config) = package.config.as_deref() else {
        let (given, _) = &wanted[0];
        let mut sources = SourceMap::new();
        let shown = given.display().to_string();
        match sources.add(shown, String::new()) {
            Ok(id) => {
                let d = nolos_driver::missing_config_error(id, &package.root.display().to_string());
                match d.render(&sources) {
                    Ok(text) => eprint!("{text}"),
                    Err(e) => eprintln!("error: {e}"),
                }
            }
            Err(e) => eprintln!("error: {e}"),
        }
        return EXIT_ERRORS;
    };
    let whole = chosen.len() == package.modules.len();
    let (ir, rails) = match lowered(&chosen, config, whole, &currencies) {
        Ok(Some(lowered)) => lowered,
        Ok(None) => return EXIT_ERRORS,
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
    let files = match nolos_codegen_ts::package(&ir, &modules, env!("CARGO_PKG_VERSION"), &rails) {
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

/// Checks `modules` with `config` and lowers them to verified IR, with the adapters their
/// bindings use, or prints every error and returns `None`. `whole` says whether they are the
/// whole package (N0908, ADR-0038).
fn lowered(
    modules: &[(String, PathBuf)],
    config: &Path,
    whole: bool,
    currencies: &CurrencyTable,
) -> Result<Option<(nolos_ir::Module, nolos_rails::Rails)>, Failure> {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (name, source) in modules {
        let text = fs::read_to_string(source)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        let id = sources
            .add(source.display().to_string(), text)
            .map_err(|e| format!("cannot read `{}`: {e}", source.display()))?;
        inputs.push(SourceModule {
            path: name.clone(),
            file: id,
        });
    }
    let print = |d: &nolos_diagnostics::Diagnostic, sources: &SourceMap| match d.render(sources) {
        Ok(text) => eprint!("{text}"),
        Err(e) => eprintln!("error: {e}"),
    };
    let config_path = config;
    let text = fs::read_to_string(config)
        .map_err(|e| format!("cannot read `{}`: {e}", config.display()))?;
    let id = sources
        .add(config.display().to_string(), text.clone())
        .map_err(|e| format!("cannot read `{}`: {e}", config.display()))?;
    let mut config = match Config::parse(id, &text) {
        Ok(config) => config,
        // N0909: a broken configuration stops the build.
        Err(d) => {
            print(&d, &sources);
            return Ok(None);
        }
    };
    let root = config_path.parent().unwrap_or(Path::new("."));
    nolos_driver::read_adapters(&mut config, root, &mut sources, &|p| fs::read_to_string(p));
    let checked = nolos_driver::check_modules(&sources, &inputs, Some(&config), whole, currencies)
        .map_err(Failure::Ice)?;
    if !checked.diagnostics.iter().any(|d| d.is_error()) {
        let module = nolos_driver::lower_ir(&checked, currencies).map_err(Failure::Ice)?;
        return Ok(Some((module, checked.package.rails.clone())));
    }
    for d in checked.diagnostics.iter().filter(|d| d.is_error()) {
        print(d, &sources);
    }
    if let Some(note) = nolos_driver::skipped_checks(&checked, &sources) {
        print(&note, &sources);
    }
    Ok(None)
}

/// The `.kir` of module `path`, or `None` after printing the errors of `file`, if any.
fn ir_of(
    modules: &[(String, PathBuf)],
    path: &str,
    file: &Path,
    config: Option<&Path>,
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
    // Only the package's own adapter files are read from its `nolos.toml` (ADR-0062); a
    // broken one is reported by `nolos check`, and its adapters are then missing here.
    let config = config.and_then(|c| {
        let text = fs::read_to_string(c).ok()?;
        let id = sources.add(c.display().to_string(), text.clone()).ok()?;
        let mut config = Config::parse(id, &text).ok()?;
        let root = c.parent().unwrap_or(Path::new("."));
        nolos_driver::read_adapters(&mut config, root, &mut sources, &|p| fs::read_to_string(p));
        Some(config)
    });
    let checked = nolos_driver::check_with_adapters(&sources, &inputs, config.as_ref(), currencies)
        .map_err(Failure::Ice)?;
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
/// of errors printed. The language server publishes the same diagnostics (ADR-0055).
fn check_package(
    package: &PackageFiles,
    requested: &[PathBuf],
    currencies: &CurrencyTable,
) -> Result<(usize, bool), Failure> {
    let result = nolos_driver::check_package(package, &|p| fs::read_to_string(p), currencies)
        .map_err(|e| match e {
            nolos_driver::PackageError::Read(message) => Failure::Read(message),
            nolos_driver::PackageError::Ice(ice) => Failure::Ice(ice),
        })?;
    // The requested modules and `nolos.toml`.
    let shown: Vec<_> = result
        .files
        .iter()
        .filter(|(path, _)| {
            nolos_driver::is_config(path)
                || path.canonicalize().is_ok_and(|c| requested.contains(&c))
        })
        .map(|(_, id)| *id)
        .collect();
    let module_errors = result
        .diagnostics
        .iter()
        .filter(|d| shown.contains(&d.primary.span.file));
    let mut errors = 0;
    for d in result
        .signature_errors
        .iter()
        .chain(module_errors)
        .chain(&result.skipped)
    {
        match d.render(&result.sources) {
            Ok(text) => eprint!("{text}"),
            Err(e) => eprintln!("error: {e}"),
        }
        if d.is_error() {
            errors += 1;
        }
    }
    Ok((errors, result.skipped.is_some()))
}

/// Expands directories into the `.nolos` files they contain (recursively, sorted). Plain paths
/// are kept as given, so a missing file is reported when it is read.
pub(crate) fn collect_sources(paths: &[PathBuf]) -> Vec<PathBuf> {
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
