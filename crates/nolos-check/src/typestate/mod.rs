//! The typestate of holds and collections (G3, `03` §5, ADR-0041, ADR-0042).
//!
//! The lattice is the powerset of a hold's states, joined by union, tracked per hold or
//! collection local along the CFG. The automaton of `03` §5:
//!
//! ```text
//! δ(Reserved, rail call)          = Pending      δ(Pending, post(Receipt))  = Posted
//! δ(Reserved, void(Reason))       = Voided       δ(Pending, void(Abort))    = Voided
//! δ(Reserved, capture)            = Captured     (Hold only)
//! δ(Reserved, split_by)           = Split        (Hold only; the parts start Reserved)
//! δ(Reserved | Pending, escalate) = Escalated
//! ```
//!
//! There is no `Expired`: expiry is a runtime action (`03` §5, review R3). A written type means
//! `Reserved` (ADR-0023, C1). A `defer reconcile` arm continues the path of its `defer`, so a
//! hold enters each arm in its state there (ADR-0042, M4 decision (g)).
//!
//! On top of the analysis: N0111 ([`pending`], ADR-0041), N0103 and N0108 ([`automaton`]),
//! which the linearity check reports so that one mistake gets one code, and the state N0102
//! names.

mod automaton;
mod pending;

use std::collections::{BTreeMap, HashMap};

use nolos_mir::{
    BlockId, Body, CallArg, Callee, Local, Operand, Place, Rvalue, StmtKind, TerminatorKind,
};
use nolos_span::Span;
use nolos_types::{Ty, TyCtxt};

pub use automaton::{findings, Finding};
pub use pending::pending_stays_local;

/// A set of hold states: an element of the typestate lattice, joined by union.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States(u8);

impl States {
    /// `Reserved`: what any written `Hold` or `Collection` type means (ADR-0023, C1).
    pub const RESERVED: States = States(1);
    /// `Pending`: a rail call has borrowed it.
    pub const PENDING: States = States(2);
    /// `Posted`, by `post` with its `Receipt`.
    pub const POSTED: States = States(4);
    /// `Voided`, by `void`.
    pub const VOIDED: States = States(8);
    /// `Captured` into `Money`.
    pub const CAPTURED: States = States(16);
    /// `Split` into parts.
    pub const SPLIT: States = States(32);
    /// `Escalated` to a person.
    pub const ESCALATED: States = States(64);
    /// The accepting states: after one of these the hold is settled and cannot be used.
    pub const TERMINAL: States = States(4 | 8 | 16 | 32 | 64);

    const NAMES: [(States, &'static str); 7] = [
        (States::RESERVED, "Reserved"),
        (States::PENDING, "Pending"),
        (States::POSTED, "Posted"),
        (States::VOIDED, "Voided"),
        (States::CAPTURED, "Captured"),
        (States::SPLIT, "Split"),
        (States::ESCALATED, "Escalated"),
    ];

    /// The join of the lattice.
    pub fn join(self, other: States) -> States {
        States(self.0 | other.0)
    }

    /// The states in both.
    pub fn meet(self, other: States) -> States {
        States(self.0 & other.0)
    }

    /// The states of `self` outside `other`.
    pub fn without(self, other: States) -> States {
        States(self.0 & !other.0)
    }

    /// Whether `other`'s states are all possible here.
    pub fn contains(self, other: States) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no state is possible.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The states, in the automaton's order, e.g. `Reserved or Pending`.
    pub fn describe(self) -> String {
        let names: Vec<&str> = States::NAMES
            .iter()
            .filter(|(s, _)| self.contains(*s))
            .map(|(_, n)| *n)
            .collect();
        match names.as_slice() {
            [] => "no state".to_owned(),
            [one] => (*one).to_owned(),
            [init @ .., last] => format!("{} or {last}", init.join(", ")),
        }
    }
}

/// The states of each hold or collection local at a point.
pub type Facts = BTreeMap<u32, States>;

/// The states of every hold and collection local at the entry of each reachable block.
pub struct HoldStates {
    entry: HashMap<BlockId, Facts>,
}

impl HoldStates {
    /// The states of `local` when `block` ends, if the block is reachable.
    pub fn at_exit(
        &self,
        body: &Body,
        tcx: &TyCtxt,
        block: BlockId,
        local: Local,
    ) -> Option<States> {
        let mut facts = self.entry.get(&block)?.clone();
        step_block(body, tcx, block, &mut facts, &mut |_, _| {});
        Some(facts.get(&raw(local)).copied().unwrap_or(States::RESERVED))
    }
}

/// A hold or collection local's states at one point of its body, for an editor (ADR-0055).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateAt {
    /// The local.
    pub local: Local,
    /// Where: the use or transition, or the statement that binds it.
    pub span: Span,
    /// Its states there, joined over every path that reaches it.
    pub states: States,
    /// Whether this is where it is bound (its states just after), rather than a use or a
    /// transition (its states just before).
    pub bound: bool,
}

