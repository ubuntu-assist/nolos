//! Name resolution: AST to HIR (`docs/03-type-system.md` §1, ADR-0026).
//!
//! [`resolve`] takes every module of a package and produces one [`Package`] of HIR. It runs in
//! three passes, so that no order of items or modules matters:
//! 1. **collect** every module's items into its scope (N0002 for duplicates);
//! 2. **imports**, which may name items of any module (N0001, N0002, N0003);
//! 3. **items**: types, signatures and bodies, with a scope stack for locals.
//!
//! Scopes, innermost first: block-local `let`s; `match`, `defer` and `for` bindings and lambda
//! parameters; parameters; imports; the module's items; the prelude (currency codes last).
//! A failed lookup reports one diagnostic and resolves to [`Res::Err`], which later phases
//! accept silently.
//!
//! A name that is an ISO 4217 currency code cannot be bound anywhere (N0005), so currencies
//! cannot be shadowed.
//!
//! N0105 (shadowing a live linear binding) is not reported here: the resolver records each
//! shadowing in [`nolos_hir::Local::shadows`], and the linearity check decides (ADR-0026).

#![deny(unsafe_code)]

mod body;
mod collect;
mod items;
mod suggest;

use std::collections::HashMap;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::{Code, Diagnostic, Label};
use nolos_hir::{DefId, ModuleId, Package, Res};
use nolos_rails::Rails;
use nolos_span::{FileId, Span};
use nolos_syntax::{ast, Symbol};

/// One module to resolve.
#[derive(Clone, Copy, Debug)]
pub struct ModuleInput<'a> {
    /// Its path, e.g. `cash_out` or `payments::p2p` (ADR-0026 decision 6).
    pub path: &'a str,
    /// Its source file.
    pub file: FileId,
    /// Its parsed AST.
    pub ast: &'a ast::Module,
}

/// The result of [`resolve`].
#[derive(Debug)]
pub struct Resolved {
    /// The HIR of every module.
    pub package: Package,
    /// Errors (N0001, N0002, N0003, N0005, N0702), in the order found.
    pub diagnostics: Vec<Diagnostic>,
    /// Every `account` declaration of the package, for the `nolos.toml` check (N0907, N0908).
    pub accounts: Vec<DefId>,
}

/// Resolves every name in `modules`, which form one package.
pub fn resolve(modules: &[ModuleInput<'_>], currencies: &CurrencyTable) -> Resolved {
    resolve_with(modules, currencies, Rails::builtin().unwrap_or_default())
}

/// [`resolve`] with the adapters `rails`: the built-ins and the package's own (ADR-0062).
pub fn resolve_with(
    modules: &[ModuleInput<'_>],
    currencies: &CurrencyTable,
    rails: Rails,
) -> Resolved {
    let mut r = Resolver {
        inputs: modules,
        currencies,
        package: Package {
            rails,
            ..Package::default()
        },
        diagnostics: Vec::new(),
        scopes: Vec::new(),
        accounts: Vec::new(),
    };
    r.collect_all();
    for m in 0..modules.len() {
        r.imports(ModuleId(m as u32));
    }
    for m in 0..modules.len() {
        r.items(ModuleId(m as u32));
    }
    Resolved {
        package: r.package,
        diagnostics: r.diagnostics,
        accounts: r.accounts,
    }
}

/// A name bound at module level: what it is, and where it was bound (for N0002).
#[derive(Clone, Copy, Debug)]
struct Binding {
    res: Res,
    span: Span,
}

/// The module-level names of one module (imports included).
#[derive(Debug, Default)]
struct ModuleScope {
    /// The value namespace: values, rail bindings, variants and module aliases.
    values: HashMap<Symbol, Binding>,
    /// The type namespace.
    types: HashMap<Symbol, Binding>,
    /// The built-in rail packages this module imports, for adapter lookup.
    rail_packages: Vec<&'static str>,
    /// The definition of each AST item, by position in `ast::Module::items`.
    item_defs: Vec<Option<DefId>>,
}

struct Resolver<'a> {
    inputs: &'a [ModuleInput<'a>],
    currencies: &'a CurrencyTable,
    package: Package,
    diagnostics: Vec<Diagnostic>,
    scopes: Vec<ModuleScope>,
    accounts: Vec<DefId>,
}

impl Resolver<'_> {
    fn ast(&self, m: ModuleId) -> &ast::Module {
        self.inputs[m.index()].ast
    }

    /// Re-interns an AST symbol of module `m` in the package interner.
    fn sym(&mut self, m: ModuleId, symbol: Symbol) -> Symbol {
        let text = self.inputs[m.index()].ast.text(symbol).to_owned();
        self.package.symbols.intern(&text)
    }

    fn name(&mut self, m: ModuleId, name: ast::Name) -> nolos_hir::Name {
        nolos_hir::Name {
            symbol: self.sym(m, name.symbol),
            span: name.span,
        }
    }

    fn text(&self, symbol: Symbol) -> &str {
        self.package.text(symbol)
    }

    fn error(&mut self, code: Code, message: String, primary: Label, help: String) {
        self.diagnostics
            .push(Diagnostic::error(code, message, primary, help));
    }

    /// N0005 if `name` is an ISO 4217 currency code: currency names cannot be bound, so a
    /// currency always means itself (ADR-0026). Returns whether it was one.
    fn reject_currency(&mut self, name: nolos_hir::Name) -> bool {
        let text = self.text(name.symbol).to_owned();
        if self.currencies.lookup(&text).is_none() {
            return false;
        }
        self.error(
            nolos_diagnostics::codes::N0005,
            format!("`{text}` is a currency code and cannot be used as a name"),
            Label::new(name.span, "a currency code"),
            format!(
                "currency codes always mean their currency (ADR-0026); choose another name, \
                 e.g. `{}`",
                text.to_lowercase()
            ),
        );
        true
    }

    /// N0002 at `span`, pointing back at the first definition.
    fn duplicate(&mut self, what: &str, span: Span, first: Span) {
        self.diagnostics.push(
            Diagnostic::error(
                nolos_diagnostics::codes::N0002,
                format!("`{what}` is defined more than once"),
                Label::new(span, "defined again here"),
                "rename one of the two, or remove one: each name may be bound once here".to_owned(),
            )
            .with_secondary(Label::new(first, "first defined here")),
        );
    }
}
