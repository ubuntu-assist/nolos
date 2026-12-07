//! Callbacks at the rail (P1.3, ADR-0068 decision 6). A rail whose adapter has `callback`
//! clauses calls back once when it decides a request, at once or late: not under `lost_callback`,
//! twice under `duplicate_callback`, and never about the commit of `late_success_after_abort`,
//! which the rail reports by itself (P1.4). The callback's body is written through the
//! operation's `callback` paths, as the rail would write it.

use nolos_rails::{CallbackKey, Custody, Variant};

use super::{put, Final, Rails, Request, J};
use crate::faults::{Deposit, FateFault, FaultSet};
use crate::json::Json;

/// A callback the rail made and the runtime has not received yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackEvent {
    /// The binding.
    pub binding: String,
    /// Our key.
    pub key: String,
    /// The fate it reports: `Committed` or `Aborted`.
    pub fate: &'static str,
    /// The body, as JSON.
    pub body: Json,
    /// The headers the rail sets besides its signature: the key, when it travels in one.
    pub headers: Vec<(String, String)>,
}

fn json(j: &J) -> Json {
    match j {
        J::Str(s) => Json::Str(s.clone()),
        J::Obj(m) => Json::Obj(m.iter().map(|(k, v)| (k.clone(), json(v))).collect()),
    }
}

impl Rails {
    /// The operation of `binding` a callback about a hold (`internal` false) or a collection
    /// (`internal` true) is about: the one of that custody with a `callback` clause.
    pub(crate) fn callback_op(&self, binding: &str, internal: bool) -> Option<String> {
        let want = if internal {
            Custody::Internal
        } else {
            Custody::Outbound
        };
        self.adapters
            .get(binding)?
            .ops
            .iter()
            .find(|o| o.custody == want && o.callback.is_some())
            .map(|o| o.name.clone())
    }

    /// How many times the rail calls back about a request `plan` decides, on `binding`'s
    /// operation `op`.
    pub(super) fn callbacks_for(&mut self, binding: &str, op: &str, plan: &FaultSet) -> u8 {
        let has = self
            .adapters
            .get(binding)
            .and_then(|a| a.ops.iter().find(|o| o.name == op))
            .is_some_and(|o| o.callback.is_some());
        if !has || plan.fate == Some(FateFault::LostCallback) {
            return 0;
        }
        if plan.deposit == Some(Deposit::DuplicateCallback) {
            // On an adapter that calls back, the event delivered twice is the callback, on
            // payouts too.
            self.used.insert((binding.to_owned(), "duplicate_callback"));
            return 2;
        }
        1
    }

    /// The rail decided the request under `k`: it calls back, as many times as it was to.
    pub(super) fn call_back(&mut self, k: &(String, String)) {
        let Some(r) = self.requests.get_mut(k) else {
            return;
        };
        let fate = match &r.fate {
            Final::Committed(_) => "Committed",
            Final::Aborted(_) => "Aborted",
            Final::Pending(_) => return,
        };
        // Once: a request is decided once.
        let times = std::mem::take(&mut r.callbacks);
        let r: Request = r.clone();
        let Some(o) = self
            .adapters
            .get(&k.0)
            .and_then(|a| a.ops.iter().find(|o| o.name == r.op))
        else {
            return;
        };
        let Some(cb) = &o.callback else {
            return;
        };
        let mut body = J::Obj(Vec::new());
        let mut headers = Vec::new();
        match &cb.key {
            CallbackKey::Path(p) => put(&mut body, p, J::Str(k.1.clone())),
            CallbackKey::Header(h) => headers.push((h.clone(), k.1.clone())),
        }
        let (variant, reason, minor) = match &r.fate {
            Final::Committed(m) => (Variant::Committed, None, *m),
            Final::Aborted(why) => (Variant::Aborted, Some(why.clone()), r.hold_minor),
            Final::Pending(_) => return,
        };
        put(&mut body, &cb.status, J::Str(Self::state_for(o, variant)));
        if let Some(p) = &cb.reference {
            put(&mut body, p, J::Str(format!("ref-{}", k.1)));
        }
        if let Some(p) = &cb.amount {
            if let Some(t) = nolos_rails::format_major(minor, r.scale) {
                put(&mut body, p, J::Str(t));
            }
        }
        if let (Some(p), Some(why)) = (&cb.reason, reason) {
            put(&mut body, p, J::Str(why));
        }
        let e = CallbackEvent {
            binding: k.0.clone(),
            key: k.1.clone(),
            fate,
            body: json(&body),
            headers,
        };
        for _ in 0..times {
            self.callbacks.push(e.clone());
        }
    }
}
