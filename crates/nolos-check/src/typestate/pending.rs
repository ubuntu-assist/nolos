//! N0111: a `Pending` hold or collection, or hold-bound evidence, never leaves its body
//! (ADR-0023, ADR-0041).

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::Package;
use nolos_mir::{BlockId, Callee, Mir, Operand, Rvalue, UseMode};
use nolos_span::Span;
use nolos_types::TyCtxt;

use super::{analyze, is_evidence, is_held, raw, step_block, At, States};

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
                    At::Transition(..) | At::Use(..) | At::Bound(..) => {}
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
