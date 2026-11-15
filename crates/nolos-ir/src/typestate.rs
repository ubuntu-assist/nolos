//! Rule 4 (`docs/05-ir.md` §4, ADR-0042): holds follow the automaton of `03` §5, including
//! `Pending`. A value is `Pending` once a `rail.call` borrowed it, on some path (the dataflow of
//! rule 8), or when it is an arm's parameter captured `Pending` at its `defer.schedule`
//! (decision (g)). Then:
//! - `ledger.post` and the evidence form of `ledger.void` only from `Pending`;
//! - the voluntary `ledger.void` (with a `Reason`), `ledger.capture` and `ledger.split_by` only
//!   from `Reserved`, and the last two only on a `Hold`;
//! - at most one `rail.call` per hold: a second one on a `Pending` hold is wrong.
//!
//! A use after a terminal transition is rule 3 here: those instructions consume the hold.

use std::collections::{BTreeSet, HashMap};

use crate::pending::{pending_at_entry, pending_from, pending_step};
use crate::*;

fn value(item: Option<&Item>) -> Option<ValueId> {
    match item {
        Some(Item::Val(v)) => Some(*v),
        _ => None,
    }
}

/// For each arm, which parameters are captured `Pending` at some `defer.schedule`.
fn pending_arm_params(m: &Module) -> HashMap<String, BTreeSet<usize>> {
    let mut out: HashMap<String, BTreeSet<usize>> = HashMap::new();
    for f in &m.functions {
        let entry = pending_at_entry(f);
        for (b, start) in &entry {
            let mut pending = start.clone();
            for inst in &f.blocks[*b].insts {
                if inst.op == Op::DeferSchedule {
                    let defer = match inst.items.first() {
                        Some(Item::Id(id)) => m.defers.iter().find(|d| d.id.to_string() == *id),
                        _ => None,
                    };
                    if let (Some(d), Some(Item::List(captured))) = (defer, inst.get("captured")) {
                        for (i, c) in captured.iter().enumerate() {
                            if matches!(c, Item::Val(v) if pending.contains(v)) {
                                for arm in [&d.committed, &d.aborted, &d.timeout] {
                                    out.entry(arm.clone()).or_default().insert(i);
                                }
                            }
                        }
                    }
                }
                pending_step(&mut pending, inst);
            }
        }
    }
    out
}

/// Rule 4 for every function of `m`.
pub(crate) fn check(m: &Module) -> Vec<String> {
    let arms = pending_arm_params(m);
    let mut out = Vec::new();
    for f in &m.functions {
        // Decision (g): an arm's captured hold starts in its state at the defer.
        let start: BTreeSet<ValueId> = arms
            .get(&f.name)
            .map(|indices| {
                indices
                    .iter()
                    .filter_map(|&i| f.params.get(i).copied())
                    .collect()
            })
            .unwrap_or_default();
        let entry = pending_from(f, start);
        let mut blocks: Vec<usize> = entry.keys().copied().collect();
        blocks.sort_unstable();
        for b in blocks {
            let mut pending = entry[&b].clone();
            for (i, inst) in f.blocks[b].insts.iter().enumerate() {
                let at = format!("{} in bb{b}#{i}", inst.op.as_str());
                let head = |v: ValueId| f.value_ty(v).and_then(Ty::head).unwrap_or("");
                let mut err = |text: String| out.push(format!("rule 4: @{}: {at}: {text}", f.name));
                match inst.op {
                    Op::RailCall => {
                        if let Some(Item::Call(_, args)) = inst.items.first() {
                            if let Some(h) = value(args.first()) {
                                if pending.contains(&h) {
                                    err(format!(
                                        "a second rail.call on Pending %{}",
                                        f.value_name(h)
                                    ));
                                }
                            }
                        }
                    }
                    Op::LedgerPost => {
                        if let Some(h) = value(inst.items.first()) {
                            if !pending.contains(&h) {
                                err(format!("post of %{}, which is Reserved", f.value_name(h)));
                            }
                        }
                    }
                    Op::LedgerVoid => {
                        if let (Some(h), Some(why)) =
                            (value(inst.items.first()), value(inst.items.get(1)))
                        {
                            let with_abort = head(why) == "Abort";
                            match (with_abort, pending.contains(&h)) {
                                (true, false) => err(format!(
                                    "void of %{} with an Abort, but it is Reserved",
                                    f.value_name(h)
                                )),
                                (false, true) => err(format!(
                                    "a voluntary void of %{}, which is Pending",
                                    f.value_name(h)
                                )),
                                _ => {}
                            }
                        }
                    }
                    Op::LedgerCapture | Op::LedgerSplitBy => {
                        if let Some(h) = value(inst.items.first()) {
                            if head(h) == "Collection" {
                                err(format!(
                                    "{} of a collection, %{}",
                                    inst.op.as_str(),
                                    f.value_name(h)
                                ));
                            } else if pending.contains(&h) {
                                err(format!(
                                    "{} of %{}, which is Pending",
                                    inst.op.as_str(),
                                    f.value_name(h)
                                ));
                            }
                        }
                    }
                    _ => {}
                }
                pending_step(&mut pending, inst);
            }
        }
    }
    out
}
