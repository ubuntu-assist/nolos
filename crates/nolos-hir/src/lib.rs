//! HIR definitions, `DefId` and `LocalId` (`docs/03-type-system.md` §1, ADR-0026).
//!
//! The HIR is the AST of a whole package after name resolution. Every name occurrence that
//! resolution decides is a [`Res`]: a definition ([`DefId`]), a local ([`LocalId`]), a prelude
//! name, a currency, a rounding mode, a module or a rail adapter. What is type-directed stays
//! unresolved: method and field names, the tail of a path after its head (`Switch::transfer`),
//! and named-argument names.
//!
//! All [`Symbol`]s in the HIR belong to [`Package::symbols`], one interner for the package, so
//! names from different modules compare equal.

#![deny(unsafe_code)]

mod body;
mod prelude;
mod print;

use la_arena::{Arena, Idx};
use nolos_span::{FileId, Span};
use nolos_syntax::{Interner, Symbol};

pub use body::*;
pub use prelude::*;
pub use print::{print, res_text};

/// Identifies a [`Def`] in its [`Package`].
pub type DefId = Idx<Def>;
/// Identifies a [`Body`] in its [`Package`].
pub type BodyId = Idx<Body>;
/// Identifies a [`Ty`] in its [`Package`].
pub type TyId = Idx<Ty>;

/// Identifies a module (one `.nolos` file) of a [`Package`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub u32);

impl ModuleId {
    /// The position of the module in [`Package::modules`].
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// An identifier occurrence; its symbol belongs to [`Package::symbols`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    /// The identifier text.
    pub symbol: Symbol,
    /// Where it appears.
    pub span: Span,
}

/// A resolved package: every module, definition, body and type.
#[derive(Debug, Default)]
pub struct Package {
    /// Modules in the order they were given.
    pub modules: Vec<ModuleInfo>,
    /// Every definition of every module.
    pub defs: Arena<Def>,
    /// Bodies of flows and fns.
    pub bodies: Arena<Body>,
    /// Types written in signatures, declarations and bodies.
    pub types: Arena<Ty>,
    /// Text of every [`Symbol`] in the HIR.
    pub symbols: Interner,
    /// The adapters its rail bindings can use: the built-ins and the package's own (ADR-0062).
    pub rails: nolos_rails::Rails,
}

impl Package {
    /// The text of `symbol`.
    pub fn text(&self, symbol: Symbol) -> &str {
        self.symbols.resolve(symbol)
    }

    /// The module `id`.
    pub fn module(&self, id: ModuleId) -> &ModuleInfo {
        &self.modules[id.index()]
    }
}

/// One module of a [`Package`].
#[derive(Debug)]
pub struct ModuleInfo {
    /// Its path, e.g. `payments::p2p` (ADR-0026 decision 6).
    pub path: String,
    /// Its source file.
    pub file: FileId,
    /// Its items in source order (variants follow their enum; imports are not items).
    pub items: Vec<DefId>,
    /// Its imports in source order.
    pub imports: Vec<Import>,
}

/// `import path [as alias]`, resolved.
#[derive(Clone, Debug)]
pub struct Import {
    /// The name it binds.
    pub alias: Name,
    /// What it binds: a module or an item.
    pub res: Res,
    /// The whole import.
    pub span: Span,
}

/// Who may name a definition from another module (ADR-0026 decision 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Every module of the package.
    Public,
    /// Only its own module (`fn`).
    Module,
}

/// A definition: an item of a module, an enum variant, or a generic parameter.
#[derive(Debug)]
pub struct Def {
    /// Its name.
    pub name: Name,
    /// The module that defines it.
    pub module: ModuleId,
    /// Who may name it.
    pub vis: Visibility,
    /// What it is.
    pub kind: DefKind,
    /// Annotation names (`audit`, `test`, …), unresolved.
    pub annotations: Vec<Symbol>,
    /// What `@audit` says about it (ADR-0033).
    pub audit: Audit,
    /// The whole definition.
    pub span: Span,
}

/// What `@audit` says about a definition (ADR-0033 decision 5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Audit {
    /// No `@audit`, or a plain `@audit`: its ledger effects are journaled.
    #[default]
    On,
    /// `@audit(off, "reason")`.
    Off(Symbol),
}

