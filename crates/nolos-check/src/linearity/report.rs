//! Turning findings into diagnostics: names, the witness path and advice.

use std::collections::HashMap;

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::Package;
use nolos_mir::*;
use nolos_span::Span;
use nolos_typeck::user_type_text;
use nolos_types::{Ty, TyCtxt};

use super::{Finding, Linearity, State};
use crate::dataflow::{edges, Analysis, Edge, Results};
use crate::paths::PathId;
use crate::visit::{stmt_places, terminator_places, PlaceAccess};

/// Turns findings into diagnostics.
pub(super) struct Report<'a> {
    check: &'a Linearity<'a>,
    results: &'a Results<State>,
    package: &'a Package,
    tcx: &'a TyCtxt,
    /// The typestate of holds and collections, for N0102's state (ADR-0042).
    holds: &'a crate::typestate::HoldStates,
}

impl<'a> Report<'a> {
    pub(super) fn new(
        check: &'a Linearity<'a>,
        results: &'a Results<State>,
        package: &'a Package,
        tcx: &'a TyCtxt,
        holds: &'a crate::typestate::HoldStates,
    ) -> Self {
        Self {
            check,
            results,
            package,
            tcx,
            holds,
        }
    }

    fn body(&self) -> &Body {
        self.check.body
    }

    /// `` `hold` ``, `` `hold.1` ``, or `this value` for a temporary, which has no name.
    fn name(&self, path: PathId) -> String {
        let place = self.check.paths.place(path);
        let Some(name) = &self.body().locals[place.local].name else {
            return "this value".to_owned();
        };
        let mut out = format!("`{name}");
        for step in &place.projection {
            match step {
                Projection::Field(f) => {
                    out.push('.');
                    out.push_str(f);
                }
                Projection::Tuple(i) => out.push_str(&format!(".{i}")),
                Projection::Variant(v, i) => out.push_str(&format!(".{v}.{i}")),
            }
        }
        out.push('`');
        out
    }

    fn type_of(&self, path: PathId) -> String {
        match self.check.paths.ty(path) {
            Some(t) => user_type_text(self.tcx, self.package, t),
            None => "value".to_owned(),
        }
    }

    /// Where `path`, or a value it is part of, or a part of it, is moved.
    fn move_site(&self, path: PathId, not: Span) -> Option<Span> {
        let paths = &self.check.paths;
        let related: Vec<PathId> = paths
            .subtree(path)
            .into_iter()
            .chain(paths.ancestors(path))
            .collect();
        let found = |place: &Place| paths.lookup(place).is_some_and(|p| related.contains(&p));
        for block in self.body().reachable() {
            let data = &self.body().blocks[block];
            let mut site = None;
            for stmt in &data.stmts {
                stmt_places(self.body(), stmt, &mut |p, a| {
                    if a == PlaceAccess::Use(UseMode::Move) && found(p) && stmt.span != not {
                        site.get_or_insert(stmt.span);
                    }
                });
            }
            terminator_places(self.body(), &data.terminator, &mut |p, a| {
                if a == PlaceAccess::Use(UseMode::Move) && found(p) && data.terminator.span != not {
                    site.get_or_insert(data.terminator.span);
                }
            });
            if site.is_some() {
                return site;
            }
        }
        None
    }

    fn state_on(&self, block: BlockId, edge: &Edge) -> Option<State> {
        let mut state = self.results.exit(self.body(), self.check, block)?;
        self.check.edge(self.body(), &mut state, edge);
        Some(state)
    }

    fn step(&self, block: BlockId, edge: &Edge) -> Option<String> {
        match (&self.body().blocks[block].terminator.kind, edge) {
            (
                TerminatorKind::Call {
                    callee: Callee::Rail(rail, op),
                    ..
                },
                _,
            ) => {
                let rail = self.package.text(self.package.defs[*rail].name.symbol);
                Some(format!("{rail}::{op}"))
            }
            (_, Edge::Arm { variant, .. }) => Some(variant.clone()),
            (_, Edge::Otherwise { .. }) => Some("otherwise".to_owned()),
            (_, Edge::Branch(value)) => Some(format!("if {value}")),
            (_, Edge::DeferEntry(_)) => Some("reconcile".to_owned()),
            _ => None,
        }
    }

