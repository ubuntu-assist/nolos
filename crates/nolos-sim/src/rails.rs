//! Scripted rails (ADR-0046 decision 5). A rail decides what happens to each request (a
//! [`Fate`]), renders its answer through the adapter's `response` paths and `map_state`, and the
//! simulator reads that answer back with the rules of the runtime's `HttpRail`: an exact amount,
//! the key echo, a missing field or an unmapped state as `Unknown`, and one lookup after an
//! answer that may never have been read. Transport faults are prompt 35's.

use std::collections::BTreeMap;

use nolos_rails::{parse_major, Adapter, Custody, OpDef, Variant};

use crate::ledger::Ledger;
use crate::value::{Amount, HoldRef, Value};
use crate::SimError;

/// What the rail does with one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Executes it and answers `Committed`.
    Commit,
    /// Refuses it and answers `Aborted` with this reason.
    Abort(String),
    /// Never receives it: the answer is lost, and a lookup finds nothing.
    Lose,
    /// Answers "not yet" (a state mapped to `Unknown`); a later lookup gives this fate.
    Later(Box<Fate>),
}

/// What became of a request at the rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Final {
    /// Committed, for this amount.
    Committed(i128),
    /// Aborted.
    Aborted(String),
    /// Received, not decided yet; it will be the inner one.
    Pending(Box<Final>),
}

/// A request the rail has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The operation.
    pub op: String,
    /// The hold.
    pub hold: String,
    /// What it decided.
    pub fate: Final,
}

/// A JSON answer, as a tree; the simulator never needs its text.
#[derive(Clone, Debug, PartialEq, Eq)]
enum J {
    Obj(Vec<(String, J)>),
    Str(String),
}

fn put(root: &mut J, path: &[String], v: J) {
    let J::Obj(members) = root else { return };
    let Some((head, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        members.retain(|(k, _)| k != head);
        members.push((head.clone(), v));
        return;
    }
    if !members.iter().any(|(k, _)| k == head) {
        members.push((head.clone(), J::Obj(Vec::new())));
    }
    if let Some((_, child)) = members.iter_mut().find(|(k, _)| k == head) {
        put(child, rest, v);
    }
}

fn at<'a>(root: &'a J, path: &[String]) -> Option<&'a J> {
    let mut cur = root;
    for seg in path {
        let J::Obj(members) = cur else { return None };
        cur = &members.iter().find(|(k, _)| k == seg)?.1;
    }
    Some(cur)
}

fn text(j: Option<&J>) -> Option<&str> {
    match j {
        Some(J::Str(s)) => Some(s),
        _ => None,
    }
}

/// The scripted rails of one simulation: what each binding has received.
#[derive(Clone, Debug, Default)]
pub struct Rails {
    adapters: BTreeMap<String, &'static Adapter>,
    /// The fate of the n-th request (1-based) across bindings; `Commit` when unscripted.
    pub script: BTreeMap<usize, Fate>,
    /// Every request sent, in order: `(binding, key)`.
    pub posts: Vec<(String, String)>,
    /// Every lookup asked, in order.
    pub lookups: Vec<(String, String)>,
    /// What each binding has under each key.
    pub requests: BTreeMap<(String, String), Request>,
    /// Sabotage: an `Aborted` answer is read as `Committed` (a broken reader, for the
    /// agreement check's own test).
    pub misread_aborts: bool,
}

impl Rails {
    /// Rails for `bindings` (binding, adapter name).
    pub fn new(bindings: &[(String, String)]) -> Result<Self, SimError> {
        let mut adapters = BTreeMap::new();
        for (binding, adapter) in bindings {
            let name = adapter.rsplit("::").next().unwrap_or(adapter);
            let b = nolos_rails::find(name)
                .ok_or_else(|| SimError::Ir(format!("no built-in adapter `{name}`")))?;
            adapters.insert(binding.clone(), &b.adapter);
        }
        Ok(Rails {
            adapters,
            ..Rails::default()
        })
    }

    fn op(&self, binding: &str, op: &str) -> Result<(&'static Adapter, &'static OpDef), SimError> {
        let a = *self
            .adapters
            .get(binding)
            .ok_or_else(|| SimError::Ir(format!("no rail binding `{binding}`")))?;
        let o = a
            .op(op)
            .ok_or_else(|| SimError::Ir(format!("`{binding}` has no operation `{op}`")))?;
        Ok((a, o))
    }

