//! Bidirectional type checking with currency and scale (`docs/03-type-system.md` §2,
//! ADR-0027).
//!
//! [`typeck`] gives every expression, pattern and local of every body a type, checking
//! expressions against an expected type where one is known (annotations, parameters,
//! arguments, returns) and synthesising one elsewhere. Currencies, scales and hold names are
//! type-level and unify like types: a clash is N0301, N0302 or N0107. The money arithmetic
//! of `01` §3 is N0303–N0306. General errors are N0312–N0315.
//!
//! The checker reads only the HIR and builds [`nolos_types::Ty`]s; it never emits code
//! (CLAUDE.md rule 7). Linearity, typestate and exhaustiveness come later, in `nolos-check`.

#![deny(unsafe_code)]

mod builtins;
mod expr;
mod infer;
mod lists;
mod lower;
mod members;
mod ops;
mod prelude_fns;
mod print;
mod signatures;
mod test_prelude;

use std::collections::HashMap;

use la_arena::ArenaMap;
use nolos_currency::CurrencyTable;
use nolos_diagnostics::{codes, Code, Diagnostic, Label};
use nolos_hir::{BodyId, DefId, DefKind, ExprId, LocalId, Package, PatId};
use nolos_span::Span;
use nolos_syntax::sig::SigReceiver;
use nolos_types::{Cur, HoldName, Scale, Ty, TyCtxt, TyId};

use infer::{Clash, Infer};

pub use print::{print, type_text, user_type_text};
pub use signatures::Signatures;

/// How a field or method access uses its base (for the MIR builder, `03` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// A `@copy` field, or any field of a Copy value: the base is not consumed.
    Read,
    /// Any other field of a non-Copy record: the whole record is moved (no partial moves,
    /// ADR-0027 decision 10).
    Move,
}

/// The types of one body.
#[derive(Debug, Default)]
pub struct BodyTypes {
    /// Every expression's type.
    pub exprs: ArenaMap<ExprId, TyId>,
    /// Every pattern's type.
    pub pats: ArenaMap<PatId, TyId>,
    /// Every local's type.
    pub locals: ArenaMap<LocalId, TyId>,
    /// For each field access, whether it reads or moves its base.
    pub access: HashMap<ExprId, Access>,
    /// For each method call, what it does with its receiver (ADR-0028).
    pub receivers: HashMap<ExprId, SigReceiver>,
}

/// The result of [`typeck`].
#[derive(Debug, Default)]
pub struct Typeck {
    /// The types of each flow and fn body.
    pub bodies: ArenaMap<BodyId, BodyTypes>,
    /// The type of each item that has one (flows, fns, tariffs, accounts).
    pub items: HashMap<DefId, TyId>,
    /// The input type of each session step that waits for one, by session and step index
    /// (ADR-0052).
    pub steps: HashMap<(DefId, usize), TyId>,
    /// Errors and notes, in the order found.
    pub diagnostics: Vec<Diagnostic>,
}

/// Type-checks every body of `package` against the prelude's signatures. Types are interned
/// in `tcx`.
pub fn typeck(
    package: &Package,
    prelude: &Signatures,
    tcx: &mut TyCtxt,
    currencies: &CurrencyTable,
) -> Typeck {
    let mut cx = Checker {
        p: package,
        prelude,
        tcx,
        currencies,
        inf: Infer::default(),
        out: Typeck::default(),
        sigs: HashMap::new(),
        fields: HashMap::new(),
        variants: HashMap::new(),
        accounts: HashMap::new(),
        hold_rails: HashMap::new(),
    };
    cx.declarations();
    let bodies: Vec<(DefId, BodyId)> = package
        .defs
        .iter()
        .filter_map(|(id, def)| match &def.kind {
            DefKind::Flow(sig) | DefKind::Fn(sig) => Some((id, sig.body)),
            _ => None,
        })
        .collect();
    for (def, body) in bodies {
        cx.body(def, body);
    }
    cx.list_rules();
    cx.out
}

