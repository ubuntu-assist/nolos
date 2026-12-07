//! P1.4 (ADR-0062 D16, D17; ADR-0065): a rail report that contradicts the final answer the
//! ledger holds for its key opens one reconciliation exception, `rail_contradiction`, journaled
//! in the same step, and moves no money. The simulator's runtime reads the reports the rails
//! made by themselves after each time the rails move, as `contradictions.ts` does for a host.

use crate::json::Json;
use crate::ledger::HoldState;
use crate::rails::RailReport;
use crate::world::World;
use crate::SimError;

/// The cause of the exception.
pub const CAUSE: &str = "rail_contradiction";

/// The fate a hold's state is the final answer of, if it is one: `Posted` and `Delivered` are a
/// commit, `Voided` and `Refunded` a failure (ADR-0065 decision 2).
pub fn final_fate(s: HoldState) -> Option<&'static str> {
    match s {
        HoldState::Posted | HoldState::Delivered => Some("Committed"),
        HoldState::Voided | HoldState::Refunded => Some("Aborted"),
        _ => None,
    }
}

/// Lets the rails decide what is due by `now`, then settles the reports they made.
pub(crate) fn advance(w: &mut World, now: i128) -> Result<(), SimError> {
    w.rails.advance(&mut w.ledger, now)?;
    settle(w);
    Ok(())
}

/// Settles each report the rails made: one whose hold is still open is kept for later, as a
/// recorded callback is (ADR-0062 D15); one that agrees with the final answer is done; one that
/// contradicts it opens the exception, once (D17).
pub(crate) fn settle(w: &mut World) {
    for r in std::mem::take(&mut w.rails.reports) {
        if !judge(w, &r) {
            w.rails.reports.push(r);
        }
    }
}

/// Whether `r` is settled.
fn judge(w: &mut World, r: &RailReport) -> bool {
    let Some(hold) = w
        .ledger
        .keys
        .get(&(r.binding.clone(), r.key.clone()))
        .map(|k| k.hold.clone())
    else {
        return true;
    };
    let Some(state) = w.ledger.holds.get(&hold).map(|h| h.state) else {
        return true;
    };
    let fin = match final_fate(state) {
        Some(f) => f,
        None => {
            return !matches!(
                state,
                HoldState::Reserved | HoldState::Pending | HoldState::Escalated
            )
        }
    };
    if fin == r.reported {
        return true;
    }
    let at = Json::Num(w.now.to_string());
    let detail = Json::Obj(vec![
        ("binding".into(), Json::Str(r.binding.clone())),
        ("key".into(), Json::Str(r.key.clone())),
        ("final".into(), Json::Str(fin.into())),
        ("reported".into(), Json::Str(r.reported.into())),
        ("at".into(), at.clone()),
    ]);
    if w.ledger.exception(&hold, CAUSE, Some(detail)).is_some() {
        let payload = Json::Obj(vec![
            ("binding".into(), Json::Str(r.binding.clone())),
            ("key".into(), Json::Str(r.key.clone())),
            ("holdId".into(), Json::Str(hold)),
            ("final".into(), Json::Str(fin.into())),
            ("reported".into(), Json::Str(r.reported.into())),
            ("at".into(), at),
        ]);
        w.emit(CAUSE, payload.canonical());
    }
    true
}
