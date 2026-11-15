//! Rule 8 (`docs/05-ir.md` §4, ADR-0023, ADR-0041): **Pending stays local.** A `Pending` hold
//! or collection (one a `rail.call` has borrowed, on some path) and hold-bound evidence
//! (`Receipt<ι>`, `Abort<ι>`, `Probe<ι>`, `Outcome<ι>`) never leave the function: they are not
//! a `call` argument, a `return` operand, or a component of an aggregate. Moving one into a block
//! parameter keeps it in the function. A `rail.call` on a `Collection` names the binding that
//! created it, and a flow's signature is Copy.

use std::collections::{BTreeSet, HashMap};

use crate::*;

/// Hold-bound evidence: `Receipt<ι>`, `Abort<ι>`, or a `Probe` or `Outcome` with a hold name.
fn evidence(t: &Ty) -> bool {
    match t.head() {
        Some("Receipt" | "Abort") => true,
        Some("Probe" | "Outcome") => t.hold().is_some(),
        _ => false,
    }
}

fn held(t: &Ty) -> bool {
    matches!(t.head(), Some("Hold" | "Collection"))
}

/// A collection sent through `call` (`R::op`) by a binding other than the one that created it.
fn collection_binding(call: &str, t: Option<&Ty>) -> Option<String> {
    let Some(Ty::Con(head, args)) = t else {
        return None;
    };
    if head != "Collection" {
        return None;
    }
    let made_by = args.first().and_then(|x| match x {
        TyArg::Ty(Ty::Con(r, _)) => Some(r.as_str()),
        _ => None,
    })?;
    let binding = call.rsplit_once("::").map_or("", |(r, _)| r);
    let same = binding == made_by || binding.rsplit("::").next() == Some(made_by);
    (!same).then(|| format!("a collection of `{made_by}` is sent through `{binding}`"))
}

/// Rule 8 for every function of `m`.
pub(crate) fn check(m: &Module) -> Vec<String> {
    let mut errors = Vec::new();
    for f in &m.functions {
        let mut err = |text: String| errors.push(format!("rule 8: @{}: {text}", f.name));
        if matches!(f.kind, FnKind::Flow) {
            for &p in &f.params {
                if let Some(t) = f.value_ty(p) {
                    if m.kind(t) != Kind::Copy {
                        err(format!("flow parameter %{} is not Copy", f.value_name(p)));
                    }
                }
            }
            if m.kind(&f.ret) != Kind::Copy {
                err("the flow's result type is not Copy".to_owned());
            }
        }
        for e in function(f) {
            err(e);
        }
    }
    errors
}

/// Makes a `rail.call`'s hold `Pending`.
pub(crate) fn pending_step(pending: &mut BTreeSet<ValueId>, inst: &Inst) {
    if inst.op == Op::RailCall {
        if let Some(Item::Call(_, args)) = inst.items.first() {
            if let Some(Item::Val(h)) = args.first() {
                pending.insert(*h);
            }
        }
    }
}

/// The values that may be `Pending` at the entry of each reachable block: a `rail.call`'s hold,
/// and a block parameter that receives one. Shared by rules 4 and 8.
pub(crate) fn pending_at_entry(f: &Function) -> HashMap<usize, BTreeSet<ValueId>> {
    pending_from(f, BTreeSet::new())
}

/// [`pending_at_entry`], with `start` already `Pending` at the entry (an arm's captured holds).
pub(crate) fn pending_from(
    f: &Function,
    start: BTreeSet<ValueId>,
) -> HashMap<usize, BTreeSet<ValueId>> {
    let mut entry: HashMap<usize, BTreeSet<ValueId>> = HashMap::new();
    if f.blocks.is_empty() {
        return entry;
    }
    entry.insert(0, start);
    let mut work = vec![0usize];
    while let Some(b) = work.pop() {
        let mut pending = entry[&b].clone();
        for inst in &f.blocks[b].insts {
            pending_step(&mut pending, inst);
        }
        for t in f.blocks[b].term.targets() {
            let s = t.block as usize;
            let Some(dest) = f.blocks.get(s) else {
                continue;
            };
            // A pending value passed to a block parameter makes the parameter pending.
            let mut next: BTreeSet<ValueId> = pending.clone();
            for (p, a) in dest.params.iter().zip(&t.args) {
                if pending.contains(a) {
                    next.insert(*p);
                }
            }
            let existed = entry.contains_key(&s);
            let e = entry.entry(s).or_default();
            let before = e.len();
            e.extend(next);
            // Only a first visit or a larger set needs another pass: the sets only grow.
            if (!existed || e.len() != before) && !work.contains(&s) {
                work.push(s);
            }
        }
    }
    entry
}

/// Every violation of rule 8 in `f`.
fn function(f: &Function) -> Vec<String> {
    let mut out = Vec::new();
    if f.blocks.is_empty() {
        return out;
    }
    let ty = |v: ValueId| f.value_ty(v);
    let entry = pending_at_entry(f);
    let local = |v: ValueId, pending: &BTreeSet<ValueId>| {
        ty(v).is_some_and(|t| evidence(t) || (held(t) && pending.contains(&v)))
    };
    let mut blocks: Vec<usize> = entry.keys().copied().collect();
    blocks.sort_unstable();
    for b in blocks {
        let mut pending = entry[&b].clone();
        for (i, inst) in f.blocks[b].insts.iter().enumerate() {
            let at = format!("{} in bb{b}#{i}", inst.op.as_str());
            let mut operands = Vec::new();
            match inst.op {
                Op::Call | Op::CallValue => {
                    for item in &inst.items {
                        item.each_value(&mut |v| operands.push(v));
                    }
                }
                Op::TupleMake | Op::RecordMake | Op::EnumMake | Op::ListMake | Op::ClosureMake => {
                    for item in &inst.items {
                        item.each_value(&mut |v| operands.push(v));
                    }
                    for (_, item) in &inst.named {
                        item.each_value(&mut |v| operands.push(v));
                    }
                }
                Op::RailCall => {
                    if let Some(Item::Call(name, args)) = inst.items.first() {
                        if let Some(Item::Val(h)) = args.first() {
                            if let Some(e) = collection_binding(name, ty(*h)) {
                                out.push(format!("{at}: {e}"));
                            }
                        }
                    }
                }
                _ => {}
            }
            for v in operands {
                if local(v, &pending) {
                    out.push(format!(
                        "{at}: %{} is Pending or hold-bound evidence, and leaves the function",
                        f.value_name(v)
                    ));
                }
            }
            pending_step(&mut pending, inst);
        }
        if let Term::Return(Some(v)) = &f.blocks[b].term {
            if local(*v, &pending) {
                out.push(format!(
                    "return in bb{b}: %{} is Pending or hold-bound evidence",
                    f.value_name(*v)
                ));
            }
        }
    }
    out
}
