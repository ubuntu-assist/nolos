//! The simulator's callback handler (P1.3, ADR-0068 decisions 5 and 6), as `callbacks.ts` is the
//! runtime's. The runtime receives the callbacks the rails made each time the rails move. A
//! callback about a key it does not know is journaled and dropped; one it already recorded is
//! dropped; a new one is recorded (effect `commit:callback`, a crash point), which makes its key's
//! scheduled rows due now, and is then acted on. A callback is a hint, never evidence (D12):
//! acting on it does nothing but lookups. One that contradicts a final answer causes one lookup.
//! A collection's deposit is already recorded when its callback comes (the rail's deposit event
//! arrives with the decision), so a `Committed` callback causes none. An event recorded but not
//! acted on, because of a crash, is acted on when the rails next move.
//!
//! A forged callback (ADR-0069) is refused before anything else, as the handler's signature check
//! refuses it: journaled `callback_rejected { binding, reason }`, never recorded. A callback
//! already recorded is journaled `callback_repeated { binding, key }`.

use crate::contradiction::final_fate;
use crate::faults::Forgery;
use crate::json::Json;
use crate::rails::CallbackEvent;
use crate::run::Sim;
use crate::value::{HoldKind, Value};
use crate::world::{Recorded, RowState, World};
use crate::SimError;

/// The kind of the entry for a callback about a key the runtime does not know.
pub const UNKNOWN_KEY: &str = "callback_unknown_key";
/// The kind of the entry for a callback the signature check refused (ADR-0068 decision 3).
pub const REJECTED: &str = "callback_rejected";
/// The kind of the entry for a callback already recorded (ADR-0069 decision 4).
pub const REPEATED: &str = "callback_repeated";

/// Why `scheme` refuses a callback forged as `kind`, as `checkCallback` says it; `None` for an
/// `mtls` or `url_token` replay, which only the dedupe stops (ADR-0069 decision 3, ADR-0071).
pub fn refusal(scheme: &str, kind: Forgery) -> Option<&'static str> {
    match (scheme, kind) {
        ("mtls" | "url_token", Forgery::Replay) => None,
        (_, Forgery::Replay) => Some("expired_timestamp"),
        ("jws", Forgery::WrongKey | Forgery::OtherBinding) => Some("unknown_signing_key"),
        _ => Some("bad_signature"),
    }
}

fn entry(w: &mut World, kind: &str, fields: [(&str, &str); 2]) {
    let payload = Json::Obj(
        fields
            .iter()
            .map(|(k, v)| ((*k).to_owned(), Json::Str((*v).to_owned())))
            .collect(),
    );
    w.emit(kind, payload.canonical());
}

/// Whether the runtime recorded a callback about `binding`'s `key` (D15).
pub(crate) fn heard(w: &World, binding: &str, key: &str) -> bool {
    w.callbacks
        .iter()
        .any(|r| r.event.binding == binding && r.event.key == key)
}

/// Records `e`, in one step: whether it was new.
fn record(w: &mut World, e: &CallbackEvent) -> bool {
    if let Some(kind) = e.forged {
        let scheme = w.rails.callback_scheme(&e.binding).unwrap_or("none");
        if let Some(reason) = refusal(scheme, kind) {
            entry(w, REJECTED, [("binding", &e.binding), ("reason", reason)]);
            return false;
        }
    }
    if !w
        .ledger
        .keys
        .contains_key(&(e.binding.clone(), e.key.clone()))
    {
        // D14: the rail is answered as for any other; the entry is the only trace.
        entry(w, UNKNOWN_KEY, [("binding", &e.binding), ("key", &e.key)]);
        return false;
    }
    if w.callbacks.iter().any(|r| r.event.same(e)) {
        entry(w, REPEATED, [("binding", &e.binding), ("key", &e.key)]);
        return false;
    }
    w.callbacks.push(Recorded {
        event: e.clone(),
        acted: false,
    });
    // D12: the rows of its key that no worker holds are due now.
    let now = w.now;
    for r in &mut w.defers {
        let ours = matches!(&r.probe, Value::HoldProbe { binding, key, .. }
            if *binding == e.binding && *key == e.key);
        if ours && r.state == RowState::Scheduled && r.run.lease_until < now && r.next_run_at > now
        {
            r.next_run_at = now;
        }
    }
    true
}

impl Sim<'_> {
    /// Receives every callback the rails made, then acts on what was recorded.
    pub(crate) fn receive_callbacks(&mut self) -> Result<(), SimError> {
        let now = self.w.now;
        let mut due = self.w.rails.arrived(now).into_iter();
        while let Some(e) = due.next() {
            if record(&mut self.w, &e) {
                if let Err(crash) = self.effect("commit:callback".into()) {
                    // Those not answered yet come again: the rail retries them.
                    let rest: Vec<_> = due.collect();
                    self.w.rails.callbacks.splice(0..0, rest);
                    return Err(crash);
                }
            }
        }
        self.act_on_callbacks()
    }

    /// Acts on each recorded callback not acted on yet, oldest first.
    fn act_on_callbacks(&mut self) -> Result<(), SimError> {
        while let Some(i) = self.w.callbacks.iter().position(|r| !r.acted) {
            let e = self.w.callbacks[i].event.clone();
            self.act(&e)?;
            self.w.callbacks[i].acted = true;
        }
        Ok(())
    }

    /// One callback: a lookup if it contradicts the final answer its key has.
    fn act(&mut self, e: &CallbackEvent) -> Result<(), SimError> {
        let Some(hold) = self
            .w
            .ledger
            .keys
            .get(&(e.binding.clone(), e.key.clone()))
            .map(|k| k.hold.clone())
        else {
            return Ok(());
        };
        let Some(h) = self.w.ledger.holds.get(&hold).cloned() else {
            return Ok(());
        };
        let Some(op) = self
            .w
            .rails
            .callback_op(&e.binding, h.kind != HoldKind::Hold)
        else {
            return Ok(());
        };
        match final_fate(h.state) {
            Some(f) if f != e.fate => {
                let probe = Value::HoldProbe {
                    hold,
                    binding: e.binding.clone(),
                    key: e.key.clone(),
                    op,
                    amount: h.amount.clone(),
                    reference: Some(format!("ref-{}", e.key)),
                };
                self.status(&probe)?;
                self.effect("status".into())
            }
            _ => Ok(()),
        }
    }
}
