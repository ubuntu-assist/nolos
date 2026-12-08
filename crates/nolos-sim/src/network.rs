//! The network steps between segments (ADR-0046 decision 4): a request, a status lookup or an
//! FX quote after the commit that wrote it ahead, what each answer means for a collection's
//! deposit (ADR-0044 decision 6), and the exceptions they open.

use crate::json::Json;
use crate::rails::Marks;
use crate::run::Sim;
use crate::value::{Amount, HoldKind, HoldRef, Value};
use crate::world::{Owner, Step, World};
use crate::{Program, SimError};

/// An FX quote from the program's scripted rates.
pub(crate) fn quote(
    p: &Program,
    w: &mut World,
    from: &str,
    to: &str,
    valid: i128,
    max: &Amount,
) -> Result<Value, SimError> {
    match p.rates.get(&(from.to_owned(), to.to_owned())) {
        Some(rate) => {
            let token = w.ledger.quote_token();
            Ok(Value::Enum(
                "Ok".into(),
                vec![Value::Quote {
                    token,
                    from: from.to_owned(),
                    to: to.to_owned(),
                    rate: rate.clone(),
                    expires_at: w.now + valid,
                    max: max.clone(),
                }],
            ))
        }
        None => Ok(Value::Enum(
            "Err".into(),
            vec![Value::Str("no_rate".into())],
        )),
    }
}

/// The request an outcome is about, for the deposit check (ADR-0044 decision 6).
pub(crate) struct Delivered {
    pub(crate) hold: String,
    pub(crate) binding: String,
    pub(crate) key: String,
    pub(crate) op: String,
    /// The rail committed another amount (ADR-0047 decision 5).
    pub(crate) mismatch: bool,
}

pub(crate) fn delivered(step: &Step) -> Option<Delivered> {
    match step {
        Step::Rail {
            binding,
            op,
            hold,
            key,
            ..
        } => Some(Delivered {
            hold: hold.id.clone(),
            binding: binding.clone(),
            key: key.clone(),
            op: op.clone(),
            mismatch: false,
        }),
        Step::Status(Value::HoldProbe {
            hold,
            binding,
            key,
            op,
            ..
        }) => Some(Delivered {
            hold: hold.clone(),
            binding: binding.clone(),
            key: key.clone(),
            op: op.clone(),
            mismatch: false,
        }),
        _ => None,
    }
}

impl Sim<'_> {
    /// `rt.status`: a lookup under the key, with A4 recorded as evidence (ADR-0044 decision 8).
    pub(crate) fn status(&mut self, probe: &Value) -> Result<Value, SimError> {
        let Value::HoldProbe {
            hold,
            binding,
            key,
            op,
            amount,
            ..
        } = probe
        else {
            return Ok(Value::Enum("Unknown".into(), vec![probe.clone()]));
        };
        let h = HoldRef {
            id: hold.clone(),
            kind: HoldKind::Hold,
            binding: None,
            amount: amount.clone(),
            expiry: 0,
        };
        let now = self.w.now;
        let (out, marks) = self
            .w
            .rails
            .lookup(&mut self.w.ledger, binding, &h, key, op, now)?;
        self.last_mismatch = marks.amount_mismatch;
        self.abort_reported(binding, key, &marks);
        if marks.not_found {
            if let Some(after) = self.w.rails.final_after(binding) {
                if let Some((hid, at)) = self
                    .w
                    .ledger
                    .never_received(binding, key, self.w.now, after)
                {
                    // As the runtime journals it (ADR-0044 decision 8).
                    let n = |x: i128| Json::Num(x.to_string());
                    let payload = Json::Obj(vec![
                        ("binding".into(), Json::Str(binding.clone())),
                        ("key".into(), Json::Str(key.clone())),
                        ("holdId".into(), Json::Str(hid)),
                        ("writeAheadAt".into(), n(at)),
                        ("at".into(), n(self.w.now)),
                        ("finalAfterMs".into(), n(after)),
                    ]);
                    self.w.emit("never_received", payload.canonical());
                }
            }
        }
        Ok(out)
    }

    /// `abort_reported`, as the runtime's abort log journals a first failure report (ADR-0064).
    pub(crate) fn abort_reported(&mut self, binding: &str, key: &str, marks: &Marks) {
        if let Some((hold, at)) = &marks.abort_reported {
            self.w
                .emit("abort_reported", abort_payload(binding, key, hold, *at));
        }
    }

    /// The network step after a commit, charged to `owner`'s latency meter (ADR-0051).
    pub(crate) fn perform(&mut self, owner: &Owner, step: &Step) -> Result<Value, SimError> {
        Ok(match step {
            Step::Rail {
                duplicate: true,
                hold,
                ..
            } => {
                // Never sent: a pause after its write-ahead loses no request (ADR-0049's note).
                self.w.rails.lose_next = false;
                duplicate_abort(hold)
            }
            Step::Rail {
                binding,
                op,
                hold,
                key,
                party,
                ..
            } => {
                let now = self.w.now;
                let asked = self.w.rails.lookups.len();
                let (v, marks) = self.w.rails.request(
                    &mut self.w.ledger,
                    binding,
                    op,
                    hold,
                    key,
                    party.as_deref(),
                    now,
                )?;
                // The request waits at most its timeout, and a lost answer's one lookup as
                // long again (ADR-0039): `lat(rail call)` = 2 × timeout covers both.
                let waits = 1
                    + (self.w.rails.lookups.len() - asked)
                    + usize::from(self.p.sabotage.wait_twice);
                let waited = self.p.timeout_ms(binding) * waits as i128;
                self.w.charge(owner, waited);
                self.last_mismatch = marks.amount_mismatch;
                self.abort_reported(binding, key, &marks);
                self.effect("rail".into())?;
                if std::mem::take(&mut self.reask) {
                    // As a retry learns it: by lookup under the key, never a resend.
                    self.last_mismatch = false;
                    let probe = Value::HoldProbe {
                        hold: hold.id.clone(),
                        binding: binding.clone(),
                        key: key.clone(),
                        op: op.clone(),
                        amount: hold.amount.clone(),
                        reference: None,
                    };
                    return self.status(&probe);
                }
                v
            }
            Step::Status(p) => {
                let v = self.status(p)?;
                let t = match p {
                    Value::HoldProbe { binding, .. } | Value::Probe { binding, .. } => {
                        self.p.timeout_ms(binding)
                    }
                    _ => 0,
                };
                self.w.charge(owner, t);
                self.effect("status".into())?;
                if std::mem::take(&mut self.reask) {
                    self.last_mismatch = false;
                    return self.status(p);
                }
                v
            }
            Step::Quote {
                from,
                to,
                valid,
                max,
            } => {
                let v = quote(self.p, &mut self.w, from, to, *valid, max)?;
                self.w.charge(owner, self.p.fx_quote_ms);
                self.effect("quote".into())?;
                v
            }
            Step::Done(_) | Step::Call { .. } | Step::Host { .. } | Step::Stop { .. } => {
                return Err(SimError::Ir("not a network step".into()))
            }
        })
    }
}

