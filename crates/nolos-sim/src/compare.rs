//! The compare points of the owned-list check (ADR-0060 decision 4), in the simulated process:
//! what the interpreter holds at a commit, a recovery or a run's end, handed to the witness.

use crate::run::Sim;
use crate::value::Value;
use crate::world::{Frame, Owner, Step};
use crate::Program;

impl Sim<'_> {
    /// ADR-0060 decision 4 at one compare point: `owner`'s list against the interpreter's view
    /// of `frames` waiting on `step`, or against nothing when the run `ended`; then the queue
    /// against the ledger's open escalations. A test function is the host, and owns nothing.
    pub(crate) fn check_owned(
        &mut self,
        point: &str,
        owner: &Owner,
        frames: &[Frame],
        step: &Step,
        ended: bool,
    ) {
        if matches!(owner, Owner::Inv(id) if id.starts_with('@'))
            || matches!(step, Step::Host { .. })
        {
            return;
        }
        let kind = if ended {
            "end"
        } else if point.starts_with("after crash recovery") {
            "recovery"
        } else {
            "commit"
        };
        self.w.witness.count(kind);
        if ended {
            self.w.witness.ended(point, owner);
        } else {
            let view = crate::ownership::view(&self.p.module, frames, step);
            self.w.witness.compare(point, owner, &view);
        }
        let open = crate::ownership::open_escalations(&self.w.ledger);
        self.w.witness.compare_queue(point, &open);
    }
}

/// Sabotage (ADR-0060): the top frame of a restored checkpoint loses the first linear value its
/// `live` list names, as a runtime that persists a wrong list would.
pub(crate) fn lose_live_value(p: &Program, stack: &mut [Frame], step: &Step) {
    let Some(top) = stack.last_mut() else { return };
    let back = match step {
        Step::Rail { .. } | Step::Status(_) | Step::Quote { .. } => 2,
        _ => 1,
    };
    let Some(inst) = p
        .module
        .functions
        .iter()
        .find(|f| f.name == top.f)
        .and_then(|f| f.blocks.get(top.block))
        .and_then(|b| top.at.checked_sub(back).and_then(|i| b.insts.get(i)))
    else {
        return;
    };
    let Some(nolos_ir::Item::List(items)) = inst.get("live") else {
        return;
    };
    let lost = items.iter().find_map(|i| match i {
        nolos_ir::Item::Val(v)
            if matches!(
                top.env.get(&v.0),
                Some(Value::Hold(_) | Value::Money { .. } | Value::Remainder { .. })
            ) =>
        {
            Some(v.0)
        }
        _ => None,
    });
    if let Some(v) = lost {
        top.env.remove(&v);
    }
}