/// A flow or fn signature, in [`TyCtxt`] types. Its hold names are rigid; each call
/// instantiates them (`03` §2.2, elision).
#[derive(Clone, Debug)]
pub(crate) struct Sig {
    pub(crate) params: Vec<TyId>,
    pub(crate) ret: TyId,
    /// Hold names written in parameter types: a fresh variable at each call.
    pub(crate) holds_in: Vec<HoldName>,
    /// Hold names written in the result type: a fresh rigid name at each call.
    pub(crate) holds_out: Vec<HoldName>,
}

/// A field of a record: name, type (with generic parameters) and whether it is `@copy`.
#[derive(Clone, Debug)]
pub(crate) struct FieldTy {
    pub(crate) name: String,
    pub(crate) ty: TyId,
    pub(crate) copy: bool,
}

pub(crate) struct Checker<'a> {
    pub(crate) p: &'a Package,
    pub(crate) prelude: &'a Signatures,
    pub(crate) tcx: &'a mut TyCtxt,
    pub(crate) currencies: &'a CurrencyTable,
    pub(crate) inf: Infer,
    pub(crate) out: Typeck,
    pub(crate) sigs: HashMap<DefId, Sig>,
    pub(crate) fields: HashMap<DefId, Vec<FieldTy>>,
    /// Each variant: its enum, the enum's generic count, and its payload types.
    pub(crate) variants: HashMap<DefId, (DefId, usize, Vec<TyId>)>,
    pub(crate) accounts: HashMap<DefId, TyId>,
    /// The binding each hold was called through, for N0207.
    pub(crate) hold_rails: HashMap<HoldName, DefId>,
}