/// The answer to a request never sent: its key belongs to another hold (ADR-0044 decision 5).
pub(crate) fn duplicate_abort(hold: &HoldRef) -> Value {
    Value::Enum(
        "Aborted".into(),
        vec![Value::Abort {
            hold: hold.id.clone(),
            reason: "DuplicateKey".into(),
        }],
    )
}

/// ADR-0044 decision 6: a collection is `Committed` only with its whole deposit.
pub(crate) fn reconcile(w: &mut World, d: &Delivered, outcome: Value) -> Result<Value, SimError> {
    let Value::Enum(tag, payload) = &outcome else {
        return Ok(outcome);
    };
    if d.mismatch {
        // ADR-0023, ADR-0047 decision 5: a commit for another amount is an exception.
        mismatch(w, &d.hold);
        return Ok(outcome);
    }
    let Some((expected, deposited)) = w.ledger.collection_deposit(&d.hold) else {
        return Ok(outcome);
    };
    let cause = match tag.as_str() {
        "Committed" if deposited != expected => Some(if deposited == 0 {
            "committed_without_deposit"
        } else {
            "short_deposit"
        }),
        "Aborted" if deposited > 0 => Some("deposit_with_abort"),
        _ => None,
    };
    let Some(cause) = cause else {
        return Ok(outcome);
    };
    // ADR-0073: on a `deposit_evidence = lookup` rail, nothing deposited yet is no exception;
    // the lookup that confirms the commit records the deposit.
    let by_lookup = cause == "committed_without_deposit" && w.rails.deposit_by_lookup(&d.binding);
    if !by_lookup {
        let detail = w.ledger.deposit_detail(&d.hold, tag);
        if w.ledger.exception(&d.hold, cause, detail.clone()).is_some() {
            w.emit("deposit_mismatch", mismatch_payload(&d.hold, cause, detail));
        }
    }
    if tag == "Aborted" {
        return Ok(outcome);
    }
    let amount = match payload.first() {
        Some(Value::Receipt { amount, .. }) => amount.clone(),
        _ => return Ok(outcome),
    };
    Ok(Value::Enum(
        "Unknown".into(),
        vec![Value::HoldProbe {
            hold: d.hold.clone(),
            binding: d.binding.clone(),
            key: d.key.clone(),
            op: d.op.clone(),
            amount,
            reference: None,
        }],
    ))
}

/// Opens the `commit_amount_mismatch` exception of `hold`, once, and journals it (ADR-0047).
pub(crate) fn mismatch(w: &mut World, hold: &str) {
    if w.ledger
        .exception(hold, "commit_amount_mismatch", None)
        .is_some()
    {
        w.emit(
            "commit_amount_mismatch",
            Json::Obj(vec![("holdId".into(), Json::Str(hold.to_owned()))]).canonical(),
        );
    }
}

/// The runtime's `deposit_mismatch` payload: `{ holdId, cause, expected, deposited, report }`.
pub(crate) fn mismatch_payload(hold: &str, cause: &str, detail: Option<Json>) -> String {
    let mut m = vec![
        ("holdId".to_owned(), Json::Str(hold.to_owned())),
        ("cause".to_owned(), Json::Str(cause.to_owned())),
    ];
    if let Some(Json::Obj(d)) = detail {
        m.extend(d);
    }
    Json::Obj(m).canonical()
}

/// The payload of `abort_reported { binding, key, holdId, at }` (ADR-0064 D5).
pub(crate) fn abort_payload(binding: &str, key: &str, hold: &str, at: i128) -> String {
    Json::Obj(vec![
        ("binding".into(), Json::Str(binding.to_owned())),
        ("key".into(), Json::Str(key.to_owned())),
        ("holdId".into(), Json::Str(hold.to_owned())),
        ("at".into(), Json::Num(at.to_string())),
    ])
    .canonical()
}
