//! Orchestrates the compiler pipeline (`docs/04-compiler-architecture.md` §1, §4).
//!
//! Until milestone M5 the driver is a plain function pipeline. [`discover`] finds a package
//! on disk; [`check`] lexes, parses, resolves and type-checks every module of it, checks the
//! house accounts against `nolos.toml` (ADR-0026), and builds MIR if there are no errors.

#![deny(unsafe_code)]

mod adapters;
mod clean;
mod config;
pub mod escalation;
mod package;
mod package_check;
mod prelude;

use std::collections::BTreeMap;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, Package};
use nolos_mir::Mir;
use nolos_resolve::ModuleInput;
use nolos_span::{FileId, SourceMap};
use nolos_typeck::Typeck;
use nolos_types::TyCtxt;

pub use adapters::read_adapters;
pub use config::{check_accounts, AccountEntry, AdapterEntry, Config, LOCALES};
pub use package::{
    discover, discover_file, module_path, PackageFiles, CONFIG_FILE, SIGNATURE_EXTENSION,
};
pub use package_check::{check_package, is_config, package_keywords, PackageCheck, PackageError};
pub use prelude::{load_prelude, signature_file_error, Ice, PRELUDE_FILE, PRELUDE_TEXT};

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
    let mut module = nolos_ir::lower(
        &checked.package,
        mir,
        &checked.tcx,
        &checked.types.steps,
        currencies,
        "package",
    )
    .map_err(Ice)?;
    // ADR-0051: the simulator holds each deadline-bound flow to the checker's worst case.
    for f in &mut module.functions {
        if f.deadline.is_some() {
            f.wcet_ms = checked.wcet.get(&f.name).copied();
        }
    }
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
    /// When the package has errors: the MIR of each flow and fn that has none and names
    /// nothing that has one (ADR-0061), for the editor's hold states only. No check runs on it
    /// and no backend sees it. `None` when [`Checked::mir`] was built.
    pub flow_mir: Option<Mir>,
    /// Every diagnostic of every phase, in phase order, then source order.
    pub diagnostics: Vec<Diagnostic>,
    /// The checker's worst case of each flow with a `within` deadline, in milliseconds
    /// (ADR-0051), by the flow's full name; the IR carries it for the simulator.
    pub wcet: BTreeMap<String, u64>,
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
    check_modules(sources, modules, config, true, currencies)
}

/// [`check`] for `modules`, which are the whole package when `whole_package` is true and some of
/// its modules otherwise (`nolos build` with a list, ADR-0038): then N0908 is not reported.
pub fn check_modules(
    sources: &SourceMap,
    modules: &[SourceModule],
    config: Option<&Config>,
    whole_package: bool,
    currencies: &CurrencyTable,
) -> Result<Checked, Ice> {
    let keywords = config.map_or(nolos_syntax::Keywords::English, |c| c.keywords);
    run(
        sources,
        modules,
        config,
        config,
        keywords,
        whole_package,
        currencies,
    )
}

/// [`check`] with no `nolos.toml` (so no account check) but with `keywords`, the keyword
/// tables of the package the modules come from (ADR-0056): for tools and tests that check a
/// package's modules without its configuration.
pub fn check_with_keywords(
    sources: &SourceMap,
    modules: &[SourceModule],
    keywords: nolos_syntax::Keywords,
    currencies: &CurrencyTable,
) -> Result<Checked, Ice> {
    run(sources, modules, None, None, keywords, true, currencies)
}

/// [`check`] with no `nolos.toml` checks (accounts, escalation, latencies), but with the
/// package's keyword tables and its own adapter files from `config` (ADR-0056, ADR-0062), the
/// files already read by [`read_adapters`]: `nolos ir` of one module of a package.
pub fn check_with_adapters(
    sources: &SourceMap,
    modules: &[SourceModule],
    config: Option<&Config>,
    currencies: &CurrencyTable,
) -> Result<Checked, Ice> {
    let keywords = config.map_or(nolos_syntax::Keywords::English, |c| c.keywords);
    run(sources, modules, None, config, keywords, true, currencies)
}