    /// The adapter's `not_found_final_after`, in milliseconds.
    pub fn final_after(&self, binding: &str) -> Option<i128> {
        self.adapters
            .get(binding)
            .map(|a| i128::from(a.not_found_final_after_ms))
    }

    /// The adapter's `idempotency_retention`, in milliseconds.
    pub fn retention(&self, binding: &str) -> Option<i128> {
        self.adapters
            .get(binding)
            .map(|a| i128::from(a.idempotency_retention_ms))
    }

    /// A state string `map_state` maps to `v` (an unmapped one for `Unknown` if none is).
    fn state_for(o: &OpDef, v: Variant) -> String {
        o.map_state
            .iter()
            .find(|(_, m)| *m == v)
            .map(|(s, _)| s.clone())
            .unwrap_or_else(|| "SIM_UNMAPPED".to_owned())
    }

    /// The answer a rail gives about `r` under `key`, rendered through the adapter's paths.
    fn render(o: &OpDef, key: &str, r: &Request, amount: &Amount, scale: u8) -> J {
        let mut j = J::Obj(Vec::new());
        let resp = &o.response;
        let reference = format!("ref-{key}");
        put(&mut j, &resp.reference, J::Str(reference));
        if let Some(k) = &resp.key {
            put(&mut j, k, J::Str(key.to_owned()));
        }
        let (variant, reason, minor) = match &r.fate {
            Final::Committed(m) => (Variant::Committed, None, *m),
            Final::Aborted(why) => (Variant::Aborted, Some(why.clone()), amount.minor),
            Final::Pending(_) => (Variant::Unknown, None, amount.minor),
        };
        put(&mut j, &resp.status, J::Str(Self::state_for(o, variant)));
        if let Some(p) = &resp.amount {
            let minor = minor * 10i128.pow(u32::from(scale.saturating_sub(amount.scale)));
            if let Some(t) = nolos_rails::format_major(minor, scale) {
                put(&mut j, p, J::Str(t));
            }
        }
        if let (Some(p), Some(why)) = (&resp.reason, reason) {
            put(&mut j, p, J::Str(why));
        }
        j
    }

    /// Reads `answer` as `HttpRail` does (ADR-0037 decision 6, ADR-0038).
    fn read(
        &self,
        o: &OpDef,
        hold: &HoldRef,
        binding: &str,
        key: &str,
        answer: &J,
        scale: u8,
    ) -> Value {
        let resp = &o.response;
        let unknown = |reference: Option<String>| {
            Value::Enum(
                "Unknown".into(),
                vec![Value::HoldProbe {
                    hold: hold.id.clone(),
                    binding: binding.to_owned(),
                    key: key.to_owned(),
                    op: o.name.clone(),
                    amount: hold.amount.clone(),
                    reference,
                }],
            )
        };
        if let Some(k) = &resp.key {
            if text(at(answer, k)) != Some(key) {
                return unknown(None);
            }
        }
        let reference = text(at(answer, &resp.reference)).map(str::to_owned);
        let Some(state) = text(at(answer, &resp.status)) else {
            return unknown(reference);
        };
        let variant = o
            .map_state
            .iter()
            .find(|(s, _)| s == state)
            .map(|(_, v)| *v);
        let committed = |reference: String| {
            Value::Enum(
                "Committed".into(),
                vec![Value::Receipt {
                    hold: hold.id.clone(),
                    reference,
                    amount: hold.amount.clone(),
                }],
            )
        };
        match variant {
            None | Some(Variant::Unknown) => unknown(reference),
            Some(Variant::Aborted) => {
                if self.misread_aborts {
                    return committed(reference.unwrap_or_default());
                }
                let reason = match &resp.reason {
                    Some(p) => match text(at(answer, p)) {
                        Some(r) => r.to_owned(),
                        None => return unknown(reference),
                    },
                    None => state.to_owned(),
                };
                Value::Enum(
                    "Aborted".into(),
                    vec![Value::Abort {
                        hold: hold.id.clone(),
                        reason,
                    }],
                )
            }
            Some(Variant::Committed) => {
                let Some(reference) = reference else {
                    return unknown(None);
                };
                if let Some(p) = &resp.amount {
                    let want = hold.amount.minor
                        * 10i128.pow(u32::from(scale.saturating_sub(hold.amount.scale)));
                    match text(at(answer, p)).and_then(|t| parse_major(t, scale)) {
                        Some(m) if m == want => {}
                        _ => return unknown(Some(reference)),
                    }
                }
                committed(reference)
            }
        }
    }

