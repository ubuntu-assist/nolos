//! Inference variables and unification (`docs/03-type-system.md` §2.2).
//!
//! Four kinds of variable are solved together: types ([`Ty::Infer`]), currencies
//! ([`Cur::Var`]), scales ([`Scale::Var`]) and hold names ([`HoldName::Var`]). A variable is
//! bound at most once; [`Infer::resolve`] rebuilds a type with every solved variable replaced.

use nolos_types::{Cur, HoldName, Scale, Ty, TyCtxt, TyId};

/// Why two types do not unify, from the first difference found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Clash {
    /// Two different currencies (N0301).
    Currency(Cur, Cur),
    /// Two different scales (N0302).
    Scale(Scale, Scale),
    /// Two different rigid hold names (N0107).
    Hold,
    /// Different type constructors (N0312).
    Type,
}

/// The solution tables.
#[derive(Debug, Default)]
pub(crate) struct Infer {
    tys: Vec<Option<TyId>>,
    curs: Vec<Option<Cur>>,
    scales: Vec<Option<Scale>>,
    holds: Vec<Option<HoldName>>,
    rigid: u32,
}

fn next(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Infer {
    pub(crate) fn ty_var(&mut self, tcx: &mut TyCtxt) -> TyId {
        self.tys.push(None);
        tcx.intern(Ty::Infer(next(self.tys.len() - 1)))
    }

    pub(crate) fn cur_var(&mut self) -> Cur {
        self.curs.push(None);
        Cur::Var(next(self.curs.len() - 1))
    }

    pub(crate) fn scale_var(&mut self) -> Scale {
        self.scales.push(None);
        Scale::Var(next(self.scales.len() - 1))
    }

    pub(crate) fn hold_var(&mut self) -> HoldName {
        self.holds.push(None);
        HoldName::Var(next(self.holds.len() - 1))
    }

    /// A fresh rigid hold name: fresh per evaluation site (ADR-0022).
    pub(crate) fn rigid(&mut self) -> HoldName {
        self.rigid += 1;
        HoldName::Rigid(self.rigid - 1)
    }

    pub(crate) fn cur(&self, c: Cur) -> Cur {
        match c {
            Cur::Var(v) => match self.curs.get(v as usize).copied().flatten() {
                Some(c) => self.cur(c),
                None => c,
            },
            c => c,
        }
    }

    pub(crate) fn scale(&self, s: Scale) -> Scale {
        match s {
            Scale::Var(v) => match self.scales.get(v as usize).copied().flatten() {
                Some(s) => self.scale(s),
                None => s,
            },
            s => s,
        }
    }

    pub(crate) fn hold(&self, h: HoldName) -> HoldName {
        match h {
            HoldName::Var(v) => match self.holds.get(v as usize).copied().flatten() {
                Some(h) => self.hold(h),
                None => h,
            },
            h => h,
        }
    }

    /// `ty` with its outermost type variable solved, if it is one.
    pub(crate) fn shallow(&self, tcx: &TyCtxt, ty: TyId) -> TyId {
        match tcx.get(ty) {
            Ty::Infer(v) => match self.tys.get(*v as usize).copied().flatten() {
                Some(t) => self.shallow(tcx, t),
                None => ty,
            },
            _ => ty,
        }
    }

    /// `ty` with every solved variable replaced, recursively.
    pub(crate) fn resolve(&self, tcx: &mut TyCtxt, ty: TyId) -> TyId {
        let ty = self.shallow(tcx, ty);
        let t = tcx.get(ty).clone();
        let r = |me: &Self, tcx: &mut TyCtxt, t: TyId| me.resolve(tcx, t);
        let out = match t {
            Ty::Amount(c, s) => Ty::Amount(self.cur(c), self.scale(s)),
            Ty::Money(c, s) => Ty::Money(self.cur(c), self.scale(s)),
            Ty::Hold(c, h) => Ty::Hold(self.cur(c), self.hold(h)),
            Ty::Collection(d, c, h) => Ty::Collection(d, self.cur(c), self.hold(h)),
            Ty::Remainder(c) => Ty::Remainder(self.cur(c)),
            Ty::Allowance(c) => Ty::Allowance(self.cur(c)),
            Ty::Account(c) => Ty::Account(self.cur(c)),
            Ty::Quote(a, b) => Ty::Quote(self.cur(a), self.cur(b)),
            Ty::Receipt(h) => Ty::Receipt(self.hold(h)),
            Ty::Abort(h) => Ty::Abort(self.hold(h)),
            Ty::HoldProbe(h) => Ty::HoldProbe(self.hold(h)),
            Ty::HoldOutcome(h) => Ty::HoldOutcome(self.hold(h)),
            Ty::Exists(t) => Ty::Exists(r(self, tcx, t)),
            Ty::Outcome(t) => Ty::Outcome(r(self, tcx, t)),
            Ty::Probe(t) => Ty::Probe(r(self, tcx, t)),
            Ty::Option(t) => Ty::Option(r(self, tcx, t)),
            Ty::List(t) => Ty::List(r(self, tcx, t)),
            Ty::Result(a, b) => {
                let a = r(self, tcx, a);
                Ty::Result(a, r(self, tcx, b))
            }
            Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(|t| r(self, tcx, t)).collect()),
            Ty::Record(d, ts) => Ty::Record(d, ts.into_iter().map(|t| r(self, tcx, t)).collect()),
            Ty::Enum(d, ts) => Ty::Enum(d, ts.into_iter().map(|t| r(self, tcx, t)).collect()),
            Ty::Fn {
                params,
                ret,
                effects,
            } => Ty::Fn {
                params: params.into_iter().map(|t| r(self, tcx, t)).collect(),
                ret: r(self, tcx, ret),
                effects,
            },
            _ => return ty,
        };
        tcx.intern(out)
    }

    fn unify_cur(&mut self, a: Cur, b: Cur) -> Result<(), Clash> {
        let (a, b) = (self.cur(a), self.cur(b));
        match (a, b) {
            _ if a == b => Ok(()),
            (Cur::Var(v), c) | (c, Cur::Var(v)) => {
                self.curs[v as usize] = Some(c);
                Ok(())
            }
            _ => Err(Clash::Currency(a, b)),
        }
    }

    pub(crate) fn unify_scale(&mut self, a: Scale, b: Scale) -> Result<(), Clash> {
        let (a, b) = (self.scale(a), self.scale(b));
        match (a, b) {
            _ if a == b => Ok(()),
            (Scale::Var(v), s) | (s, Scale::Var(v)) => {
                self.scales[v as usize] = Some(s);
                Ok(())
            }
            _ => Err(Clash::Scale(a, b)),
        }
    }

    pub(crate) fn unify_hold(&mut self, a: HoldName, b: HoldName) -> Result<(), Clash> {
        let (a, b) = (self.hold(a), self.hold(b));
        match (a, b) {
            _ if a == b => Ok(()),
            (HoldName::Var(v), h) | (h, HoldName::Var(v)) => {
                self.holds[v as usize] = Some(h);
                Ok(())
            }
            _ => Err(Clash::Hold),
        }
    }

    /// Makes `a` and `b` equal, or reports the first difference. [`Ty::Error`] unifies with
    /// anything, so an error is reported once.
    pub(crate) fn unify(&mut self, tcx: &mut TyCtxt, a: TyId, b: TyId) -> Result<(), Clash> {
        let (a, b) = (self.shallow(tcx, a), self.shallow(tcx, b));
        if a == b {
            return Ok(());
        }
        let (ta, tb) = (tcx.get(a).clone(), tcx.get(b).clone());
        match (ta, tb) {
            (Ty::Error, _) | (_, Ty::Error) => Ok(()),
            (Ty::Infer(v), _) => {
                self.tys[v as usize] = Some(b);
                Ok(())
            }
            (_, Ty::Infer(v)) => {
                self.tys[v as usize] = Some(a);
                Ok(())
            }
            (Ty::Amount(c1, s1), Ty::Amount(c2, s2)) | (Ty::Money(c1, s1), Ty::Money(c2, s2)) => {
                self.unify_cur(c1, c2)?;
                self.unify_scale(s1, s2)
            }
            (Ty::Hold(c1, h1), Ty::Hold(c2, h2)) => {
                self.unify_cur(c1, c2)?;
                self.unify_hold(h1, h2)
            }
            (Ty::Collection(r1, c1, h1), Ty::Collection(r2, c2, h2)) => {
                if r1 != r2 {
                    return Err(Clash::Type);
                }
                self.unify_cur(c1, c2)?;
                self.unify_hold(h1, h2)
            }
            (Ty::Remainder(c1), Ty::Remainder(c2))
            | (Ty::Allowance(c1), Ty::Allowance(c2))
            | (Ty::Account(c1), Ty::Account(c2)) => self.unify_cur(c1, c2),
            (Ty::Quote(a1, b1), Ty::Quote(a2, b2)) => {
                self.unify_cur(a1, a2)?;
                self.unify_cur(b1, b2)
            }
            (Ty::Receipt(h1), Ty::Receipt(h2))
            | (Ty::Abort(h1), Ty::Abort(h2))
            | (Ty::HoldProbe(h1), Ty::HoldProbe(h2))
            | (Ty::HoldOutcome(h1), Ty::HoldOutcome(h2)) => self.unify_hold(h1, h2),
            (Ty::Exists(x), Ty::Exists(y))
            | (Ty::Outcome(x), Ty::Outcome(y))
            | (Ty::Probe(x), Ty::Probe(y))
            | (Ty::Option(x), Ty::Option(y))
            | (Ty::List(x), Ty::List(y)) => self.unify(tcx, x, y),
            (Ty::Result(a1, b1), Ty::Result(a2, b2)) => {
                self.unify(tcx, a1, a2)?;
                self.unify(tcx, b1, b2)
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) => self.unify_all(tcx, &xs, &ys),
            (Ty::Record(d1, xs), Ty::Record(d2, ys)) | (Ty::Enum(d1, xs), Ty::Enum(d2, ys))
                if d1 == d2 =>
            {
                self.unify_all(tcx, &xs, &ys)
            }
            (
                Ty::Fn {
                    params: p1,
                    ret: r1,
                    ..
                },
                Ty::Fn {
                    params: p2,
                    ret: r2,
                    ..
                },
            ) => {
                self.unify_all(tcx, &p1, &p2)?;
                self.unify(tcx, r1, r2)
            }
            _ => Err(Clash::Type),
        }
    }

    fn unify_all(&mut self, tcx: &mut TyCtxt, xs: &[TyId], ys: &[TyId]) -> Result<(), Clash> {
        if xs.len() != ys.len() {
            return Err(Clash::Type);
        }
        for (&x, &y) in xs.iter().zip(ys) {
            self.unify(tcx, x, y)?;
        }
        Ok(())
    }
}
