//! N0112 (`03` §2.2, ADR-0023): a list whose elements hold a hold or collection may pair it
//! only with Copy values, and a list of linear values may not contain another. Checked on every
//! expression's resolved type, so inferred lists are covered as well as written ones.

use std::collections::HashSet;

use nolos_diagnostics::codes;
use nolos_types::{Kind, Ty, TyId};

use crate::Checker;

impl Checker<'_> {
    /// Reports N0112 once per body and offending list type, at its first expression.
    pub(crate) fn list_rules(&mut self) {
        let bodies: Vec<_> = self
            .out
            .bodies
            .iter()
            .map(|(b, t)| {
                (
                    b,
                    t.exprs.iter().map(|(e, ty)| (e, *ty)).collect::<Vec<_>>(),
                )
            })
            .collect();
        for (body, exprs) in bodies {
            let mut seen = HashSet::new();
            for (e, ty) in exprs {
                let Some(problem) = self.list_problem(ty) else {
                    continue;
                };
                if !seen.insert(problem.0) {
                    continue;
                }
                let span = self.p.bodies[body].exprs[e].span;
                let shown = self.show(problem.0);
                self.error(
                    codes::N0112,
                    span,
                    format!("list `{shown}` {}", problem.1),
                    "this list",
                    "a list of holds pairs each hold only with Copy values, such as a record of \
                     ids and amounts, and lists of linear values do not nest (ADR-0023)"
                        .to_owned(),
                );
            }
        }
    }

    /// The first list type inside `ty` that breaks a rule, and how.
    fn list_problem(&mut self, ty: TyId) -> Option<(TyId, &'static str)> {
        match self.tcx.get(ty).clone() {
            Ty::List(elem) => {
                let inner = self.unexist(elem);
                if self.holds_hold(inner) && self.non_copy_besides_holds(inner) {
                    return Some((ty, "pairs a hold with a value that is not Copy"));
                }
                if self.tcx.kind(inner) != Kind::Copy && self.contains_linear_list(inner) {
                    return Some((ty, "nests a list of linear values in another"));
                }
                self.list_problem(elem)
            }
            Ty::Exists(t) | Ty::Option(t) => self.list_problem(t),
            Ty::Result(a, b) => self.list_problem(a).or_else(|| self.list_problem(b)),
            Ty::Tuple(ts) => ts.into_iter().find_map(|t| self.list_problem(t)),
            _ => None,
        }
    }

    fn unexist(&self, t: TyId) -> TyId {
        match self.tcx.get(t) {
            Ty::Exists(inner) => self.unexist(*inner),
            _ => t,
        }
    }

    /// Whether `t` is a hold or collection, or a tuple with one among its components.
    fn holds_hold(&self, t: TyId) -> bool {
        match self.tcx.get(self.unexist(t)) {
            Ty::Hold(..) | Ty::Collection(..) => true,
            Ty::Tuple(ts) => ts.clone().into_iter().any(|c| self.holds_hold(c)),
            _ => false,
        }
    }

    /// Whether a component of `t` other than its holds is not Copy.
    fn non_copy_besides_holds(&mut self, t: TyId) -> bool {
        let t = self.unexist(t);
        match self.tcx.get(t).clone() {
            Ty::Hold(..) | Ty::Collection(..) => false,
            Ty::Tuple(ts) => ts.into_iter().any(|c| self.non_copy_besides_holds(c)),
            _ => self.tcx.kind(t) != Kind::Copy,
        }
    }

    /// Whether `t` contains a list whose elements are not Copy.
    fn contains_linear_list(&mut self, t: TyId) -> bool {
        match self.tcx.get(t).clone() {
            Ty::List(e) => self.tcx.kind(e) != Kind::Copy,
            Ty::Exists(x) | Ty::Option(x) => self.contains_linear_list(x),
            Ty::Result(a, b) => self.contains_linear_list(a) || self.contains_linear_list(b),
            Ty::Tuple(ts) => ts.into_iter().any(|c| self.contains_linear_list(c)),
            _ => false,
        }
    }
}
