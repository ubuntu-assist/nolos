//! N0608 (ADR-0043): a `Pin` is never persisted, so it may not be live across a checkpoint.
//!
//! A checkpoint stores what a durable flow needs after a network wait: a rail call (including
//! `status`), `fx::quote`, or a call to a durable function (one that reaches either). A `Pin`
//! still needed after one would have to be written to the database to survive a crash, which
//! ADR-0026 forbids. The check is a backward liveness of `Pin` locals over MIR.

use std::collections::{BTreeSet, HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, Package};
use nolos_mir::{
    BlockId, Body, Callee, Local, Mir, Operand, Rvalue, StmtKind, StrPiece, TerminatorKind,
};
use nolos_types::{Ty, TyCtxt};

/// The bodies that wait on the network, directly or through a call.
fn durable(mir: &Mir) -> HashSet<DefId> {
    let bodies: Vec<&Body> = mir.bodies.iter().map(|(_, b)| b).collect();
    let direct = |b: &Body| {
        b.reachable().into_iter().any(|blk| {
            matches!(&b.blocks[blk].terminator.kind, TerminatorKind::Call { callee, .. }
                if network(callee))
        })
    };
    let mut out: HashSet<DefId> = bodies
        .iter()
        .filter(|b| direct(b))
        .map(|b| b.owner)
        .collect();
    // Callers of durable bodies are durable; recursion is forbidden (N0701), so this ends.
    loop {
        let before = out.len();
        for b in &bodies {
            if out.contains(&b.owner) {
                continue;
            }
            let calls = b.reachable().into_iter().any(|blk| {
                matches!(&b.blocks[blk].terminator.kind, TerminatorKind::Call { callee: Callee::Def(d), .. }
                    if out.contains(d))
            });
            if calls {
                out.insert(b.owner);
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// A rail request (any operation but `expect`) or an FX quote.
fn network(callee: &Callee) -> bool {
    match callee {
        Callee::Rail(_, op) => op != "expect",
        Callee::Builtin(name) => name == "fx::quote",
        _ => false,
    }
}

fn operands(o: &Operand, out: &mut Vec<Local>) {
    if let Operand::Place(p, _) = o {
        out.push(p.local);
    }
}

/// The locals a block reads, before each terminator, in order.
fn uses_of_rvalue(rv: &Rvalue, out: &mut Vec<Local>) {
    match rv {
        Rvalue::Use(o) | Rvalue::Unary(_, o) => operands(o, out),
        Rvalue::Binary(_, a, b) => {
            operands(a, out);
            operands(b, out);
        }
        Rvalue::Tuple(os) | Rvalue::List(os) | Rvalue::Variant(_, os) => {
            for o in os {
                operands(o, out);
            }
        }
        Rvalue::Str(ps) => {
            for p in ps {
                if let StrPiece::Value(o) = p {
                    operands(o, out);
                }
            }
        }
        Rvalue::Closure(_) => {}
    }
}

/// N0608 in every body of `mir`.
pub fn check(_package: &Package, mir: &Mir, tcx: &TyCtxt) -> Vec<Diagnostic> {
    let waits = durable(mir);
    let mut out = Vec::new();
    for (_, body) in mir.bodies.iter() {
        let pin = |l: Local| matches!(tcx.get(body.locals[l].ty), Ty::Pin);
        if !body.locals.iter().any(|(l, _)| pin(l)) {
            continue;
        }
        let blocks = body.reachable();
        // Successors, with each `defer`'s arms continuing its path.
        let succ = |b: BlockId| {
            let kind = &body.blocks[b].terminator.kind;
            let mut s = kind.successors();
            if let TerminatorKind::Defer { id, .. } = kind {
                s.extend(body.defers.get(*id).map(|d| d.entry));
            }
            s
        };
        // Live Pin locals at the start of each block: a backward fixpoint.
        let mut live_in: HashMap<BlockId, BTreeSet<u32>> = HashMap::new();
        let transfer = |b: BlockId, mut live: BTreeSet<u32>| -> BTreeSet<u32> {
            let data = &body.blocks[b];
            let mut uses = Vec::new();
            if let TerminatorKind::Call { args, .. } = &data.terminator.kind {
                for a in args {
                    operands(&a.value, &mut uses);
                }
            }
            if let TerminatorKind::Defer { id, .. } = &data.terminator.kind {
                if let Some(d) = body.defers.get(*id) {
                    uses.extend(d.captures.iter().map(|c| c.local));
                }
            }
            for l in uses {
                if pin(l) {
                    live.insert(l.into_raw().into_u32());
                }
            }
            for stmt in data.stmts.iter().rev() {
                match &stmt.kind {
                    StmtKind::Assign(place, rv) => {
                        if place.projection.is_empty() {
                            live.remove(&place.local.into_raw().into_u32());
                        }
                        let mut uses = Vec::new();
                        uses_of_rvalue(rv, &mut uses);
                        for l in uses {
                            if pin(l) {
                                live.insert(l.into_raw().into_u32());
                            }
                        }
                    }
                    StmtKind::Use(p, _) => {
                        if pin(p.local) {
                            live.insert(p.local.into_raw().into_u32());
                        }
                    }
                    StmtKind::StorageDead(_) => {}
                }
            }
            live
        };
        loop {
            let mut changed = false;
            for &b in blocks.iter().rev() {
                let mut out_set = BTreeSet::new();
                for s in succ(b) {
                    out_set.extend(live_in.get(&s).cloned().unwrap_or_default());
                }
                let new = transfer(b, out_set);
                if live_in.get(&b) != Some(&new) {
                    live_in.insert(b, new);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // At each network boundary, a Pin live after it would be persisted.
        let mut reported = BTreeSet::new();
        for &b in &blocks {
            let TerminatorKind::Call { callee, .. } = &body.blocks[b].terminator.kind else {
                continue;
            };
            let boundary = network(callee) || matches!(callee, Callee::Def(d) if waits.contains(d));
            if !boundary {
                continue;
            }
            let mut after = BTreeSet::new();
            for s in succ(b) {
                after.extend(live_in.get(&s).cloned().unwrap_or_default());
            }
            for l in after {
                if !reported.insert(l) {
                    continue;
                }
                let local = body
                    .locals
                    .iter()
                    .find(|(id, _)| id.into_raw().into_u32() == l)
                    .map(|(_, d)| d);
                let name = local
                    .and_then(|d| d.name.clone())
                    .map_or_else(|| "this PIN".to_owned(), |n| format!("`{n}`"));
                let span = body.blocks[b].terminator.span;
                let mut d = Diagnostic::error(
                    codes::N0608,
                    format!("PIN {name} is still needed after a checkpoint, which would persist it"),
                    Label::new(span, "a network wait: the flow is checkpointed here"),
                    "a PIN is never written anywhere (ADR-0026): use it before the rail call, quote \
                     or durable call, or ask for it again after (ADR-0043)"
                        .to_owned(),
                );
                if let Some(local) = local {
                    d = d.with_secondary(Label::new(local.span, "bound here"));
                }
                out.push(d);
            }
        }
    }
    out
}