/// Which namespace a definition lives in (ADR-0026 decision 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Namespace {
    /// Types and generic parameters.
    Type,
    /// Values, rail bindings and module aliases.
    Value,
}

/// The kinds of definition.
#[derive(Debug)]
pub enum DefKind {
    /// `flow name(params) [-> T] [within D] { … }`.
    Flow(Signature),
    /// `fn name(params) [-> T] { … }`.
    Fn(Signature),
    /// `rail Name : Adapter { … }`. Of its options only `timeout` has an effect (ADR-0051).
    Rail {
        /// The adapter: `Res::Adapter`, or `Res::Err`.
        adapter: Res,
        /// The binding's own `timeout`, in milliseconds, if it sets one; never more than the
        /// adapter's (N0918).
        timeout_ms: Option<u64>,
    },
    /// `tariff name: T -> U { rows }`.
    Tariff {
        /// Input type.
        input: TyId,
        /// Output type.
        output: TyId,
        /// Rows in source order.
        rows: Vec<TariffRow>,
        /// The pure fn that computes it, its bands as an `if` chain (ADR-0052 S8); `None` when a
        /// band's literal did not parse, which was reported.
        func: Option<DefId>,
    },
    /// `session channel Name(budget, size) { steps }` (ADR-0052).
    Session {
        /// The session budget (a duration literal).
        budget: ScalarLit,
        /// The screen size (a size literal).
        size: ScalarLit,
        /// Steps in order.
        steps: Vec<Step>,
    },
    /// `account name: T` (ADR-0026).
    Account {
        /// Its type.
        ty: TyId,
    },
    /// `type Name<T> = { fields }`.
    Record {
        /// Generic parameters ([`DefKind::Generic`]).
        generics: Vec<DefId>,
        /// Fields in order.
        fields: Vec<Field>,
    },
    /// `type Name<T> = A | B(…)`.
    Enum {
        /// Generic parameters ([`DefKind::Generic`]).
        generics: Vec<DefId>,
        /// Variants ([`DefKind::Variant`]) in order.
        variants: Vec<DefId>,
    },
    /// A variant of an enum.
    Variant {
        /// The enum.
        parent: DefId,
        /// Payload types.
        fields: Vec<TyId>,
    },
    /// A generic parameter of a `type` declaration.
    Generic,
}

impl DefKind {
    /// The namespace this kind of definition lives in.
    pub fn namespace(&self) -> Namespace {
        match self {
            DefKind::Record { .. } | DefKind::Enum { .. } | DefKind::Generic => Namespace::Type,
            _ => Namespace::Value,
        }
    }

    /// A short description for diagnostics and snapshots: `flow`, `fn`, `enum variant`, …
    pub fn describe(&self) -> &'static str {
        match self {
            DefKind::Flow(_) => "flow",
            DefKind::Fn(_) => "fn",
            DefKind::Rail { .. } => "rail",
            DefKind::Tariff { .. } => "tariff",
            DefKind::Session { .. } => "session",
            DefKind::Account { .. } => "account",
            DefKind::Record { .. } => "record",
            DefKind::Enum { .. } => "enum",
            DefKind::Variant { .. } => "variant",
            DefKind::Generic => "generic",
        }
    }
}

/// The signature and body of a flow or fn.
#[derive(Debug)]
pub struct Signature {
    /// Parameter types, in order; the parameter locals are [`Body::params`].
    pub params: Vec<TyId>,
    /// Return type, if declared.
    pub ret: Option<TyId>,
    /// The worst-case budget, `within 4s`; flows only.
    pub within: Option<ScalarLit>,
    /// The body.
    pub body: BodyId,
    /// The session step this flow or fn was made from, if it is synthetic (ADR-0052).
    pub origin: Option<Origin>,
}

/// Where a synthetic flow or fn comes from: a session step's body or screen (ADR-0052 S7).
#[derive(Clone, Debug)]
pub struct Origin {
    /// The session.
    pub session: DefId,
    /// The step's index in the session.
    pub step: usize,
    /// The step's body (a flow) or its screen (a pure fn returning `String`).
    pub part: StepPart,
    /// What each parameter is, in order.
    pub inputs: Vec<SessionInput>,
}

