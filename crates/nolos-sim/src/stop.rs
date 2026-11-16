//! A failed split stops the run (`01` §5, ADR-0048), as `stop.ts` does: in the failing segment's
//! transaction, everything the run owns is escalated (each hold or collection still `Reserved` or
//! `Pending`, with its evidence; each `Money` and `Remainder` to suspense; a plain `Probe` alone),
//! one `split_failed` entry is journaled, and the run ends `Stopped`.

use nolos_ir::Item;

use crate::json::Json;
use crate::ledger::HoldState;
use crate::run::Sim;
use crate::value::{HoldKind, HoldRef, Value};
use crate::world::{Frame, Owner, Step};
use crate::{SimError, SplitStop};

/// Every linear value in `values`, inside tuples, lists, records and enum payloads too.
fn linear(values: &[Value], out: &mut Vec<Value>) {
    for v in values {
        match v {
            Value::Hold(_)
            | Value::Money { .. }
            | Value::Remainder { .. }
            | Value::Receipt { .. }
            | Value::Abort { .. }
            | Value::HoldProbe { .. }
            | Value::Probe { .. } => out.push(v.clone()),
            Value::Tuple(xs) | Value::List(xs) | Value::Enum(_, xs) => linear(xs, out),
            Value::Record(_, fields) => {
                let xs: Vec<Value> = fields.iter().map(|(_, x)| x.clone()).collect();
                linear(&xs, out);
            }
            _ => {}
        }
    }
}

/// The evidence of hold `id` among `values`, if the run holds any.
fn evidence<'v>(values: &'v [Value], id: &str) -> Option<&'v Value> {
    values.iter().find(|v| match v {
        Value::Receipt { hold, .. } | Value::Abort { hold, .. } | Value::HoldProbe { hold, .. } => {
            hold == id
        }
        _ => false,
    })
}

impl Sim<'_> {
    /// What each caller frame on `stack` keeps across its durable call: the call's `live` list.
    fn callers_live(&self, stack: &[Frame]) -> Result<Vec<Value>, SimError> {
        let interp = self.interp();
        let mut out = Vec::new();
        for frame in stack.iter().take(stack.len().saturating_sub(1)) {
            let f = interp.func(&frame.f)?;
            let call = frame
                .at
                .checked_sub(1)
                .and_then(|i| f.blocks.get(frame.block)?.insts.get(i))
                .ok_or_else(|| {
                    SimError::Ir(format!("@{}: a caller frame not at a call", frame.f))
                })?;
            if let Some(Item::List(items)) = call.get("live") {
                for i in items {
                    out.push(interp.val(frame, i)?);
                }
            }
        }
        Ok(out)
    }

    /// ADR-0048 decisions 1, 2 and 6, in the segment's transaction: escalates what `stop`
    /// carries and what every caller frame keeps, and journals one `split_failed` entry.
    pub(crate) fn stop(
        &mut self,
        owner: &Owner,
        stack: &[Frame],
        stop: SplitStop,
    ) -> Result<Step, SimError> {
        let mut values = Vec::new();
        linear(&stop.owned, &mut values);
        linear(&self.callers_live(stack)?, &mut values);
        let s = |t: &str| Json::Str(t.to_owned());
        let (whose, owner_id) = match owner {
            Owner::Inv(id) => ("invocationId", id.clone()),
            Owner::Defer(row) => ("defer", row.clone()),
        };
        // The runtime's context: `{ reason, invocationId | defer }`, and a hold's id and state.
        let context = |more: Vec<(&str, Json)>| {
            let mut m = vec![
                ("reason".to_owned(), s("split_failed")),
                (whose.to_owned(), s(&owner_id)),
            ];
            m.extend(more.into_iter().map(|(k, v)| (k.to_owned(), v)));
            Json::Obj(m).canonical()
        };
        let mut escalated = Vec::new();
        let mut shown = Vec::new();
        let mut holds: Vec<HoldRef> = Vec::new();
        for v in &values {
            if let Value::Hold(h) = v {
                if !holds.iter().any(|x| x.id == h.id) {
                    holds.push(h.clone());
                }
            }
        }
        for h in holds {
            let state = self.w.ledger.state(&h.id);
            let name = match state {
                Some(HoldState::Reserved) => "Reserved",
                Some(HoldState::Pending) => "Pending",
                _ => continue,
            };
            let e = if state == Some(HoldState::Pending) {
                evidence(&values, &h.id).cloned()
            } else {
                None
            };
            let kind = if h.kind == HoldKind::Hold {
                "hold"
            } else {
                "collection"
            };
            let ctx = context(vec![("holdId", s(&h.id)), ("state", s(name))]);
            let id = self
                .w
                .ledger
                .escalate(&Value::Hold(h.clone()), e.as_ref(), &ctx)?;
            shown.push(Json::Obj(vec![
                ("holdId".into(), s(&h.id)),
                ("kind".into(), s(kind)),
                ("state".into(), s(name)),
                ("escalation".into(), s(&id)),
            ]));
            escalated.push(id);
        }
        for v in &values {
            let kind = match v {
                Value::Money { .. } | Value::Remainder { .. } => "suspense",
                Value::Probe { .. } => "probe",
                _ => continue,
            };
            let id = self.w.ledger.escalate(v, None, &context(Vec::new()))?;
            shown.push(Json::Obj(vec![
                ("kind".into(), s(kind)),
                ("escalation".into(), s(&id)),
            ]));
            escalated.push(id);
        }
        // As the runtime journals it: `{ fn, amount, total, escalated, invocationId | defer }`.
        self.w.emit(
            "split_failed",
            Json::Obj(vec![
                ("fn".into(), s(&stop.f)),
                (
                    "amount".into(),
                    Value::Amount(stop.amount.clone()).journal_json(),
                ),
                (
                    "total".into(),
                    Value::Amount(stop.total.clone()).journal_json(),
                ),
                ("escalated".into(), Json::Arr(shown)),
                (whose.into(), s(&owner_id)),
            ])
            .canonical(),
        );
        Ok(Step::Stop {
            f: stop.f,
            escalated,
        })
    }
}
