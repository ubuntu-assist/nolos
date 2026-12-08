//! The scripted rails as HTTP rails (`nolos sim serve`, ADR-0050 decision 1). A served request
//! takes the rail's side only: the rail records and decides it exactly as for the simulator's own
//! runs, and answers as an HTTP rail would. Reading the answer, and the one lookup after an answer
//! that may never have been read, are the client's (`HttpRail`'s), not the rail's.

use super::{Accepted, Due, Final, Rails, Request, J};
use crate::faults::Answer;
use crate::json::Json;
use crate::ledger::Ledger;
use crate::value::HoldRef;
use crate::SimError;

/// What an HTTP rail answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Served {
    /// No answer in time: the client times out.
    NoAnswer,
    /// A status with no body that settles anything: a 5xx, a 409 or a 404.
    Status(u16),
    /// A 200 with this body.
    Body(Json),
}

fn json(j: &J) -> Json {
    match j {
        J::Str(s) => Json::Str(s.clone()),
        J::Obj(m) => Json::Obj(m.iter().map(|(k, v)| (k.clone(), json(v))).collect()),
    }
}

impl Rails {
    /// A request the generated client sent to `binding`'s operation `op` under `key`.
    #[allow(clippy::too_many_arguments)]
    pub fn serve(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        op: &str,
        hold: &HoldRef,
        key: &str,
        party: Option<&str>,
        now: i128,
    ) -> Result<Served, SimError> {
        let o = self.op(binding, op)?;
        Ok(
            match self.accept(ledger, binding, op, hold, key, party, now)? {
                Accepted::Lost | Accepted::Took(Some(Answer::Timeout)) => Served::NoAnswer,
                Accepted::Took(Some(Answer::Http5xxButDone)) => Served::Status(500),
                Accepted::Took(Some(Answer::DuplicateRejected)) => Served::Status(409),
                Accepted::Took(_) => {
                    let k = (binding.to_owned(), key.to_owned());
                    let r = self
                        .requests
                        .get(&k)
                        .ok_or_else(|| SimError::Runtime("a request vanished".into()))?;
                    Served::Body(json(&Self::render(&o, key, r, r.hold_minor)))
                }
            },
        )
    }

    /// The adapter's `lookup` under `key`, as the client asks it.
    pub fn serve_lookup(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        op: &str,
        key: &str,
        now: i128,
    ) -> Result<Served, SimError> {
        let o = self.op(binding, op)?;
        self.lookups.push((binding.to_owned(), key.to_owned()));
        let k = (binding.to_owned(), key.to_owned());
        self.decide(ledger, &k, now, true)?;
        if let Some(r) = self.requests.get(&k) {
            return Ok(Served::Body(json(&Self::render(&o, key, r, r.hold_minor))));
        }
        // Lost before the rail: "pending" while it may still be in flight, then "not found".
        if self.lost.get(&k).is_some_and(|until| now < *until) {
            let pending = Request {
                op: op.to_owned(),
                hold: String::new(),
                fate: Final::Pending(Box::new(Final::Committed(0))),
                due: Due::Never,
                flip_at: None,
                flipped: false,
                aborted_at: None,
                party: None,
                internal: false,
                currency: String::new(),
                scale: 0,
                deposit: None,
                hold_minor: 0,
                callbacks: 0,
                forgery: None,
            };
            return Ok(Served::Body(json(&Self::render(&o, key, &pending, 0))));
        }
        Ok(Served::Status(404))
    }
}