/// Which part of a step a synthetic definition is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPart {
    /// The step's body, a flow with the step's `within`.
    Body,
    /// The step's `screen` template, a pure fn.
    Screen,
}

/// A name a session gives its step bodies and screens (ADR-0052 S2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionInput {
    /// `customer: Customer`, the subscriber who dialled.
    Customer,
    /// `key: IdemKey`, fresh per USSD session.
    Key,
    /// The input of the step at this index.
    Step(usize),
}

/// One tariff row: `lo ..= hi => value`.
#[derive(Clone, Debug)]
pub struct TariffRow {
    /// Lower bound (a money literal).
    pub lo: ScalarLit,
    /// Upper bound; `None` for an open range.
    pub hi: Option<ScalarLit>,
    /// The fee.
    pub value: TariffValue,
}

/// A tariff fee.
#[derive(Clone, Debug)]
pub enum TariffValue {
    /// A fixed amount (a money literal).
    Money(ScalarLit),
    /// A percentage and its rounding mode (`None` if it did not resolve).
    Percent(ScalarLit, Option<Rounding>),
}

/// A record field.
#[derive(Clone, Debug)]
pub struct Field {
    /// Field name.
    pub name: Name,
    /// Field type.
    pub ty: TyId,
    /// Annotation names (`copy`, `max_len`), unresolved.
    pub annotations: Vec<Symbol>,
    /// `@max_len(n)`: the most characters the field renders to on a screen (ADR-0052 S6).
    pub max_len: Option<u32>,
}

/// A session step (ADR-0052).
#[derive(Clone, Debug)]
pub struct Step {
    /// Step name.
    pub name: Name,
    /// The value the step collects, if any.
    pub ret: Option<TyId>,
    /// Its budget (a duration literal).
    pub within: ScalarLit,
    /// The synthetic fn that renders its screen, if it has one.
    pub screen: Option<DefId>,
    /// The synthetic flow that runs its body, if it has one.
    pub body: Option<DefId>,
    /// The whole step.
    pub span: Span,
}

/// What a name resolved to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Res {
    /// An item, variant or generic parameter.
    Def(DefId),
    /// A local of the enclosing body.
    Local(LocalId),
    /// A prelude type.
    PreludeType(PreludeType),
    /// A prelude value.
    PreludeValue(PreludeValue),
    /// A currency code (`XAF`); the symbol is its text.
    Currency(Symbol),
    /// A rounding mode.
    Rounding(Rounding),
    /// A module of the package, or a built-in package.
    Module(ModRef),
    /// A value exported by a built-in package, e.g. `fx::quote`.
    BuiltinValue {
        /// The package.
        package: &'static str,
        /// The value.
        name: &'static str,
    },
    /// A rail adapter of a built-in rail package.
    Adapter {
        /// The package, e.g. `rails::gsma`.
        package: &'static str,
        /// The adapter, e.g. `GsmaMM_v1_2`.
        name: &'static str,
    },
    /// Resolution failed and was reported; later phases treat it as anything.
    Err,
}

/// A module that a path or import refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModRef {
    /// A module of the package.
    Package(ModuleId),
    /// A built-in package, by path.
    Builtin(&'static str),
}

/// A type as written, resolved.
#[derive(Clone, Debug)]
pub struct Ty {
    /// What kind of type.
    pub kind: TyKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of [`Ty`].
#[derive(Clone, Debug)]
pub enum TyKind {
    /// A named type with generic arguments, e.g. `Amount<XAF, 0>`.
    Path {
        /// The type, or a currency in argument position.
        res: Res,
        /// Generic arguments.
        args: Vec<TyArg>,
    },
    /// `[T]`.
    List(TyId),
    /// `(A, B, …)`, or `()` when empty.
    Tuple(Vec<TyId>),
    /// A type that could not be parsed or resolved.
    Error,
}

/// A generic argument.
#[derive(Clone, Debug)]
pub enum TyArg {
    /// A type or a currency.
    Type(TyId),
    /// An integer scale, e.g. `0`.
    Lit(ScalarLit),
}
