//! The typestate of holds and collections (G3, `03` §5), and N0111 (ADR-0023, ADR-0041).
//!
//! The lattice is the powerset of a hold's states, joined by union. M4's first item, **Pending
//! stays local**, needs only `Reserved` and `Pending`: a rail call borrows its hold or collection
//! and makes it `Pending` on that path (`03` §4). The Typestate item extends [`States`] with the
//! other states of the automaton (`Posted`, `Voided`, `Captured`, `Split`, `Escalated`) and adds
//! N0102 with the state and N0103 on top of the same analysis.
//!
//! A `defer reconcile` arm continues the path of its `defer`, so a captured hold enters each arm
//! in the state it had there (`Pending` after `Unknown`; M4 decision (g)).
//!
//! **N0111.** A `Pending` hold or collection, and hold-bound evidence (`Receipt<ι>`,
//! `Abort<ι>`, `Probe<ι>`, `Outcome<ι>`, by type), may not leave the body: no `fn` or `flow`
//! argument, no `return`, no tuple, record, list or variant. Moving one into another local, a
//! `post`, `void`, `escalate`, a `defer` capture or header, `status`, or a `match` keeps it
//! here (ADR-0041). Values bound in match arms are evidence, so they stay local too.

use std::collections::{BTreeMap, HashMap};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::Package;
use nolos_mir::{
    BlockId, Body, Callee, Local, Mir, Operand, Place, Rvalue, StmtKind, TerminatorKind, UseMode,
};
use nolos_span::Span;
use nolos_types::{Ty, TyCtxt};

/// A set of hold states: an element of the typestate lattice, joined by union.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States(u8);

impl States {
    /// `Reserved`: what any written `Hold` or `Collection` type means (ADR-0023, C1).
    pub const RESERVED: States = States(1);
    /// `Pending`: a rail call has borrowed it.
    pub const PENDING: States = States(2);

    /// The join of the lattice.
    pub fn join(self, other: States) -> States {
        States(self.0 | other.0)
    }

    /// Whether `other`'s states are all possible here.
    pub fn contains(self, other: States) -> bool {
        self.0 & other.0 == other.0
    }
}

/// The states of each hold or collection local at a point.
type Facts = BTreeMap<u32, States>;

/// The states of every hold and collection local at the entry of each reachable block.
pub struct HoldStates {
    entry: HashMap<BlockId, Facts>,
}

fn raw(l: Local) -> u32 {
    l.into_raw().into_u32()
}

/// Whether `ty` is a hold or a collection.
fn is_held(tcx: &TyCtxt, ty: nolos_types::TyId) -> bool {
    matches!(tcx.get(ty), Ty::Hold(..) | Ty::Collection(..))
}

/// Whether `ty` is hold-bound evidence, which never leaves its body.
fn is_evidence(tcx: &TyCtxt, ty: nolos_types::TyId) -> bool {
    matches!(
        tcx.get(ty),
        Ty::Receipt(_) | Ty::Abort(_) | Ty::HoldProbe(_) | Ty::HoldOutcome(_)
    )
}

/// The analysis over one body.
pub fn analyze(body: &Body, tcx: &TyCtxt) -> HoldStates {
    let mut start = Facts::new();
    for &p in &body.params {
        if is_held(tcx, body.locals[p].ty) {
            start.insert(raw(p), States::RESERVED);
        }
    }
    let mut entry: HashMap<BlockId, Facts> = HashMap::new();
    entry.insert(body.entry, start);
    let mut work = vec![body.entry];
    while let Some(b) = work.pop() {
        let mut facts = entry[&b].clone();
        let next = step_block(body, tcx, b, &mut facts, &mut |_, _| {});
        for s in next {
            let existed = entry.contains_key(&s);
            let e = entry.entry(s).or_default();
            let before = e.clone();
            for (l, st) in &facts {
                let joined = e.get(l).map_or(*st, |x| x.join(*st));
                e.insert(*l, joined);
            }
            if (!existed || *e != before) && !work.contains(&s) {
                work.push(s);
            }
        }
    }
    HoldStates { entry }
}

/// What the walk shows the check: each statement or terminator, with the facts before it.
enum At<'a> {
    Assign(&'a Place, &'a Rvalue, Span),
    Call(&'a Callee, &'a [nolos_mir::CallArg], Span),
}