    /// Sends a request, once (ADR-0039): the rail decides its fate, and its answer is read back.
    /// A lost answer is followed by exactly one lookup. A collection's commit records its deposit.
    pub fn request(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        op: &str,
        hold: &HoldRef,
        key: &str,
    ) -> Result<(Value, bool), SimError> {
        let (_, o) = self.op(binding, op)?;
        self.posts.push((binding.to_owned(), key.to_owned()));
        let fate = self
            .script
            .get(&self.posts.len())
            .cloned()
            .unwrap_or(Fate::Commit);
        let scale = ledger.scale(&hold.amount.currency)?;
        let k = (binding.to_owned(), key.to_owned());
        let decided = |f: &Fate| match f {
            Fate::Abort(why) => Final::Aborted(why.clone()),
            _ => Final::Committed(hold.amount.minor),
        };
        let fin = match &fate {
            Fate::Lose => None,
            Fate::Later(then) if matches!(**then, Fate::Lose) => None,
            Fate::Later(then) => Some(Final::Pending(Box::new(decided(then)))),
            f => Some(decided(f)),
        };
        let Some(fin) = fin else {
            // Lost on the way: the client asks `lookup` once, which finds nothing.
            return self.lookup(binding, hold, key, op);
        };
        // The rail has the key: a commit deposits a collection's money now.
        if o.custody == Custody::Internal {
            let m = match &fin {
                Final::Committed(m) => *m,
                Final::Pending(inner) => match **inner {
                    Final::Committed(m) => m,
                    _ => 0,
                },
                Final::Aborted(_) => 0,
            };
            if m > 0 {
                let a = Amount::of(m, &hold.amount.currency, hold.amount.scale)?;
                ledger.record_deposit(binding, &format!("ref-{key}"), &a)?;
            }
        }
        let r = Request {
            op: op.to_owned(),
            hold: hold.id.clone(),
            fate: fin,
        };
        let answer = Self::render(o, key, &r, &hold.amount, scale);
        self.requests.insert(k, r);
        Ok((self.read(o, hold, binding, key, &answer, scale), false))
    }

    /// The adapter's `lookup` under `key`: the request's fate, or "not found" (`Unknown`, and
    /// `true` as the second value, for the A4 evidence).
    pub fn lookup(
        &mut self,
        binding: &str,
        hold: &HoldRef,
        key: &str,
        op: &str,
    ) -> Result<(Value, bool), SimError> {
        let (_, o) = self.op(binding, op)?;
        self.lookups.push((binding.to_owned(), key.to_owned()));
        let k = (binding.to_owned(), key.to_owned());
        let scale = nolos_currency::CurrencyTable::iso()
            .scale(&hold.amount.currency)
            .unwrap_or(hold.amount.scale);
        let Some(r) = self.requests.get_mut(&k) else {
            let probe = Value::HoldProbe {
                hold: hold.id.clone(),
                binding: binding.to_owned(),
                key: key.to_owned(),
                op: o.name.clone(),
                amount: hold.amount.clone(),
                reference: None,
            };
            return Ok((Value::Enum("Unknown".into(), vec![probe]), true));
        };
        // A pending request is decided by the time anyone asks again.
        if let Final::Pending(inner) = &r.fate {
            r.fate = (**inner).clone();
        }
        let r = r.clone();
        let answer = Self::render(o, key, &r, &hold.amount, scale);
        Ok((self.read(o, hold, binding, key, &answer, scale), false))
    }

    /// How many times `(binding, key)` was sent.
    pub fn sent(&self, binding: &str, key: &str) -> usize {
        self.posts
            .iter()
            .filter(|(b, k)| b == binding && k == key)
            .count()
    }
}
