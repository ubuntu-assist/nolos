//! `Ty`, `Kind`, the ISO 4217 currency table and unification.
//!
//! [`Ty`] covers every type of `docs/03-type-system.md` §2.1. Currency and scale are
//! **type-level constants** ([`Cur`], [`Scale`]): `Amount<XAF, 0>` and `Amount<XAF, 2>` are
//! different types, and money never passes through a number type. Types are interned in a
//! [`TyCtxt`]: structurally equal types get the same [`TyId`], so comparing ids compares
//! types. [`TyCtxt::kind`] gives each type its kind, Copy, Affine or Linear (§2.3).
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

mod kind;
#[cfg(test)]
mod tests;
mod ty;

use std::collections::HashMap;

use nolos_hir::DefId;

/// The ISO 4217 table, owned by the leaf crate `nolos-currency` (ADR-0012).
pub use nolos_currency as currency;

pub use kind::Kind;
pub use ty::*;

/// The field types of a record or the payload types of an enum's variants, written in terms
/// of the declaration's generic parameters ([`Ty::Param`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdtDef {
    /// `type R<…> = { f: T, … }`: the field types in order.
    Record(Vec<TyId>),
    /// `type E<…> = A | B(T, …)`: each variant's payload types.
    Enum(Vec<Vec<TyId>>),
}

/// Owns every type: the interner, and the definitions of the package's records and enums.
#[derive(Debug, Default)]
pub struct TyCtxt {
    ids: HashMap<Ty, TyId>,
    tys: Vec<Ty>,
    adts: HashMap<DefId, AdtDef>,
}

impl TyCtxt {
    /// An empty context.
    pub fn new() -> Self {
        Self::default()
    }

    /// The id of `ty`, adding it if it is new. A function's effects are sorted and
    /// deduplicated first, so the same row always interns the same way.
    pub fn intern(&mut self, mut ty: Ty) -> TyId {
        if let Ty::Fn { effects, .. } = &mut ty {
            effects.sort();
            effects.dedup();
        }
        if let Some(&id) = self.ids.get(&ty) {
            return id;
        }
        // Types are interned per package; a package never holds u32::MAX distinct types.
        let id = TyId(u32::try_from(self.tys.len()).unwrap_or(u32::MAX));
        self.tys.push(ty.clone());
        self.ids.insert(ty, id);
        id
    }

    /// The type `id`. Ids come from this context, so the lookup always succeeds; an id from
    /// another context yields [`Ty::Error`].
    pub fn get(&self, id: TyId) -> &Ty {
        self.tys.get(id.0 as usize).unwrap_or(&Ty::Error)
    }

    /// The unit type `()`.
    pub fn unit(&mut self) -> TyId {
        self.intern(Ty::Tuple(Vec::new()))
    }

    /// Records the fields (or variant payloads) of the record or enum `def`.
    pub fn define_adt(&mut self, def: DefId, adt: AdtDef) {
        self.adts.insert(def, adt);
    }

    /// The definition of the record or enum `def`, if it was given.
    pub fn adt(&self, def: DefId) -> Option<&AdtDef> {
        self.adts.get(&def)
    }

    /// `ty` with each [`Ty::Param`]`(i)` replaced by `args[i]`.
    pub fn subst(&mut self, ty: TyId, args: &[TyId]) -> TyId {
        let t = self.get(ty).clone();
        let s = |me: &mut Self, t: TyId| me.subst(t, args);
        let out = match t {
            Ty::Param(i) => return args.get(i as usize).copied().unwrap_or(ty),
            Ty::Exists(b) => Ty::Exists(s(self, b)),
            Ty::Outcome(t) => Ty::Outcome(s(self, t)),
            Ty::Probe(t) => Ty::Probe(s(self, t)),
            Ty::Result(a, b) => {
                let a = s(self, a);
                Ty::Result(a, s(self, b))
            }
            Ty::Option(t) => Ty::Option(s(self, t)),
            Ty::List(t) => Ty::List(s(self, t)),
            Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(|t| s(self, t)).collect()),
            Ty::Record(d, ts) => Ty::Record(d, ts.into_iter().map(|t| s(self, t)).collect()),
            Ty::Enum(d, ts) => Ty::Enum(d, ts.into_iter().map(|t| s(self, t)).collect()),
            Ty::Fn {
                params,
                ret,
                effects,
            } => Ty::Fn {
                params: params.into_iter().map(|t| s(self, t)).collect(),
                ret: s(self, ret),
                effects,
            },
            _ => return ty,
        };
        self.intern(out)
    }
}