    /// The variant and pattern of the `defer` arm that `block` belongs to: the arm on the
    /// `chain` that led there, or else the only arm that reaches `block`.
    fn arm_of(&self, block: BlockId, chain: &[(BlockId, Edge)]) -> Option<(String, Span)> {
        for defer in &self.body().defers {
            let spans = |variant: &str| {
                defer
                    .arms
                    .iter()
                    .find(|(name, _)| name == variant)
                    .map(|(name, span)| (name.clone(), *span))
            };
            for (from, edge) in chain {
                if let (true, Edge::Arm { variant, .. }) = (*from == defer.entry, edge) {
                    return spans(variant);
                }
            }
            let TerminatorKind::Switch { arms, .. } =
                &self.body().blocks[defer.entry].terminator.kind
            else {
                continue;
            };
            let containing: Vec<&str> = arms
                .iter()
                .filter(|(_, head)| self.reaches(*head, block))
                .map(|(name, _)| name.as_str())
                .collect();
            if let [variant] = containing.as_slice() {
                return spans(variant);
            }
        }
        None
    }

    fn reaches(&self, from: BlockId, to: BlockId) -> bool {
        let mut seen = vec![from];
        let mut i = 0;
        while let Some(&b) = seen.get(i) {
            i += 1;
            if b == to {
                return true;
            }
            for next in self.body().blocks[b].terminator.kind.successors() {
                if !seen.contains(&next) {
                    seen.push(next);
                }
            }
        }
        false
    }

