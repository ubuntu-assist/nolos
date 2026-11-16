//! What can only be worked out once every function exists: durability, the values a checkpoint
//! saves, segment numbers, and effects (ADR-0033 decisions 1, 4, 9 and 15).

use std::collections::{BTreeSet, HashMap};

use crate::*;

/// For each block, the values live after each instruction.
pub(crate) struct Liveness {
    /// `after[block][inst]`.
    pub after: Vec<Vec<BTreeSet<ValueId>>>,
}

/// Backward liveness. Block parameters are defined at their block.
pub(crate) fn liveness(f: &Function) -> Liveness {
    let n = f.blocks.len();
    let mut live_in: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for (i, b) in f.blocks.iter().enumerate().rev() {
            let mut live = live_out(b, &live_in);
            for inst in b.insts.iter().rev() {
                for r in &inst.results {
                    live.remove(r);
                }
                inst.each_use(&mut |v| {
                    live.insert(v);
                });
            }
            for p in &b.params {
                live.remove(p);
            }
            if let Some(slot) = live_in.get_mut(i) {
                if *slot != live {
                    *slot = live;
                    changed = true;
                }
            }
        }
    }
    let mut after = Vec::with_capacity(n);
    for b in &f.blocks {
        let mut live = live_out(b, &live_in);
        let mut per_inst = vec![BTreeSet::new(); b.insts.len()];
        for (i, inst) in b.insts.iter().enumerate().rev() {
            if let Some(slot) = per_inst.get_mut(i) {
                let mut now = live.clone();
                for r in &inst.results {
                    now.remove(r);
                }
                *slot = now;
            }
            for r in &inst.results {
                live.remove(r);
            }
            inst.each_use(&mut |v| {
                live.insert(v);
            });
        }
        after.push(per_inst);
    }
    Liveness { after }
}

fn live_out(b: &Block, live_in: &[BTreeSet<ValueId>]) -> BTreeSet<ValueId> {
    let mut live = BTreeSet::new();
    for t in b.term.targets() {
        if let Some(set) = live_in.get(t.block as usize) {
            live.extend(set.iter().copied());
        }
    }
    b.term.each_use(&mut |v| {
        live.insert(v);
    });
    live
}

/// `values` as an operand list.
pub(crate) fn value_list(values: impl Iterator<Item = ValueId>) -> Item {
    Item::List(values.map(Item::Val).collect())
}

/// The linear values in `live`.
pub(crate) fn linear_only<'a>(
    m: &'a Module,
    f: &'a Function,
    live: &'a BTreeSet<ValueId>,
) -> impl Iterator<Item = ValueId> + 'a {
    live.iter()
        .copied()
        .filter(move |&v| f.value_ty(v).is_some_and(|t| m.kind(t) == Kind::Linear))
}

/// The functions a failed split can stop (ADR-0048): those with a `split` or `split_by`, and
/// those calling one of them without a frame. A call to one, without a frame, lists what its
/// caller owns after it (`owned`), so a stop escalates the caller's values too.
pub(crate) fn stoppers(m: &Module) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = m
        .functions
        .iter()
        .filter(|f| {
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(i.op, Op::Split | Op::LedgerSplitBy))
        })
        .map(|f| f.name.clone())
        .collect();
    // The call graph has no cycles (N0701), so this settles in at most its depth.
    loop {
        let mut changed = false;
        for f in &m.functions {
            if out.contains(&f.name) {
                continue;
            }
            let calls = f
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| i.op == Op::Call && i.get("frame").is_none())
                .filter_map(callee)
                .any(|c| out.contains(c));
            if calls {
                out.insert(f.name.clone());
                changed = true;
            }
        }
        if !changed {
            return out;
        }
    }
}

/// The function a `call` names.
pub(crate) fn callee(inst: &Inst) -> Option<&str> {
    match inst.items.first() {
        Some(Item::Call(head, _)) => head.strip_prefix('@'),
        _ => None,
    }
}

fn durability(m: &mut Module) {
    for f in &mut m.functions {
        let checkpoints = f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| i.op == Op::Checkpoint);
        f.durable = match f.kind {
            FnKind::Flow | FnKind::Arm => true,
            FnKind::Fn => checkpoints,
            FnKind::Closure | FnKind::Test => false,
        };
    }
    // The call graph has no cycles (N0701), so this settles in at most its depth.
    loop {
        let durable: BTreeSet<String> = m
            .functions
            .iter()
            .filter(|f| f.durable)
            .map(|f| f.name.clone())
            .collect();
        let mut changed = false;
        for f in m.functions.iter_mut().filter(|f| f.kind == FnKind::Fn) {
            let calls = f
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| i.op == Op::Call)
                .filter_map(callee)
                .any(|c| durable.contains(c));
            if calls && !f.durable {
                f.durable = true;
                changed = true;
            }
        }
        if !changed {
            return;
        }
    }
}

