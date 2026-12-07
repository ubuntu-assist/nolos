//! Resolving escalations (ADR-0058, Q-R4): a simulated operations team closes what a run left
//! escalated, with the runtime's rules: the evidence decides the outcome (the rail's lookup, its
//! statement for a committed amount, A4's "never received", a duplicate key), money goes to the
//! policy destination, one resolution per piece of evidence, and a second approver above
//! `[escalation] second_approver_above`. [`crate::check::resolution`] then checks conservation,
//! agreement, evidence once, maker-checker and no orphan across the resolutions.

use crate::ledger::HoldState;
use crate::value::{Amount, HoldKind, HoldRef, Value};
use crate::world::World;
use crate::{Program, SimError};

/// Where released suspense money goes (`[escalation.destinations] suspense`).
pub const SUSPENSE_DESTINATION: &str = "account:suspense-release";
/// Where an attributed deposit goes (`unattributed`).
pub const UNATTRIBUTED_DESTINATION: &str = "account:unattributed-release";
/// Where a received collection goes (`collection_received`).
pub const RECEIVED_DESTINATION: &str = "account:collections";

/// Money escalated into suspense, released in full by a resolution (ADR-0025, ADR-0058).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspenseRec {
    /// Its escalation.
    pub escalation: String,
    /// How much.
    pub amount: Amount,
    /// Released to its destination.
    pub released: bool,
}

/// A resolution, as recorded (ADR-0058).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolutionRec {
    /// The escalation, or `u<i>` for unattributed record `i`.
    pub target: String,
    /// `delivered`, `partially_delivered`, `refunded`, `received`, `not_received`,
    /// `released`, `attributed` or `closed`.
    pub outcome: &'static str,
    /// The evidence: its kind and reference.
    pub evidence: (&'static str, String),
    /// What the maker-checker threshold is compared with, if anything.
    pub weight: Option<Amount>,
    /// Who approved it.
    pub approvers: Vec<String>,
}

