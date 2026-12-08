//! Callbacks at the rail (P1.3, ADR-0068 decision 6). A rail whose adapter has `callback`
//! clauses calls back once when it decides a request, at once or late: not under `lost_callback`,
//! twice under `duplicate_callback`, and never about the commit of `late_success_after_abort`,
//! which the rail reports by itself (P1.4). The callback's body is written through the
//! operation's `callback` paths, as the rail would write it.
//!
//! `forged_callback(kind)` (ADR-0069) adds a callback the runtime must refuse: a forged
//! `Committed` when the rail receives the request, or the rail's own callback replayed past the
//! signature window. It applies only to an adapter that authenticates its callbacks.

use nolos_rails::{CallbackKey, Custody, Variant};

use super::{put, Final, Rails, Request, J};
use crate::faults::{Deposit, FateFault, FaultSet, Forgery};
use crate::json::Json;

/// How long after the rail's callback its replay comes: past the 5-minute window (D13).
pub const REPLAY_AFTER: i128 = 360_000;

/// A callback the rail made, or someone forged, and the runtime has not received yet.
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
    /// When it arrives.
    pub at: i128,
    /// When it was signed: `at`, except for a replay.
    pub signed_at: i128,
    /// How it was forged, if it was (ADR-0069).
    pub forged: Option<Forgery>,
}

impl CallbackEvent {
    /// Whether it says the same as `other`: what the runtime deduplicates on.
    pub fn same(&self, other: &CallbackEvent) -> bool {
        self.binding == other.binding
            && self.key == other.key
            && self.fate == other.fate
            && self.body == other.body
            && self.headers == other.headers
    }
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

    /// `binding`'s `callback_auth` scheme, if its adapter calls back.
    pub fn callback_scheme(&self, binding: &str) -> Option<&'static str> {
        self.adapters
            .get(binding)?
            .callback_auth
            .as_ref()
            .map(nolos_rails::CallbackAuth::scheme)
    }

    /// Whether `binding`'s operation `op` calls back with a scheme that authenticates.
    fn signed(&self, binding: &str, op: &str) -> bool {
        let has = self
            .adapters
            .get(binding)
            .and_then(|a| a.ops.iter().find(|o| o.name == op))
            .is_some_and(|o| o.callback.is_some());
        has && matches!(
            self.callback_scheme(binding),
            Some("hmac_sha256" | "jws" | "mtls" | "url_token")
        )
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

    /// The forgery a request on `binding`'s `op` meets, if it can meet one.
    pub(super) fn forgery_for(&self, binding: &str, op: &str, plan: &FaultSet) -> Option<Forgery> {
        plan.forgery.filter(|_| self.signed(binding, op))
    }

    /// The callback about `r` under `k`, saying `fate`, if its operation calls back.
    fn callback(
        &self,
        k: &(String, String),
        r: &Request,
        fate: &Final,
        at: i128,
    ) -> Option<CallbackEvent> {
        let o = self
            .adapters
            .get(&k.0)
            .and_then(|a| a.ops.iter().find(|o| o.name == r.op))?;
        let cb = o.callback.as_ref()?;
        let mut body = J::Obj(Vec::new());
        let mut headers = Vec::new();
        match &cb.key {
            CallbackKey::Path(p) => put(&mut body, p, J::Str(k.1.clone())),
            CallbackKey::Header(h) => headers.push((h.clone(), k.1.clone())),
        }
        let (variant, said, reason, minor) = match fate {
            Final::Committed(m) => (Variant::Committed, "Committed", None, *m),
            Final::Aborted(why) => (Variant::Aborted, "Aborted", Some(why.clone()), r.hold_minor),
            Final::Pending(_) => return None,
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
        Some(CallbackEvent {
            binding: k.0.clone(),
            key: k.1.clone(),
            fate: said,
            body: json(&body),
            headers,
            at,
            signed_at: at,
            forged: None,
        })
    }

    /// The rail received the request under `k`: a forger claims it committed (ADR-0069).
    pub(super) fn forge(&mut self, k: &(String, String), now: i128) {
        let Some(r) = self.requests.get(k).cloned() else {
            return;
        };
        let Some(kind) = r.forgery.filter(|f| *f != Forgery::Replay) else {
            return;
        };
        let claim = Final::Committed(r.hold_minor);
        if let Some(mut e) = self.callback(k, &r, &claim, now) {
            e.forged = Some(kind);
            self.callbacks.push(e);
            self.used.insert((k.0.clone(), "forged_callback"));
        }
    }

    /// The rail decided the request under `k`: it calls back, as many times as it was to, and
    /// under `forged_callback("replay")` its callback comes again past the window.
    pub(super) fn call_back(&mut self, k: &(String, String), now: i128) {
        let Some(r) = self.requests.get_mut(k) else {
            return;
        };
        if matches!(r.fate, Final::Pending(_)) {
            return;
        }
        // Once: a request is decided once.
        let times = std::mem::take(&mut r.callbacks);
        let r: Request = r.clone();
        let Some(e) = self.callback(k, &r, &r.fate, now) else {
            return;
        };
        for _ in 0..times {
            self.callbacks.push(e.clone());
        }
        if times > 0 && r.forgery == Some(Forgery::Replay) {
            let mut replay = e;
            replay.at = now + REPLAY_AFTER;
            replay.forged = Some(Forgery::Replay);
            self.callbacks.push(replay);
            self.used.insert((k.0.clone(), "forged_callback"));
        }
    }

    /// The callbacks that have arrived by `now`, taken from the queue in order.
    pub fn arrived(&mut self, now: i128) -> Vec<CallbackEvent> {
        let (due, later) = std::mem::take(&mut self.callbacks)
            .into_iter()
            .partition(|e| e.at <= now);
        self.callbacks = later;
        due
    }

    /// When the next callback still on its way arrives.
    pub(super) fn next_callback(&self) -> Option<i128> {
        self.callbacks.iter().map(|e| e.at).min()
    }
}