impl Checker<'_> {
    pub(crate) fn intern(&mut self, ty: Ty) -> TyId {
        self.tcx.intern(ty)
    }

    pub(crate) fn unit(&mut self) -> TyId {
        self.tcx.unit()
    }

    pub(crate) fn error_ty(&mut self) -> TyId {
        self.intern(Ty::Error)
    }

    pub(crate) fn resolve(&mut self, ty: TyId) -> TyId {
        self.inf.resolve(self.tcx, ty)
    }

    /// The default scale of `c`, if `c` is a known currency.
    pub(crate) fn default_scale(&self, c: Cur) -> Option<Scale> {
        match self.inf.cur(c) {
            Cur::Const(code) => self.currencies.scale(code.as_str()).and_then(Scale::new),
            Cur::Var(_) => None,
        }
    }

    pub(crate) fn error(
        &mut self,
        code: Code,
        span: Span,
        message: String,
        label: &str,
        help: String,
    ) {
        self.out.diagnostics.push(Diagnostic::error(
            code,
            message,
            Label::new(span, label),
            help,
        ));
    }

    /// Unifies `found` with `expected` and reports a clash at `span`: N0301, N0302, N0107 or
    /// N0312. Returns whether they unified.
    pub(crate) fn expect(&mut self, span: Span, expected: TyId, found: TyId) -> bool {
        match self.inf.unify(self.tcx, expected, found) {
            Ok(()) => true,
            Err(clash) => {
                self.clash(span, expected, found, clash);
                false
            }
        }
    }

    pub(crate) fn clash(&mut self, span: Span, expected: TyId, found: TyId, clash: Clash) {
        let (e, f) = (self.show(expected), self.show(found));
        match clash {
            Clash::Currency(a, b) => self.error(
                codes::N0301,
                span,
                format!(
                    "currency mismatch: {} vs {}",
                    self.show_cur(a),
                    self.show_cur(b)
                ),
                "different currency here",
                format!(
                    "expected `{e}`, found `{f}`; amounts of different currencies never mix: \
                     convert with `convert(m, quote, round = …)`"
                ),
            ),
            Clash::Scale(a, b) => self.error(
                codes::N0302,
                span,
                format!(
                    "scale mismatch: {} vs {}",
                    self.show_scale(a),
                    self.show_scale(b)
                ),
                "different scale here",
                format!(
                    "expected `{e}`, found `{f}`; holds and collections use the currency's \
                     default scale (ADR-0027)"
                ),
            ),
            Clash::Hold => {
                // Hold names matter here, so show them.
                let (e, f) = (self.resolve(expected), self.resolve(found));
                let (e, f) = (
                    crate::print::display(self.tcx, self.p, e, true),
                    crate::print::display(self.tcx, self.p, f, true),
                );
                self.error(
                    codes::N0107,
                    span,
                    format!("evidence for another hold: `{f}` does not belong to `{e}`"),
                    "belongs to another hold",
                    "rail evidence settles only the hold it came from; use the receipt or abort \
                 of this hold (ADR-0021)"
                        .to_owned(),
                )
            }
            Clash::Type => {
                let (et, ft) = (self.resolve(expected), self.resolve(found));
                match (self.tcx.get(et).clone(), self.tcx.get(ft).clone()) {
                    // A collection account is not a wallet or an account (N0307, `01` §11).
                    (
                        Ty::Handle(nolos_types::Handle::Wallet) | Ty::Account(_),
                        Ty::Handle(nolos_types::Handle::CollectionAccount),
                    ) => self.error(
                        codes::N0307,
                        span,
                        format!("use as `{e}` is not available on a collection account"),
                        "a collection account",
                        "a rail's collection account is not a `Wallet` or `Account`: money enters \
                         it only as deposits for `R::expect`, and leaves by `post` or settlement \
                         (`01` §11)"
                            .to_owned(),
                    ),
                    // Hold-bound evidence never becomes plain (N0310, ADR-0023).
                    (Ty::Probe(_), Ty::HoldProbe(_)) | (Ty::Outcome(_), Ty::HoldOutcome(_)) => {
                        self.evidence_error(span, &f)
                    }
                    _ => self.mismatch(span, &e, &f),
                }
            }
        }
    }

    /// N0310: rail evidence cannot be constructed or converted (ADR-0023).
    pub(crate) fn evidence_error(&mut self, span: Span, ty: &str) {
        self.error(
            codes::N0310,
            span,
            format!("`{ty}` is rail evidence and cannot be constructed or converted"),
            "forged or converted evidence",
            "only rail operations and `p.status()` produce receipts, aborts, probes and \
             hold-bound outcomes; match the rail's outcome instead (ADR-0023)"
                .to_owned(),
        );
    }

    /// N0311: a `Pin` is secret (ADR-0026).
    pub(crate) fn pin_error(&mut self, span: Span, what: &str) {
        self.error(
            codes::N0311,
            span,
            format!("`Pin` is secret: it cannot be {what}"),
            "a PIN",
            "a PIN may only be passed to an operation that declares a `Pin` parameter; it is \
             never displayed, compared, stored in a record or journaled (`01` §2.2)"
                .to_owned(),
        );
    }

    /// Whether `ty` is or contains a `Pin`.
    pub(crate) fn mentions_pin(&mut self, ty: TyId) -> bool {
        let ty = self.resolve(ty);
        match self.tcx.get(ty).clone() {
            Ty::Pin => true,
            Ty::Option(t) | Ty::List(t) | Ty::Exists(t) | Ty::Outcome(t) | Ty::Probe(t) => {
                self.mentions_pin(t)
            }
            Ty::Result(a, b) => self.mentions_pin(a) || self.mentions_pin(b),
            Ty::Tuple(ts) | Ty::Record(_, ts) | Ty::Enum(_, ts) => {
                ts.into_iter().any(|t| self.mentions_pin(t))
            }
            _ => false,
        }
    }

    /// N0312.
    pub(crate) fn mismatch(&mut self, span: Span, expected: &str, found: &str) {
        self.error(
            codes::N0312,
            span,
            format!("mismatched types: expected `{expected}`, found `{found}`"),
            "this has the wrong type",
            format!("this needs a value of type `{expected}`"),
        );
    }
}