fn run(
    sources: &SourceMap,
    modules: &[SourceModule],
    config: Option<&Config>,
    rails_from: Option<&Config>,
    keywords: nolos_syntax::Keywords,
    whole_package: bool,
    currencies: &CurrencyTable,
) -> Result<Checked, Ice> {
    let prelude = load_prelude(currencies)?;
    // The adapters type rail calls (ADR-0037): the built-ins, a broken one an internal error,
    // and the package's own (ADR-0062), whose errors are the package's.
    let (rails, rail_errors) = adapters::load(rails_from, sources)?;
    let mut diagnostics = rail_errors;
    let mut asts = Vec::new();
    for m in modules {
        let text = sources.get(m.file).map_or("", |f| f.text());
        let lexed = nolos_lexer::lex_with(m.file, text, currencies, keywords);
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
    let resolved = nolos_resolve::resolve_with(&inputs, currencies, rails);
    diagnostics.extend(resolved.diagnostics);
    let mut tcx = TyCtxt::new();
    let mut types = nolos_typeck::typeck(&resolved.package, &prelude, &mut tcx, currencies);
    diagnostics.append(&mut types.diagnostics);
    diagnostics.extend(nolos_check::tariffs::check(&resolved.package, currencies));
    if let Some(config) = config {
        diagnostics.extend(check_accounts(
            &resolved.package,
            &resolved.accounts,
            config,
            whole_package,
        ));
        if let Some(Err(errors)) = config
            .escalation
            .as_ref()
            .map(|e| escalation::check(e, currencies))
        {
            diagnostics.extend(errors);
        }
    }
    let mir = (!diagnostics.iter().any(Diagnostic::is_error))
        .then(|| nolos_mir::build(&resolved.package, &types, &mut tcx));
    let flow_mir = mir.is_none().then(|| {
        let clean = clean::clean_defs(&resolved.package, &types, &tcx, &diagnostics);
        nolos_mir::build_some(&resolved.package, &types, &mut tcx, &|d| clean.contains(&d))
    });
    let mut wcet = BTreeMap::new();
    if let Some(mir) = &mir {
        diagnostics.extend(nolos_check::recursion::check(&resolved.package, mir));
        diagnostics.extend(nolos_check::frames::check(&resolved.package, mir));
        let report = nolos_check::exhaustive::check(&resolved.package, &types, &mut tcx);
        diagnostics.extend(report.diagnostics);
        diagnostics.extend(nolos_check::pins::check(&resolved.package, mir, &tcx));
        diagnostics.extend(nolos_check::typestate::pending_stays_local(
            &resolved.package,
            mir,
            &tcx,
        ));
        diagnostics.extend(nolos_check::idempotency::check(
            &resolved.package,
            mir,
            &tcx,
        ));
        diagnostics.extend(nolos_check::linearity::check(
            &resolved.package,
            mir,
            &mut tcx,
            &report.unsettled,
        ));
        diagnostics.extend(nolos_check::effects::check(&resolved.package, mir));
        let screens = config.map_or_else(nolos_check::sessions::ScreenConfig::default, |c| {
            nolos_check::sessions::ScreenConfig {
                locales: c.locales.clone(),
                max: c.amount_max.clone(),
            }
        });
        diagnostics.extend(nolos_check::sessions::check(
            &resolved.package,
            &types,
            &tcx,
            &screens,
        ));
        diagnostics.extend(nolos_check::sessions::pins(&resolved.package, mir));
        let latencies = config.map(|c| c.latencies).unwrap_or_default();
        let budgets = nolos_check::budgets::check(&resolved.package, mir, latencies);
        diagnostics.extend(budgets.diagnostics);
        for (def, ms) in budgets.wcet {
            wcet.insert(full_name(&resolved.package, def), ms);
        }
    }
    Ok(Checked {
        package: resolved.package,
        tcx,
        types,
        mir,
        flow_mir,
        diagnostics,
        wcet,
    })
}

/// N0916 (ADR-0038): when errors kept MIR from being built, linearity, typestate and
/// exhaustiveness did not run for any module. The note names the modules with errors, so a
/// command never looks clean while those checks were skipped. `None` when they ran.
pub fn skipped_checks(checked: &Checked, sources: &SourceMap) -> Option<Diagnostic> {
    if checked.mir.is_some() {
        return None;
    }
    let errors: Vec<&Diagnostic> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    let first = errors.first()?;
    let mut files: Vec<FileId> = Vec::new();
    for d in &errors {
        if !files.contains(&d.primary.span.file) {
            files.push(d.primary.span.file);
        }
    }
    let names: Vec<String> = files
        .iter()
        .map(|f| format!("`{}`", sources.get(*f).map_or("?", |s| s.name())))
        .collect();
    let (verb, list) = match names.as_slice() {
        [one] => ("has", one.clone()),
        _ => ("have", names.join(", ")),
    };
    Some(Diagnostic::note(
        codes::N0916,
        format!("linearity and exhaustiveness were not checked: {list} {verb} errors"),
        Label::new(first.primary.span, "the first error that stops them"),
        "these checks run only once every checked module compiles (ADR-0029); fix the errors, \
         or build an explicit list of modules that compile (ADR-0038)",
    ))
}

/// N0915 (ADR-0026, ADR-0038): `nolos build` of `file`, whose package has no `nolos.toml` in
/// `dir` or above.
pub fn missing_config_error(file: FileId, dir: &str) -> Diagnostic {
    Diagnostic::error(
        codes::N0915,
        format!("`nolos build` needs a `nolos.toml`: none in `{dir}` or above"),
        Label::new(
            nolos_span::Span::new(file, 0, 0),
            "this module's package has no configuration",
        ),
        "create `nolos.toml` at the package root with `[package]` and the `[accounts]` that map \
         its house accounts to ledger ids (ADR-0026)",
    )
}

/// The full name of a definition, `module::name`, as the IR names it.
fn full_name(package: &Package, def: DefId) -> String {
    let d = &package.defs[def];
    let module = package
        .modules
        .get(d.module.index())
        .map_or("", |m| m.path.as_str());
    format!("{module}::{}", package.text(d.name.symbol))
}