/// The states of each hold and collection local where it is bound, used or transitions: what an
/// editor shows on hover (ADR-0055). A parameter is bound at its name, in `Reserved`.
pub fn states_at(body: &Body, tcx: &TyCtxt) -> Vec<StateAt> {
    let holds = analyze(body, tcx);
    let mut out: Vec<StateAt> = body
        .params
        .iter()
        .filter(|p| is_held(tcx, body.locals[**p].ty))
        .map(|&p| StateAt {
            local: p,
            span: body.locals[p].span,
            states: States::RESERVED,
            bound: true,
        })
        .collect();
    let mut blocks: Vec<BlockId> = holds.entry.keys().copied().collect();
    blocks.sort_by_key(|b| b.into_raw().into_u32());
    for b in blocks {
        let Some(start) = holds.entry.get(&b) else {
            continue;
        };
        let mut facts = start.clone();
        step_block(body, tcx, b, &mut facts, &mut |at, facts| {
            let (local, span, bound) = match at {
                At::Use(l, s) | At::Transition(l, _, s) => (*l, *s, false),
                At::Bound(l, s) => (*l, *s, true),
                At::Assign(..) | At::Call(..) => return,
            };
            let st = facts.get(&raw(local)).copied().unwrap_or(States::RESERVED);
            match out
                .iter_mut()
                .find(|e| e.local == local && e.span == span && e.bound == bound)
            {
                Some(e) => e.states = e.states.join(st),
                None => out.push(StateAt {
                    local,
                    span,
                    states: st,
                    bound,
                }),
            }
        });
    }
    out
}

pub(crate) fn raw(l: Local) -> u32 {
    l.into_raw().into_u32()
}

/// Whether `ty` is a hold or a collection.
pub(crate) fn is_held(tcx: &TyCtxt, ty: nolos_types::TyId) -> bool {
    matches!(tcx.get(ty), Ty::Hold(..) | Ty::Collection(..))
}

/// Whether `ty` is hold-bound evidence, which never leaves its body.
pub(crate) fn is_evidence(tcx: &TyCtxt, ty: nolos_types::TyId) -> bool {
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

/// A transition of the automaton.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    RailCall,
    Post,
    VoidWithAbort,
    VoidWithReason,
    Capture,
    SplitBy,
    Escalate,
}

impl Op {
    /// The states it is defined from.
    pub(crate) fn from(self) -> States {
        match self {
            Op::RailCall | Op::VoidWithReason | Op::Capture | Op::SplitBy => States::RESERVED,
            Op::Post | Op::VoidWithAbort => States::PENDING,
            Op::Escalate => States::RESERVED.join(States::PENDING),
        }
    }

    /// The state it leads to.
    pub(crate) fn to(self) -> States {
        match self {
            Op::RailCall => States::PENDING,
            Op::Post => States::POSTED,
            Op::VoidWithAbort | Op::VoidWithReason => States::VOIDED,
            Op::Capture => States::CAPTURED,
            Op::SplitBy => States::SPLIT,
            Op::Escalate => States::ESCALATED,
        }
    }
}

/// What the walk shows a check: each event, with the facts before it.
pub(crate) enum At<'a> {
    /// An assignment.
    Assign(&'a Place, &'a Rvalue, Span),
    /// A call.
    Call(&'a Callee, &'a [CallArg], Span),
    /// A transition of hold `local`.
    Transition(Local, Op, Span),
    /// Any other use of hold `local`, including an `@copy` read.
    Use(Local, Span),
    /// Hold `local` was just bound: the facts are those after the binding.
    Bound(Local, Span),
}

/// The hold a call acts on, and how, if it is a transition.
fn transition(body: &Body, tcx: &TyCtxt, callee: &Callee, args: &[CallArg]) -> Option<(Local, Op)> {
    let first = match args.first().map(|a| &a.value) {
        Some(Operand::Place(p, _))
            if p.projection.is_empty() && is_held(tcx, body.locals[p.local].ty) =>
        {
            p.local
        }
        _ => return None,
    };
    let op = match callee {
        Callee::Rail(_, op) if op != "expect" && op != "status" => Op::RailCall,
        Callee::Escalate => Op::Escalate,
        Callee::Method(m) => match m.as_str() {
            "post" => Op::Post,
            "capture" => Op::Capture,
            "split_by" => Op::SplitBy,
            "void" => {
                let abort = match args.get(1).map(|a| &a.value) {
                    Some(Operand::Place(p, _)) => {
                        let ty = if p.projection.is_empty() {
                            Some(body.locals[p.local].ty)
                        } else {
                            body.field_tys.get(p).copied()
                        };
                        ty.is_some_and(|t| matches!(tcx.get(t), Ty::Abort(_)))
                    }
                    _ => false,
                };
                if abort {
                    Op::VoidWithAbort
                } else {
                    Op::VoidWithReason
                }
            }
            _ => return None,
        },
        _ => return None,
    };
    Some((first, op))
}

