//! The types of `docs/03-type-system.md` §2.1, and the type-level constants they carry.

use std::fmt;

use nolos_currency::{CurrencyTable, MAX_SCALE};
use nolos_hir::DefId;

/// An interned type; compare ids, not structures (see [`crate::TyCtxt`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TyId(pub(crate) u32);

/// A currency at the type level: `XAF` in `Amount<XAF, 0>`, or a variable to unify.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cur {
    /// A known currency.
    Const(CurrencyCode),
    /// A currency variable, solved by unification.
    Var(u32),
}

/// A three-letter uppercase ISO 4217 code, stored inline.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CurrencyCode([u8; 3]);

impl CurrencyCode {
    /// The code `text`, if it is in `table` (`XAF`, `USD`, …).
    pub fn new(text: &str, table: &CurrencyTable) -> Option<Self> {
        table.lookup(text)?;
        let bytes: [u8; 3] = text.as_bytes().try_into().ok()?;
        Some(Self(bytes))
    }

    /// The code as text.
    pub fn as_str(&self) -> &str {
        // Only ASCII letters are ever stored (`new` checks against the table).
        std::str::from_utf8(&self.0).unwrap_or("???")
    }
}

impl fmt::Debug for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A scale (minor-unit digits) at the type level: `0` in `Amount<XAF, 0>`, or a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scale {
    /// A known scale, `0..=6`.
    Const(u8),
    /// A scale variable, solved by unification.
    Var(u32),
}

impl Scale {
    /// The scale `digits`, if it is at most [`MAX_SCALE`] (`01` §3).
    pub fn new(digits: u8) -> Option<Self> {
        (digits <= MAX_SCALE).then_some(Self::Const(digits))
    }
}

/// A hold name `ι` (ADR-0021): rigid, introduced fresh by `reserve`, `hold_funds`, `expect`
/// and unpacking; or a variable to unify. Never written by users.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoldName {
    /// A rigid name.
    Rigid(u32),
    /// A hold-name variable.
    Var(u32),
}

impl HoldName {
    /// The name bound by [`Ty::Exists`]: inside a packed list element, every hold has this
    /// name, and unpacking replaces it with a fresh rigid one (ADR-0022).
    pub const BOUND: HoldName = HoldName::Rigid(u32::MAX);
}

/// The host handles (§2.1): opaque, Copy, effect-gated (`01` §2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Handle {
    /// `Wallet`: multi-currency (ADR-0027).
    Wallet,
    /// `Customer`.
    Customer,
    /// `Merchant`.
    Merchant,
    /// `Agent`.
    Agent,
    /// `Device`.
    Device,
    /// `Sender` (ADR-0026).
    Sender,
    /// `CollectionAccount`: never unifies with `Wallet` or `Account` (N0307).
    CollectionAccount,
    /// `Sim`: what `simulate(R, faults)` gives a test (ADR-0047).
    Sim,
    /// `TestLedger`: the test prelude's `ledger` (ADR-0047).
    TestLedger,
    /// `Fault`: a fault of `08` §3, the test prelude's enum (ADR-0047).
    Fault,
}

/// An effect of a function (§7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    /// Calls to the rail binding.
    Rail(DefId),
    /// Ledger operations.
    Ledger,
    /// Steps of the session.
    Session(DefId),
    /// SMS and push notifications.
    Notify,
    /// Journal entries.
    Journal,
    /// Reading the clock.
    Time,
    /// Scheduling `defer reconcile`.
    Reconcile,
}

/// A type. Build one with [`crate::TyCtxt::intern`]; components are interned [`TyId`]s.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// `Int`.
    Int,
    /// `Decimal`.
    Decimal,
    /// `Bool`.
    Bool,
    /// `String`.
    String,
    /// `Duration`.
    Duration,
    /// `Instant`: a point in time, e.g. `hold.expiry` (ADR-0027).
    Instant,
    /// `Percent`.
    Percent,
    /// `Msisdn`.
    Msisdn,
    /// `Currency`, the value-level currency (`fx::quote(USD, XAF, …)`).
    Currency,
    /// `Reason`.
    Reason,
    /// `Insufficient`.
    Insufficient,
    /// `MerchantCode`, a session input (ADR-0026).
    MerchantCode,
    /// `Pin`, a secret session input (ADR-0026, N0311).
    Pin,
    /// `Amount<C, S>`: a quantity of money, Copy.
    Amount(Cur, Scale),
    /// `Money<C, S>`: funds in the program's custody, Linear.
    Money(Cur, Scale),
    /// `Hold<C, ι>`: an outbound hold.
    Hold(Cur, HoldName),
    /// `Collection<R, C, ι>`: an internal-custody hold of rail binding `R` (ADR-0022).
    Collection(DefId, Cur, HoldName),
    /// `Remainder<C>`.
    Remainder(Cur),
    /// `Allowance<C>` (returns with M8, ADR-0024).
    Allowance(Cur),
    /// `IdemKey`.
    IdemKey,
    /// `Account<C>`: a house account in currency `C` (ADR-0026, ADR-0027).
    Account(Cur),
    /// `Quote<C1, C2>`: an FX quote, Affine (ADR-0025).
    Quote(Cur, Cur),
    /// `∃ι.τ`: a packed element of a list of holds (ADR-0022); `ι` is [`HoldName::BOUND`]
    /// in the body.
    Exists(TyId),
    /// `Receipt<ι>`: evidence that the rail committed.
    Receipt(HoldName),
    /// `Abort<ι>`: evidence that the rail aborted.
    Abort(HoldName),
    /// `Probe<ι>`: lets the program ask the rail again about hold `ι`.
    HoldProbe(HoldName),
    /// `Probe<T>`: a probe not tied to a hold, for an outcome of `T` (ADR-0031); carries no
    /// money itself.
    Probe(TyId),
    /// `Outcome<ι>`: the result of a rail operation on hold `ι`.
    HoldOutcome(HoldName),
    /// `Outcome<τ>`: a plain outcome.
    Outcome(TyId),
    /// `Result<T, E>`.
    Result(TyId, TyId),
    /// `Option<T>`.
    Option(TyId),
    /// `[T]`.
    List(TyId),
    /// `(A, B, …)`; empty for the unit type `()`.
    Tuple(Vec<TyId>),
    /// A record of the package, with its generic arguments.
    Record(DefId, Vec<TyId>),
    /// An enum of the package, with its generic arguments.
    Enum(DefId, Vec<TyId>),
    /// A host handle.
    Handle(Handle),
    /// A function type with its effects.
    Fn {
        /// Parameter types.
        params: Vec<TyId>,
        /// Result type.
        ret: TyId,
        /// Effect row, sorted and without duplicates.
        effects: Vec<Effect>,
    },
    /// The `index`-th generic parameter of the declaration being described (see
    /// [`crate::AdtDef`]).
    Param(u32),
    /// A type variable, solved by inference.
    Infer(u32),
    /// A type that could not be determined; unifies with anything and suppresses cascades
    /// (`04` §3).
    Error,
}