/// Runs `b` from `facts`, calling `see` before each assignment and call; returns its successors.
fn step_block<'b>(
    body: &'b Body,
    tcx: &TyCtxt,
    b: BlockId,
    facts: &mut Facts,
    see: &mut dyn FnMut(&At<'b>, &Facts),
) -> Vec<BlockId> {
    let data = &body.blocks[b];
    for stmt in &data.stmts {
        if let StmtKind::Assign(place, rv) = &stmt.kind {
            see(&At::Assign(place, rv, stmt.span), facts);
            let l = place.local;
            if place.projection.is_empty() && is_held(tcx, body.locals[l].ty) {
                // A copy of another whole hold local keeps its states; anything else (a part of
                // an aggregate, a new hold) is a written type's `Reserved` (ADR-0023, C1).
                let st = match rv {
                    Rvalue::Use(Operand::Place(p, _)) if p.projection.is_empty() => facts
                        .get(&raw(p.local))
                        .copied()
                        .unwrap_or(States::RESERVED),
                    _ => States::RESERVED,
                };
                facts.insert(raw(l), st);
            }
        }
    }
    let term = &data.terminator;
    let mut next = term.kind.successors();
    match &term.kind {
        TerminatorKind::Call {
            callee, args, dest, ..
        } => {
            see(&At::Call(callee, args, term.span), facts);
            if let Callee::Rail(_, op) = callee {
                if op != "expect" && op != "status" {
                    if let Some(Operand::Place(p, _)) = args.first().map(|a| &a.value) {
                        if p.projection.is_empty() {
                            facts.insert(raw(p.local), States::PENDING);
                        }
                    }
                }
            }
            if dest.projection.is_empty() && is_held(tcx, body.locals[dest.local].ty) {
                facts.insert(raw(dest.local), States::RESERVED);
            }
        }
        // Decision (g): the arms continue the path of their `defer`.
        TerminatorKind::Defer { id, .. } => {
            if let Some(d) = body.defers.get(*id) {
                next.push(d.entry);
            }
        }
        _ => {}
    }
    next
}

/// N0111 in every body of `mir`.
pub fn pending_stays_local(_package: &Package, mir: &Mir, tcx: &TyCtxt) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (_, body) in mir.bodies.iter() {
        let states = analyze(body, tcx);
        let mut blocks: Vec<BlockId> = states.entry.keys().copied().collect();
        blocks.sort_by_key(|b| b.into_raw().into_u32());
        let mut found: Vec<(Span, String, &'static str)> = Vec::new();
        for b in blocks {
            let mut facts = states.entry[&b].clone();
            step_block(body, tcx, b, &mut facts, &mut |at, facts| {
                let local = |op: &Operand| -> Option<String> {
                    let Operand::Place(p, UseMode::Move) = op else {
                        return None;
                    };
                    let ty = if p.projection.is_empty() {
                        body.locals[p.local].ty
                    } else {
                        *body.field_tys.get(p)?
                    };
                    let pending = p.projection.is_empty()
                        && is_held(tcx, ty)
                        && facts
                            .get(&raw(p.local))
                            .is_some_and(|s| s.contains(States::PENDING));
                    (pending || is_evidence(tcx, ty)).then(|| {
                        body.locals[p.local]
                            .name
                            .clone()
                            .map_or_else(|| "this value".to_owned(), |n| format!("`{n}`"))
                    })
                };
                match at {
                    At::Assign(place, rv, span) => {
                        let (ops, how): (Vec<&Operand>, &'static str) = match rv {
                            Rvalue::Tuple(ops) | Rvalue::List(ops) | Rvalue::Variant(_, ops) => {
                                (ops.iter().collect(), "stored")
                            }
                            Rvalue::Use(op) if place.local == body.ret => (vec![op], "returned"),
                            Rvalue::Use(op) if !place.projection.is_empty() => (vec![op], "stored"),
                            _ => (Vec::new(), ""),
                        };
                        for op in ops {
                            if let Some(name) = local(op) {
                                found.push((*span, name, how));
                            }
                        }
                    }
                    At::Call(callee, args, span) => {
                        if matches!(callee, Callee::Def(_) | Callee::Value(_)) {
                            for a in args.iter() {
                                if let Some(name) = local(&a.value) {
                                    found.push((*span, name, "passed"));
                                }
                            }
                        }
                    }
                }
            });
        }
        found.sort_by_key(|(s, ..)| (s.start, s.end));
        found.dedup_by_key(|(s, n, _)| (*s, n.clone()));
        for (span, name, how) in found {
            out.push(Diagnostic::error(
                codes::N0111,
                format!(
                    "`Pending` hold or its evidence {name} cannot be {how}; settle it here with \
                     `post`, `void`, `escalate` or `defer reconcile`"
                ),
                Label::new(span, format!("{how} here")),
                "once a rail call has made a hold `Pending`, the hold and its `Receipt`, `Abort`, \
                 `Probe` or `Outcome` stay in this body: pass Copy data such as amounts and ids \
                 instead (ADR-0023, ADR-0041)",
            ));
        }
    }
    out
}