fn frames(m: &mut Module) {
    let durable: BTreeSet<String> = m
        .functions
        .iter()
        .filter(|f| f.durable)
        .map(|f| f.name.clone())
        .collect();
    let stops = stoppers(m);
    let mut functions = std::mem::take(&mut m.functions);
    for f in &mut functions {
        // A test calls a flow as the host does, by invocation: no frame (ADR-0047).
        if f.kind == FnKind::Test {
            continue;
        }
        let live = liveness(f);
        let mut seg = 0;
        for b in 0..f.blocks.len() {
            for i in 0..f.blocks[b].insts.len() {
                let op = f.blocks[b].insts[i].op;
                let framed = op == Op::Call
                    && callee(&f.blocks[b].insts[i]).is_some_and(|c| durable.contains(c));
                if op == Op::Checkpoint {
                    // What is live after the request it protects, which comes next.
                    seg += 1;
                    let saved = live.after[b].get(i + 1).cloned().unwrap_or_default();
                    let inst = &mut f.blocks[b].insts[i];
                    inst.items = vec![Item::Id(format!("seg_{seg}"))];
                    inst.set("live", value_list(saved.iter().copied()));
                } else if framed {
                    seg += 1;
                    let saved = live.after[b][i].clone();
                    let inst = &mut f.blocks[b].insts[i];
                    inst.set("frame", Item::Id(format!("seg_{seg}")));
                    inst.set("live", value_list(saved.iter().copied()));
                } else if op == Op::Call
                    && callee(&f.blocks[b].insts[i]).is_some_and(|c| stops.contains(c))
                {
                    // A callee that can stop: what this caller owns after the call (ADR-0048).
                    let owned: Vec<ValueId> = linear_only(m, f, &live.after[b][i]).collect();
                    let inst = &mut f.blocks[b].insts[i];
                    inst.set("owned", value_list(owned.into_iter()));
                } else if matches!(op, Op::Split | Op::LedgerSplitBy) {
                    let owned: Vec<ValueId> = linear_only(m, f, &live.after[b][i]).collect();
                    let inst = &mut f.blocks[b].insts[i];
                    inst.set("owned", value_list(owned.into_iter()));
                }
            }
        }
    }
    m.functions = functions;
}

pub(crate) fn own_effects(f: &Function) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        match inst.op.effect() {
            Effect::Ledger => {
                out.insert("ledger".to_owned());
            }
            Effect::Rail => {
                if let Some(Item::Call(head, _)) = inst.items.first() {
                    if let Some((rail, _)) = head.rsplit_once("::") {
                        out.insert(format!("rail({rail})"));
                    }
                }
            }
            Effect::Reconcile => {
                out.insert("reconcile".to_owned());
            }
            Effect::Notify => {
                out.insert("notify".to_owned());
            }
            Effect::Journal => {
                out.insert("journal".to_owned());
            }
            Effect::Pure | Effect::Durability => {}
        }
    }
    out
}

/// The functions `f` reaches directly: calls, closures, function values and defer arms.
pub(crate) fn reached(m: &Module, f: &Function) -> Vec<String> {
    fn walk(item: &Item, out: &mut Vec<String>) {
        match item {
            Item::Fun(n) => out.push(n.clone()),
            Item::Call(head, items) => {
                if let Some(n) = head.strip_prefix('@') {
                    out.push(n.to_owned());
                }
                items.iter().for_each(|i| walk(i, out));
            }
            Item::List(items) => items.iter().for_each(|i| walk(i, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        inst.items.iter().for_each(|i| walk(i, &mut out));
        if inst.op == Op::DeferSchedule {
            if let Some(Item::Id(id)) = inst.items.first() {
                for d in m.defers.iter().filter(|d| d.id.to_string() == *id) {
                    out.extend([d.committed.clone(), d.aborted.clone(), d.timeout.clone()]);
                }
            }
        }
    }
    out
}

fn effects(m: &mut Module) {
    let mut sets: HashMap<String, BTreeSet<String>> = m
        .functions
        .iter()
        .map(|f| (f.name.clone(), own_effects(f)))
        .collect();
    let edges: Vec<(String, Vec<String>)> = m
        .functions
        .iter()
        .map(|f| (f.name.clone(), reached(m, f)))
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (name, callees) in &edges {
            let mut extra = BTreeSet::new();
            for c in callees {
                if let Some(set) = sets.get(c) {
                    extra.extend(set.iter().cloned());
                }
            }
            if let Some(set) = sets.get_mut(name) {
                let before = set.len();
                set.extend(extra);
                changed |= set.len() != before;
            }
        }
    }
    for f in &mut m.functions {
        if let Some(set) = sets.remove(&f.name) {
            f.effects = set;
        }
    }
}

/// Fills in everything that depends on the whole module.
pub(crate) fn finish(m: &mut Module) {
    durability(m);
    frames(m);
    effects(m);
}