    /// The branches that lead to `block` with `path` still live: a walk backwards from `block`
    /// along edges that carry it, to where it was created. Gives each step's label and the
    /// edges walked.
    fn witness(&self, path: PathId, block: BlockId) -> (Vec<String>, Vec<(BlockId, Edge)>) {
        let body = self.body();
        let mut preds: HashMap<BlockId, Vec<(BlockId, Edge)>> = HashMap::new();
        for b in body.reachable() {
            for (edge, target) in edges(body, &body.blocks[b].terminator.kind) {
                preds.entry(target).or_default().push((b, edge));
            }
        }
        let mut next_on_path: HashMap<BlockId, (BlockId, Edge)> = HashMap::new();
        let mut queue = vec![block];
        let mut start = block;
        let mut i = 0;
        'search: while let Some(&b) = queue.get(i) {
            i += 1;
            for (pred, edge) in preds.get(&b).into_iter().flatten() {
                if *pred == block || next_on_path.contains_key(pred) {
                    continue;
                }
                let carried = self
                    .state_on(*pred, edge)
                    .is_some_and(|s| s.live.contains(path.index()));
                if !carried {
                    continue;
                }
                next_on_path.insert(*pred, (b, edge.clone()));
                let held_on_entry = self
                    .results
                    .entry(*pred)
                    .is_some_and(|s| s.live.contains(path.index()));
                if !held_on_entry {
                    start = *pred;
                    break 'search;
                }
                start = *pred;
                queue.push(*pred);
            }
        }
        let mut steps = Vec::new();
        let mut chain = Vec::new();
        let mut cur = start;
        while let Some((next, edge)) = next_on_path.get(&cur) {
            steps.extend(self.step(cur, edge));
            chain.push((cur, edge.clone()));
            cur = *next;
        }
        (steps, chain)
    }

    fn advice(&self, path: PathId) -> String {
        let place = self.check.paths.place(path);
        if self.check.lists.contains(&place.local) {
            return "the elements not yet visited would be dropped: settle the current element \
                    (`void` or `escalate` it) instead of leaving the loop, and do any `?` before \
                    the loop"
                .to_owned();
        }
        let ty = self.check.paths.ty(path).map(|t| self.tcx.get(t).clone());
        match ty {
            Some(Ty::Hold(..) | Ty::Collection(..)) => {
                "`post`, `void` or `escalate` it on every path".to_owned()
            }
            Some(Ty::Money(..)) => "`credit` it, or return it from a `fn`".to_owned(),
            Some(Ty::Remainder(_)) => {
                "`credit` it, add it to a part with `into_money()`, or `absorb_into` an account"
                    .to_owned()
            }
            Some(Ty::Receipt(_) | Ty::Abort(_) | Ty::HoldProbe(_) | Ty::Probe(_)) => {
                "settle the hold with this evidence, or pass it to `escalate`".to_owned()
            }
            _ => "use it on every path; a linear value cannot be dropped".to_owned(),
        }
    }

    pub(super) fn diagnostic(&self, finding: &Finding) -> Diagnostic {
        match finding {
            Finding::UseAfterMove {
                path,
                span,
                deferred: true,
            } => {
                let name = self.name(*path);
                let mut d = Diagnostic::error(
                    codes::N0104,
                    format!("{name} was moved into a defer block"),
                    Label::new(*span, "used here, after the move"),
                    "a `defer` owns what its arms use, and the probe it reconciles; settle the \
                     value in the arms, and do not use it elsewhere"
                        .to_owned(),
                );
                if let Some(site) = self.move_site(*path, *span) {
                    d = d.with_secondary(Label::new(site, "moved here"));
                }
                d
            }
            Finding::UseAfterMove { path, span, .. } => {
                let name = self.name(*path);
                let mut d = Diagnostic::error(
                    codes::N0101,
                    format!("{name} is used after a move"),
                    Label::new(*span, "used here, on a path where it was moved"),
                    format!(
                        "a `{}` is used at most once; `@copy` fields are reads, so take what you \
                         need before moving it",
                        self.type_of(*path)
                    ),
                );
                if let Some(site) = self.move_site(*path, *span) {
                    d = d.with_secondary(Label::new(site, "moved here"));
                }
                d
            }
            Finding::Dropped {
                path,
                span,
                block,
                maybe,
            } => {
                let (name, ty) = (self.name(*path), self.type_of(*path));
                let named = name != "this value";
                // Decision (e): for a hold or collection, the state it may end in.
                let place = self.check.paths.place(*path);
                let held = place.projection.is_empty()
                    && matches!(
                        self.tcx.get(self.body().locals[place.local].ty),
                        Ty::Hold(..) | Ty::Collection(..)
                    );
                let open = held
                    .then(|| {
                        self.holds
                            .at_exit(self.body(), self.tcx, *block, place.local)
                    })
                    .flatten()
                    .map(|s| s.without(crate::typestate::States::TERMINAL))
                    .filter(|s| !s.is_empty());
                let message = match (open, *maybe, named) {
                    (Some(s), _, _) => format!(
                        "`{ty}` {name} may reach end of flow in state {}",
                        s.describe()
                    ),
                    (None, true, _) => format!("{name} of type `{ty}` is moved on some paths only"),
                    (None, false, true) => format!("linear value {name} of type `{ty}` is dropped"),
                    (None, false, false) => format!("this linear value of type `{ty}` is dropped"),
                };
                let binding = self.body().locals[self.check.paths.place(*path).local].span;
                let (mut steps, chain) = self.witness(*path, *block);
                // A scope's end covers the whole block, so point at the value itself. An arm's
                // end or a `return` does not contain it, and says more.
                let scope_end = span.start <= binding.start && binding.end <= span.end;
                let d = if let Some((variant, arm)) = self.arm_of(*block, &chain) {
                    // A value created in the arm has no earlier branch to show.
                    if steps.is_empty() {
                        steps = vec!["reconcile".to_owned(), variant];
                    }
                    let d = Diagnostic::error(
                        codes::N0102,
                        message,
                        Label::new(arm, format!("on this path {name} is never used")),
                        self.advice(*path),
                    );
                    if arm.start <= binding.start && binding.end <= arm.end {
                        d
                    } else {
                        d.with_secondary(Label::new(binding, "created here"))
                    }
                } else if scope_end {
                    Diagnostic::error(
                        codes::N0102,
                        message,
                        Label::new(binding, "never used on this path"),
                        self.advice(*path),
                    )
                } else {
                    Diagnostic::error(
                        codes::N0102,
                        message,
                        Label::new(*span, "dropped at the end of this path"),
                        self.advice(*path),
                    )
                    .with_secondary(Label::new(binding, "created here"))
                };
                d.with_path(steps)
            }
            Finding::Shadowed { local, hidden } => {
                let data = &self.body().locals[*local];
                let name = data.name.clone().unwrap_or_default();
                Diagnostic::error(
                    codes::N0105,
                    format!("shadowing live linear binding `{name}`"),
                    Label::new(data.span, "hides a value nobody has used"),
                    "use or settle the old value first, or choose another name".to_owned(),
                )
                .with_secondary(Label::new(self.body().locals[*hidden].span, "bound here"))
            }
            Finding::MovedInLoop { path, span } => {
                let name = self.name(*path);
                Diagnostic::error(
                    codes::N0106,
                    format!("linear value {name} moved inside a loop"),
                    Label::new(*span, "moved here, on every iteration"),
                    "a value from outside a loop can only be moved once; move it before or after \
                     the loop"
                        .to_owned(),
                )
            }
        }
    }
}