/// What the evidence about one request says.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Evidence {
    /// A final commit, for this amount.
    Committed(i128, &'static str, String),
    /// A final failure.
    Failed(&'static str, String),
    /// The request was never sent, or never arrived (A4).
    NeverSent(String),
    /// Nothing final yet: the escalation stays open.
    NotFinal,
}

/// Lets the rails reach every decision they will make by themselves, past every finality window,
/// as a team resolving after the statements would see it.
fn settle_time(w: &mut World) -> Result<(), SimError> {
    let mut horizon = w.now;
    for ((b, k), rec) in &w.ledger.keys {
        if let Some(d) = w.rails.final_after(b) {
            horizon = horizon.max(rec.at + d);
        }
        if let Some(t) = w.rails.lost_until(b, k) {
            horizon = horizon.max(t);
        }
    }
    w.now = horizon;
    for _ in 0..1_000 {
        crate::contradiction::advance(w, w.now)?;
        match w.rails.next_event() {
            Some(t) if t > w.now => w.now = t,
            Some(_) => {}
            None => return Ok(()),
        }
    }
    Err(SimError::Termination(
        "the rails did not settle before resolution".into(),
    ))
}

/// What the evidence says about hold `id`'s request.
fn evidence(w: &mut World, id: &str) -> Result<Evidence, SimError> {
    let Some(rec) = w.ledger.holds.get(id).cloned() else {
        return Ok(Evidence::NotFinal);
    };
    let (Some(binding), Some(key)) = (rec.binding.clone(), rec.key.clone()) else {
        return Ok(Evidence::NeverSent(format!("hold:{id}")));
    };
    let k = (binding.clone(), key.clone());
    let bound = w.ledger.keys.get(&k).cloned();
    if bound.as_ref().is_some_and(|b| b.hold != id) {
        // `DuplicateKey`: the key is another hold's, and this request was never sent.
        return Ok(Evidence::NeverSent(format!("hold:{id}")));
    }
    let r#ref = format!("{binding}#{key}");
    let Some(req) = w.rails.requests.get(&k).cloned() else {
        // No request reached the rail: A4, once `not_found_final_after` has passed.
        let final_after = w.rails.final_after(&binding).unwrap_or(i128::MAX / 2);
        let recorded = bound.as_ref().and_then(|b| b.never_received_at).is_some()
            || w.ledger
                .never_received(&binding, &key, w.now, final_after)
                .is_some();
        return Ok(if recorded {
            Evidence::NeverSent(r#ref)
        } else {
            Evidence::NotFinal
        });
    };
    let hold = HoldRef {
        id: id.to_owned(),
        kind: rec.kind,
        binding: rec.binding.clone(),
        amount: rec.amount.clone(),
        expiry: rec.expiry,
    };
    let (mut answer, mut marks) =
        w.rails
            .lookup(&mut w.ledger, &binding, &hold, &key, &req.op, w.now)?;
    for _ in 0..2 {
        if let Some((h, at)) = &marks.abort_reported {
            let payload = crate::network::abort_payload(&binding, &key, h, *at);
            w.emit("abort_reported", payload);
        }
        // A failure not final yet (A1′, ADR-0064): the team asks again once it is.
        let Some(t) = marks.abort_final_at else {
            break;
        };
        w.now = w.now.max(t);
        (answer, marks) = w
            .rails
            .lookup(&mut w.ledger, &binding, &hold, &key, &req.op, w.now)?;
    }
    Ok(match answer {
        Value::Enum(tag, _) if tag == "Committed" => {
            Evidence::Committed(rec.amount.minor, "final_status", r#ref)
        }
        Value::Enum(tag, _) if tag == "Aborted" => Evidence::Failed("final_status", r#ref),
        _ if marks.amount_mismatch => match w.rails.requests.get(&k).map(|q| q.fate.clone()) {
            // The statement line says what was committed.
            Some(crate::rails::Final::Committed(m)) => {
                Evidence::Committed(m, "statement_line", format!("{binding}#line:{key}"))
            }
            _ => Evidence::NotFinal,
        },
        _ => Evidence::NotFinal,
    })
}

/// The approvers of a resolution that moves `weight` (ADR-0058 decision 5).
fn approvers(w: &World, p: &Program, weight: Option<&Amount>) -> Vec<String> {
    // A currency with no threshold always needs two.
    let two = weight.is_some_and(|a| match w.ledger.second_approver_above.get(&a.currency) {
        Some(t) => a.minor > *t,
        None => true,
    });
    if two && !p.sabotage.single_approver {
        vec!["maker".into(), "checker".into()]
    } else {
        vec!["maker".into()]
    }
}

/// Records a resolution, unless its evidence already resolved something (then it is refused).
fn record(w: &mut World, p: &Program, mut r: ResolutionRec) -> bool {
    if p.sabotage.reuse_evidence && r.outcome != "closed" {
        r.evidence = ("final_status", "reused".into());
    } else if w
        .ledger
        .resolutions
        .iter()
        .any(|x| x.evidence == r.evidence)
    {
        return false;
    }
    w.emit(
        "escalation_resolved",
        format!(
            "{{\"target\":\"{}\",\"outcome\":\"{}\",\"evidence\":\"{} {}\"}}",
            r.target, r.outcome, r.evidence.0, r.evidence.1
        ),
    );
    w.ledger.resolutions.push(r);
    true
}

fn resolved(w: &World, target: &str) -> bool {
    w.ledger.resolutions.iter().any(|r| r.target == target)
}

/// A move between raw accounts: from, to, minor units.
type Move = (String, String, i128);

/// What a hold's evidence decides: the outcome, the evidence's kind and reference, the hold's
/// new state, the moves, and what is compared with the maker-checker threshold.
type Decided = (
    &'static str,
    &'static str,
    String,
    HoldState,
    Vec<Move>,
    Option<Amount>,
);

/// Resolves a hold or collection escalation, if its evidence is final. A refused one stays open.
fn hold(w: &mut World, p: &Program, e: &str, id: &str) -> Result<(), SimError> {
    let Some(rec) = w.ledger.holds.get(id).cloned() else {
        return Ok(());
    };
    if rec.state != HoldState::Escalated {
        return Ok(());
    }
    let mut ev = evidence(w, id)?;
    // Asking the rail may have delivered a deposit: read the record again.
    let Some(rec) = w.ledger.holds.get(id).cloned() else {
        return Ok(());
    };
    if p.sabotage.resolve_against_evidence {
        ev = match ev {
            Evidence::Committed(_, k, r) => Evidence::Failed(k, r),
            Evidence::Failed(k, r) => Evidence::Committed(rec.amount.minor, k, r),
            other => other,
        };
    }
    let n = rec.amount.clone();
    let c = n.currency.clone();
    let binding = rec.binding.clone().unwrap_or_else(|| "?".into());
    let weight = |minor: i128| Amount::of(minor, &c, n.scale).ok();
    let (outcome, kind, r#ref, state, moves, moved): Decided = match (rec.kind, ev) {
        (_, Evidence::NotFinal) => return Ok(()),
        (HoldKind::Hold, Evidence::Committed(m, kind, r)) => {
            let out = m.min(n.minor);
            let mut moves = vec![(format!("hold:{id}"), format!("outbound:{binding}"), out)];
            if out < n.minor {
                moves.push((format!("hold:{id}"), rec.source.clone(), n.minor - out));
            }
            if m > n.minor {
                w.emit(
                    "rail_dispute",
                    format!("{{\"holdId\":\"{id}\",\"committed\":\"{m}\"}}"),
                );
            }
            let outcome = if out < n.minor {
                "partially_delivered"
            } else {
                "delivered"
            };
            (
                outcome,
                kind,
                r,
                HoldState::Delivered,
                moves,
                Some(n.clone()),
            )
        }
        (HoldKind::Hold, Evidence::Failed(kind, r)) => {
            let moves = vec![(format!("hold:{id}"), rec.source.clone(), n.minor)];
            (
                "refunded",
                kind,
                r,
                HoldState::Refunded,
                moves,
                Some(n.clone()),
            )
        }
        (HoldKind::Hold, Evidence::NeverSent(r)) => {
            let moves = vec![(format!("hold:{id}"), rec.source.clone(), n.minor)];
            (
                "refunded",
                "never_sent",
                r,
                HoldState::Refunded,
                moves,
                Some(n.clone()),
            )
        }
        (HoldKind::Collection, Evidence::Committed(_, kind, r)) => {
            if rec.deposited == 0 {
                // Committed, but its deposit has not arrived: wait for it.
                return Ok(());
            }
            let moves = vec![(
                format!("K:{binding}"),
                RECEIVED_DESTINATION.to_owned(),
                rec.deposited,
            )];
            (
                "received",
                kind,
                r,
                HoldState::Resolved,
                moves,
                weight(rec.deposited),
            )
        }
        (HoldKind::Collection, Evidence::Failed(kind, r)) => {
            if rec.deposited > 0 {
                // A deposit contradicts the failure: a reconciliation exception, refused.
                return Ok(());
            }
            (
                "not_received",
                kind,
                r,
                HoldState::Resolved,
                Vec::new(),
                Some(n.clone()),
            )
        }
        (HoldKind::Collection, Evidence::NeverSent(r)) => {
            if rec.deposited > 0 {
                return Ok(());
            }
            (
                "not_received",
                "never_sent",
                r,
                HoldState::Resolved,
                Vec::new(),
                Some(n.clone()),
            )
        }
    };
    let approvers = approvers(w, p, moved.as_ref());
    let saved = w.ledger.clone();
    let r = ResolutionRec {
        target: e.to_owned(),
        outcome,
        evidence: (kind, r#ref),
        weight: moved,
        approvers,
    };
    // Sabotage (ADR-0060): the resolution is applied, but nothing records it.
    if !p.sabotage.resolve_unrecorded && !record(w, p, r) {
        return Ok(());
    }
    let skip_moves = p.sabotage.refund_without_moving && outcome == "refunded";
    if !skip_moves {
        for (from, to, minor) in moves {
            if let Err(err) = w.ledger.mv(&from, &to, &c, minor) {
                w.ledger = saved;
                return Err(err);
            }
        }
    }
    if let Some(h) = w.ledger.holds.get_mut(id) {
        h.state = state;
    }
    // ADR-0060: the hold leaves the queue; the queue against the ledger's open escalations.
    w.witness.resolved(id);
    w.witness.count("resolution");
    let open = crate::ownership::open_escalations(&w.ledger);
    w.witness
        .compare_queue(&format!("after the resolution of {e}"), &open);
    Ok(())
}

/// The simulated operations team: resolves every escalation and unattributed record a run left
/// whose evidence is final, holds first, exceptions last (Q-R3).
pub fn resolve_all(w: &mut World, p: &Program) -> Result<(), SimError> {
    settle_time(w)?;
    if p.sabotage.leave_escalations_open {
        return Ok(());
    }
    let escalations = w.ledger.escalations.clone();
    for e in escalations
        .iter()
        .filter(|e| e.kind == "hold" || e.kind == "collection")
    {
        if let (Some(id), false) = (&e.hold, resolved(w, &e.id)) {
            hold(w, p, &e.id, id)?;
        }
    }
    for i in 0..w.ledger.suspense.len() {
        let Some(s) = w.ledger.suspense.get(i).cloned() else {
            continue;
        };
        if s.released || resolved(w, &s.escalation) {
            continue;
        }
        let r = ResolutionRec {
            target: s.escalation.clone(),
            outcome: "released",
            evidence: ("internal_origin", s.escalation.clone()),
            weight: Some(s.amount.clone()),
            approvers: approvers(w, p, Some(&s.amount)),
        };
        if record(w, p, r) {
            w.ledger.mv(
                "suspense",
                SUSPENSE_DESTINATION,
                &s.amount.currency,
                s.amount.minor,
            )?;
            if let Some(x) = w.ledger.suspense.get_mut(i) {
                x.released = true;
            }
        }
    }
    for i in 0..w.ledger.unattributed.len() {
        let Some(u) = w.ledger.unattributed.get(i).cloned() else {
            continue;
        };
        if u.released {
            continue;
        }
        // The rail's statement line for the deposit names its reference.
        let r = ResolutionRec {
            target: format!("u{i}"),
            outcome: "attributed",
            evidence: ("statement_line", format!("{}#{}", u.binding, u.rail_ref)),
            weight: Some(u.amount.clone()),
            approvers: approvers(w, p, Some(&u.amount)),
        };
        if record(w, p, r) {
            w.ledger.mv(
                &format!("K:{}", u.binding),
                UNATTRIBUTED_DESTINATION,
                &u.amount.currency,
                u.amount.minor,
            )?;
            if let Some(x) = w.ledger.unattributed.get_mut(i) {
                x.released = true;
            }
        }
    }
    for e in escalations.iter().filter(|e| e.kind == "exception") {
        let Some(h) = &e.hold else { continue };
        let terminal = w.ledger.holds.get(h).is_some_and(|r| {
            !matches!(
                r.state,
                HoldState::Reserved | HoldState::Pending | HoldState::Escalated
            )
        });
        if !terminal || resolved(w, &e.id) {
            continue;
        }
        let weight = w.ledger.holds.get(h).map(|r| r.amount.clone());
        // A rail's contradiction is closed by a person, with the rail's statement line as
        // evidence (ADR-0062 D16).
        let contradiction = crate::json::parse(&e.context)
            .ok()
            .and_then(|c| c.get("cause").cloned())
            == Some(crate::json::Json::Str(crate::contradiction::CAUSE.into()));
        let kind = if contradiction {
            "statement_line"
        } else {
            "final_status"
        };
        let r = ResolutionRec {
            target: e.id.clone(),
            outcome: "closed",
            evidence: (kind, format!("{}/{h}", e.id)),
            approvers: approvers(w, p, weight.as_ref()),
            weight,
        };
        record(w, p, r);
    }
    Ok(())
}