/// Every place an operand of a statement or terminator reads or moves.
fn operand_places<'a>(ops: impl IntoIterator<Item = &'a Operand>) -> Vec<&'a Place> {
    ops.into_iter()
        .filter_map(|o| match o {
            Operand::Place(p, _) => Some(p),
            _ => None,
        })
        .collect()
}

fn rvalue_operands(rv: &Rvalue) -> Vec<&Operand> {
    match rv {
        Rvalue::Use(o) | Rvalue::Unary(_, o) => vec![o],
        Rvalue::Binary(_, a, b) => vec![a, b],
        Rvalue::Tuple(os) | Rvalue::List(os) | Rvalue::Variant(_, os) => os.iter().collect(),
        Rvalue::Str(pieces) => pieces
            .iter()
            .filter_map(|p| match p {
                nolos_mir::StrPiece::Value(o) => Some(o),
                nolos_mir::StrPiece::Text(_) => None,
            })
            .collect(),
        Rvalue::Closure(_) => Vec::new(),
    }
}

/// Runs `b` from `facts`, showing `see` each event before it happens; returns the successors.
pub(crate) fn step_block<'b>(
    body: &'b Body,
    tcx: &TyCtxt,
    b: BlockId,
    facts: &mut Facts,
    see: &mut dyn FnMut(&At<'b>, &Facts),
) -> Vec<BlockId> {
    let held = |l: Local| is_held(tcx, body.locals[l].ty);
    let data = &body.blocks[b];
    for stmt in &data.stmts {
        match &stmt.kind {
            StmtKind::Assign(place, rv) => {
                for p in operand_places(rvalue_operands(rv)) {
                    if held(p.local) {
                        see(&At::Use(p.local, stmt.span), facts);
                    }
                }
                see(&At::Assign(place, rv, stmt.span), facts);
                let l = place.local;
                // A copy of a hold keeps its states, and so does a hold taken back out of an
                // aggregate built from holds (whose facts are the union of theirs). Any other
                // hold, a part of a list or a new one, is a written type's `Reserved`.
                let carried = match rv {
                    Rvalue::Use(Operand::Place(p, _)) => facts.get(&raw(p.local)).copied(),
                    Rvalue::Tuple(ops) | Rvalue::List(ops) | Rvalue::Variant(_, ops) => ops
                        .iter()
                        .filter_map(|o| match o {
                            Operand::Place(p, _) if p.projection.is_empty() && held(p.local) => {
                                Some(
                                    facts
                                        .get(&raw(p.local))
                                        .copied()
                                        .unwrap_or(States::RESERVED),
                                )
                            }
                            _ => None,
                        })
                        .reduce(States::join),
                    _ => None,
                };
                if place.projection.is_empty() {
                    if held(l) {
                        facts.insert(raw(l), carried.unwrap_or(States::RESERVED));
                        see(&At::Bound(l, stmt.span), facts);
                    } else if let Some(st) = carried {
                        facts.insert(raw(l), st);
                    }
                }
            }
            StmtKind::Use(p, _) => {
                if held(p.local) {
                    see(&At::Use(p.local, stmt.span), facts);
                }
            }
            StmtKind::StorageDead(_) => {}
        }
    }
    let term = &data.terminator;
    let mut next = term.kind.successors();
    match &term.kind {
        TerminatorKind::Call {
            callee, args, dest, ..
        } => {
            let t = transition(body, tcx, callee, args);
            for (i, a) in args.iter().enumerate() {
                if let Operand::Place(p, _) = &a.value {
                    let receiver =
                        i == 0 && t.is_some_and(|(l, _)| l == p.local && p.projection.is_empty());
                    if held(p.local) && !receiver {
                        see(&At::Use(p.local, term.span), facts);
                    }
                }
            }
            see(&At::Call(callee, args, term.span), facts);
            if let Some((l, op)) = t {
                see(&At::Transition(l, op, term.span), facts);
                facts.insert(raw(l), op.to());
            }
            if dest.projection.is_empty() && held(dest.local) {
                facts.insert(raw(dest.local), States::RESERVED);
                see(&At::Bound(dest.local, term.span), facts);
            }
        }
        TerminatorKind::Branch { cond, .. } => {
            for p in operand_places([cond]) {
                if held(p.local) {
                    see(&At::Use(p.local, term.span), facts);
                }
            }
        }
        TerminatorKind::Switch { place, .. } => {
            if held(place.local) {
                see(&At::Use(place.local, term.span), facts);
            }
        }
        // Decision (g): the arms continue the path of their `defer`.
        TerminatorKind::Defer { id, .. } => {
            if let Some(d) = body.defers.get(*id) {
                for c in &d.captures {
                    if held(c.local) {
                        see(&At::Use(c.local, term.span), facts);
                    }
                }
                next.push(d.entry);
            }
        }
        _ => {}
    }
    next
}
