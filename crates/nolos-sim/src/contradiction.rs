//! P1.4 (ADR-0062 D16, D17; ADR-0065): a rail report that contradicts the final answer the
//! ledger holds for its key opens one reconciliation exception, `rail_contradiction`, journaled
//! and written to the page outbox in the same step, and moves no money. The page is sent after
//! that step commits, and an unsent one by the next process that moves the rails, under
//! `page:<escalation id>`. The simulator's runtime reads the reports the rails made by
//! themselves after each time the rails move, as `contradictions.ts` does for a host.

use crate::json::Json;
use crate::ledger::HoldState;
use crate::rails::RailReport;
use crate::run::Sim;
use crate::world::{Page, World};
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

/// Lets the rails decide what is due by `now`, then settles the reports they made, then sends
/// the page outbox. No crash point: for the team's resolution, after the runs.
pub(crate) fn advance(w: &mut World, now: i128) -> Result<(), SimError> {
    w.rails.advance(&mut w.ledger, now)?;
    settle(w);
    send_pages(w, 0..usize::MAX);
    Ok(())
}

impl Sim<'_> {
    /// [`advance`] in a process: the pages a crashed process left in the outbox are sent first,
    /// then the step that records contradictions commits (effect `commit:contradiction`, a crash
    /// point), then its own pages are sent.
    pub(crate) fn rails_moved(&mut self, now: i128) -> Result<(), SimError> {
        self.w.rails.advance(&mut self.w.ledger, now)?;
        let before = self.w.pages.len();
        if !self.p.sabotage.pages_not_resent {
            send_pages(&mut self.w, 0..before);
        }
        if settle(&mut self.w) {
            self.effect("commit:contradiction".into())?;
        }
        send_pages(&mut self.w, before..usize::MAX);
        // The callbacks the rails made (ADR-0068), after their reports, as a host receives them.
        self.receive_callbacks()
    }
}

/// Sends the unsent pages among `range`, each once under its id (the pager dedupes on it).
fn send_pages(w: &mut World, range: std::ops::Range<usize>) {
    let mut out = Vec::new();
    for (i, p) in w.pages.iter_mut().enumerate() {
        if range.contains(&i) && !p.sent {
            p.sent = true;
            out.push(format!("{}|{}", p.id, p.text));
        }
    }
    w.sent.extend(out);
}

/// Settles each report the rails made: one whose hold is still open is kept for later, as a
/// recorded callback is (ADR-0062 D15); one that agrees with the final answer is done; one that
/// contradicts it opens the exception, once (D17). Whether it recorded one.
pub(crate) fn settle(w: &mut World) -> bool {
    let mut recorded = false;
    for r in std::mem::take(&mut w.rails.reports) {
        match judge(w, &r) {
            Judged::Keep => w.rails.reports.push(r),
            Judged::Recorded => recorded = true,
            Judged::Done => {}
        }
    }
    recorded
}

enum Judged {
    Keep,
    Done,
    Recorded,
}

/// What became of `r`.
fn judge(w: &mut World, r: &RailReport) -> Judged {
    let Some(hold) = w
        .ledger
        .keys
        .get(&(r.binding.clone(), r.key.clone()))
        .map(|k| k.hold.clone())
    else {
        return Judged::Done;
    };
    let Some(state) = w.ledger.holds.get(&hold).map(|h| h.state) else {
        return Judged::Done;
    };
    let fin = match final_fate(state) {
        Some(f) => f,
        None if matches!(
            state,
            HoldState::Reserved | HoldState::Pending | HoldState::Escalated
        ) =>
        {
            return Judged::Keep
        }
        None => return Judged::Done,
    };
    if fin == r.reported {
        return Judged::Done;
    }
    let at = Json::Num(w.now.to_string());
    let detail = Json::Obj(vec![
        ("binding".into(), Json::Str(r.binding.clone())),
        ("key".into(), Json::Str(r.key.clone())),
        ("final".into(), Json::Str(fin.into())),
        ("reported".into(), Json::Str(r.reported.into())),
        ("at".into(), at.clone()),
    ]);
    let Some(escalation) = w.ledger.exception(&hold, CAUSE, Some(detail)) else {
        return Judged::Done;
    };
    // The entry and the page are written with the exception, in the same step.
    let text = Json::Obj(vec![
        ("binding".into(), Json::Str(r.binding.clone())),
        ("key".into(), Json::Str(r.key.clone())),
        ("holdId".into(), Json::Str(hold)),
        ("final".into(), Json::Str(fin.into())),
        ("reported".into(), Json::Str(r.reported.into())),
        ("at".into(), at),
    ])
    .canonical();
    w.emit(CAUSE, text.clone());
    w.pages.push(Page {
        id: format!("page:{escalation}"),
        text,
        sent: false,
    });
    Judged::Recorded
}
