//! Orchestrates the compiler pipeline (`docs/04-compiler-architecture.md` §1, §4).
//!
//! Until milestone M5 the driver is a plain function pipeline. [`discover`] finds a package
//! on disk; [`check`] lexes, parses, resolves and type-checks every module of it, checks the
//! house accounts against `nolos.toml` (ADR-0026), and builds MIR if there are no errors.

#![deny(unsafe_code)]

mod config;
mod package;
mod prelude;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::Diagnostic;
use nolos_hir::Package;
use nolos_mir::Mir;
use nolos_resolve::ModuleInput;
use nolos_span::{FileId, SourceMap};
use nolos_typeck::Typeck;
use nolos_types::TyCtxt;

pub use config::{check_accounts, AccountEntry, Config, LOCALES};
pub use package::{discover, module_path, PackageFiles, CONFIG_FILE, SIGNATURE_EXTENSION};
pub use prelude::{load_prelude, signature_file_error, Ice, PRELUDE_FILE};

/// One module of a package, already in the [`SourceMap`].
#[derive(Clone, Debug)]
pub struct SourceModule {
    /// Its module path, e.g. `cash_out` (see [`module_path`]).
    pub path: String,
    /// Its source file.
    pub file: FileId,
}

/// The verified IR of a package that passed [`check`], or an internal compiler error: the
/// checks should have rejected anything lowering or the verifier cannot accept.
pub fn lower_ir(checked: &Checked, currencies: &CurrencyTable) -> Result<nolos_ir::Module, Ice> {
    let mir = checked
        .mir
        .as_ref()
        .ok_or_else(|| Ice("the IR needs a package with no errors".to_owned()))?;
    let module =
        nolos_ir::lower(&checked.package, mir, &checked.tcx, currencies, "package").map_err(Ice)?;
    verify_ir(&module)?;
    Ok(module)
}

/// Runs the verifier. A failure is an internal compiler error, never a user diagnostic: the
/// checks should have rejected the program first (`docs/05-ir.md` §4).
pub fn verify_ir(module: &nolos_ir::Module) -> Result<(), Ice> {
    nolos_ir::verify::verify(module).map_err(|e| Ice(e.join("\n")))
}

/// The result of [`check`].
#[derive(Debug)]
pub struct Checked {
    /// The resolved package.
    pub package: Package,
    /// Every type of the package.
    pub tcx: TyCtxt,
    /// The type checker's results.
    pub types: Typeck,
    /// The MIR, if the package has no errors (ADR-0029).
    pub mir: Option<Mir>,
    /// Every diagnostic of every phase, in phase order, then source order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Lexes, parses, resolves and type-checks `modules`, then checks the house accounts against
/// `config` (when the package has a `nolos.toml`). Fails only if the embedded prelude is
/// broken, which is an internal compiler error.
pub fn check(
    sources: &SourceMap,
    modules: &[SourceModule],
    config: Option<&Config>,
    currencies: &CurrencyTable,
) -> Result<Checked, Ice> {
    let prelude = load_prelude(currencies)?;
    // The built-in adapters type rail calls (ADR-0037); a broken one is an internal error.
    nolos_rails::builtins().map_err(Ice)?;
    let mut diagnostics = Vec::new();
    let mut asts = Vec::new();
    for m in modules {
        let text = sources.get(m.file).map_or("", |f| f.text());
        let lexed = nolos_lexer::lex(m.file, text, currencies);
        let parsed = nolos_parser::parse(m.file, text, &lexed.tokens);
        diagnostics.extend(lexed.diagnostics);
        diagnostics.extend(parsed.diagnostics);
        asts.push(parsed.module);
    }
    let inputs: Vec<ModuleInput<'_>> = modules
        .iter()
        .zip(&asts)
        .map(|(m, ast)| ModuleInput {
            path: &m.path,
            file: m.file,
            ast,
        })
        .collect();
    let resolved = nolos_resolve::resolve(&inputs, currencies);
    diagnostics.extend(resolved.diagnostics);
    let mut tcx = TyCtxt::new();
    let mut types = nolos_typeck::typeck(&resolved.package, &prelude, &mut tcx, currencies);
    diagnostics.append(&mut types.diagnostics);
    if let Some(config) = config {
        diagnostics.extend(check_accounts(
            &resolved.package,
            &resolved.accounts,
            config,
        ));
    }
    let mir = (!diagnostics.iter().any(Diagnostic::is_error))
        .then(|| nolos_mir::build(&resolved.package, &types, &mut tcx));
    if let Some(mir) = &mir {
        diagnostics.extend(nolos_check::recursion::check(&resolved.package, mir));
        diagnostics.extend(nolos_check::frames::check(&resolved.package, mir));
        let report = nolos_check::exhaustive::check(&resolved.package, &types, &mut tcx);
        diagnostics.extend(report.diagnostics);
        diagnostics.extend(nolos_check::linearity::check(
            &resolved.package,
            mir,
            &mut tcx,
            &report.unsettled,
        ));
    }
    Ok(Checked {
        package: resolved.package,
        tcx,
        types,
        mir,
        diagnostics,
    })
}
