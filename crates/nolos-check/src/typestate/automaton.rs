//! N0103 and N0108 on the typestate analysis (`03` §5, ADR-0042).
//!
//! - **N0103** for a transition from a state it is not defined in: `post` or `void(Abort)`
//!   other than from `Pending`, a voluntary `void(Reason)`, `capture` or `split_by` other than
//!   from `Reserved`, a second rail call on a `Pending` hold, `escalate` after a terminal state.
//! - **N0103** for any use of a hold after a terminal transition (`Posted`, `Voided`, `Captured`,
//!   `Split`, `Escalated`), naming the state. The linearity check leaves those uses to this one
//!   ([`terminal_uses`]), so one mistake gets one code (ADR-0042).
//! - **N0108** for `escalate(p)` with a hold-bound probe and no hold.

use std::collections::BTreeSet;

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_mir::{BlockId, Body, Callee, Operand};
use nolos_types::{Ty, TyCtxt};

use super::{analyze, raw, step_block, At, Op, States};

/// The hold's name in a message.
fn name(body: &Body, l: nolos_mir::Local) -> String {
    body.locals[l]
        .name
        .clone()
        .map_or_else(|| "this hold".to_owned(), |n| format!("`{n}`"))
}

/// What an [`Op`] is called in a message, and the state it needs.
fn needs(op: Op) -> (&'static str, &'static str) {
    match op {
        Op::RailCall => ("a rail call", "a Reserved hold"),
        Op::Post => ("`post`", "a Pending hold, with its `Receipt`"),
        Op::VoidWithAbort => ("`void` with an `Abort`", "a Pending hold"),
        Op::VoidWithReason => ("a voluntary `void`", "a Reserved hold"),
        Op::Capture => ("`capture`", "a Reserved hold"),
        Op::SplitBy => ("`split_by`", "a Reserved hold"),
        Op::Escalate => ("`escalate`", "a Reserved or Pending hold"),
    }
}

/// One finding: the hold it is about (`None` for N0108), whether it is a use after a terminal
/// transition, and the diagnostic.
pub struct Finding {
    /// The hold or collection local.
    pub local: Option<nolos_mir::Local>,
    /// A use after `Posted`, `Voided`, `Captured`, `Split` or `Escalated`.
    pub terminal: bool,
    /// N0103 or N0108.
    pub diagnostic: Diagnostic,
}

/// N0103 and N0108 in one body. The linearity check reports them, so that one mistake gets one
/// code (ADR-0042).
pub fn findings(body: &Body, tcx: &TyCtxt) -> Vec<Finding> {
    let states = analyze(body, tcx);
    let mut blocks: Vec<BlockId> = states.entry.keys().copied().collect();
    blocks.sort_by_key(|b| b.into_raw().into_u32());
    let mut out: Vec<Finding> = Vec::new();
    let mut seen: BTreeSet<(u32, u32, u32)> = BTreeSet::new();
    for b in blocks {
        let mut facts = states.entry[&b].clone();
        step_block(body, tcx, b, &mut facts, &mut |at, facts| {
            let now = |l: nolos_mir::Local| facts.get(&raw(l)).copied().unwrap_or(States::RESERVED);
            match at {
                At::Transition(l, op, span) => {
                    let before = now(*l);
                    let bad = before.without(op.from());
                    if bad.is_empty() || !seen.insert((span.start, span.end, raw(*l))) {
                        return;
                    }
                    let (what, need) = needs(*op);
                    let settled = !bad.meet(States::TERMINAL).is_empty();
                    let (message, help) = if settled {
                        (
                            format!("{} is {}: {what} is not allowed after that", name(body, *l), bad.describe()),
                            "a settled hold is gone: its money was posted, voided, captured, split \
                             or escalated (`03` §5)"
                                .to_owned(),
                        )
                    } else if *op == Op::RailCall {
                        (
                            format!(
                                "a second rail call on {}, which is {}",
                                name(body, *l),
                                bad.describe()
                            ),
                            "a hold makes at most one rail call; settle it with the rail's answer \
                             (`post`, `void`, `escalate`, `defer reconcile`) (`03` §5)"
                                .to_owned(),
                        )
                    } else {
                        (
                            format!(
                                "{what} needs {need}, but {} may be {}",
                                name(body, *l),
                                bad.describe()
                            ),
                            match op {
                                Op::VoidWithReason | Op::Capture | Op::SplitBy => {
                                    "once a hold is sent, only the rail's answer for it (or \
                                     `escalate`) can settle it (`03` §5)"
                                }
                                _ => {
                                    "`post` and the evidence form of `void` settle a hold the \
                                      rail has answered for (`03` §5)"
                                }
                            }
                            .to_owned(),
                        )
                    };
                    out.push(Finding {
                        local: Some(*l),
                        terminal: settled,
                        diagnostic: Diagnostic::error(
                            codes::N0103,
                            message,
                            Label::new(*span, format!("{} here", what.trim_matches('`'))),
                            help,
                        ),
                    });
                }
                At::Use(l, span) => {
                    let settled = now(*l).meet(States::TERMINAL);
                    if settled.is_empty() || !seen.insert((span.start, span.end, raw(*l))) {
                        return;
                    }
                    out.push(Finding {
                        local: Some(*l),
                        terminal: true,
                        diagnostic: Diagnostic::error(
                            codes::N0103,
                            format!(
                                "{} is {}: it cannot be used after that",
                                name(body, *l),
                                settled.describe()
                            ),
                            Label::new(*span, "used here"),
                            "a settled hold is gone; read `@copy` fields such as `.amount` before \
                             settling it (`03` §5)"
                                .to_owned(),
                        ),
                    });
                }
                At::Call(Callee::Escalate, args, span) => {
                    let probe_alone = args.len() == 1
                        && matches!(&args[0].value, Operand::Place(p, _)
                            if p.projection.is_empty()
                                && matches!(tcx.get(body.locals[p.local].ty), Ty::HoldProbe(_)));
                    if probe_alone {
                        let p = match &args[0].value {
                            Operand::Place(p, _) => name(body, p.local),
                            _ => "the probe".to_owned(),
                        };
                        out.push(Finding {
                            local: None,
                            terminal: false,
                            diagnostic: Diagnostic::error(
                            codes::N0108,
                            format!("probe {p} must be escalated with its hold: `escalate(hold, {})`", p.trim_matches('`')),
                            Label::new(*span, "escalated alone"),
                            "a hold-bound probe goes to the human queue together with its hold, so \
                             the person who resolves it has both (ADR-0022)"
                                .to_owned(),
                        ),
                        });
                    }
                }
                _ => {}
            }
        });
    }
    out
}
