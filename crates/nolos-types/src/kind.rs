//! Kinds (`docs/03-type-system.md` §2.3): how often a value may be used.

use std::collections::HashSet;

use nolos_hir::DefId;

use crate::{AdtDef, Ty, TyCtxt, TyId};

/// How often a value may be used, ordered `Copy < Affine < Linear`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Any number of times, including zero.
    Copy,
    /// At most once: may be dropped, never duplicated (ADR-0025).
    Affine,
    /// Exactly once.
    Linear,
}

impl TyCtxt {
    /// The kind of `ty`. A record, enum, tuple, list, `Option` or `Result` has the greatest
    /// kind of its components. Type variables and unsubstituted generic parameters are
    /// treated as Linear, the safe answer until they are solved.
    pub fn kind(&mut self, ty: TyId) -> Kind {
        self.kind_in(ty, &mut HashSet::new())
    }

    /// `visiting` holds the record and enum instances on the current path. A recursive type
    /// meets itself again: that occurrence adds nothing (the least fixpoint of "greatest
    /// component kind"), so the recursion ends.
    fn kind_in(&mut self, ty: TyId, visiting: &mut HashSet<(DefId, Vec<TyId>)>) -> Kind {
        match self.get(ty).clone() {
            Ty::Int
            | Ty::Decimal
            | Ty::Bool
            | Ty::String
            | Ty::Duration
            | Ty::Instant
            | Ty::Percent
            | Ty::Msisdn
            | Ty::Currency
            | Ty::Reason
            | Ty::Insufficient
            | Ty::MerchantCode
            | Ty::Amount(..)
            | Ty::IdemKey
            | Ty::Account(_)
            | Ty::Handle(_)
            // No closure captures a linear value, so a function is Copy (ADR-0026 (h)).
            | Ty::Fn { .. }
            | Ty::Error => Kind::Copy,
            // A quote converts once (ADR-0025); a PIN reaches at most one operation
            // (ADR-0026 (g)). Either may be dropped unused.
            Ty::Quote(..) | Ty::Pin => Kind::Affine,
            // Funds, holds and rail evidence; every outcome holds a `Probe` (§2.3).
            Ty::Money(..)
            | Ty::Hold(..)
            | Ty::Collection(..)
            | Ty::Remainder(_)
            | Ty::Allowance(_)
            | Ty::Receipt(_)
            | Ty::Abort(_)
            | Ty::HoldProbe(_)
            | Ty::Probe(_)
            | Ty::HoldOutcome(_)
            | Ty::Outcome(_)
            | Ty::Param(_)
            | Ty::Infer(_) => Kind::Linear,
            Ty::Exists(t) | Ty::Option(t) | Ty::List(t) => self.kind_in(t, visiting),
            Ty::Result(a, b) => self.kind_in(a, visiting).max(self.kind_in(b, visiting)),
            Ty::Tuple(ts) => self.max_kind(&ts, visiting),
            Ty::Record(def, args) | Ty::Enum(def, args) => {
                let key = (def, args.clone());
                if !visiting.insert(key.clone()) {
                    return Kind::Copy;
                }
                let fields: Vec<TyId> = match self.adt(def) {
                    Some(AdtDef::Record(fields)) => fields.clone(),
                    Some(AdtDef::Enum(variants)) => variants.iter().flatten().copied().collect(),
                    // Not defined (an error already reported upstream): suppress cascades.
                    None => Vec::new(),
                };
                let fields: Vec<TyId> = fields.into_iter().map(|f| self.subst(f, &args)).collect();
                let kind = self.max_kind(&fields, visiting);
                visiting.remove(&key);
                kind
            }
        }
    }

    fn max_kind(&mut self, tys: &[TyId], visiting: &mut HashSet<(DefId, Vec<TyId>)>) -> Kind {
        tys.iter()
            .map(|&t| self.kind_in(t, visiting))
            .max()
            .unwrap_or(Kind::Copy)
    }
}
