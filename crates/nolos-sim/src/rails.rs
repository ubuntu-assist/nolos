//! Scripted rails (ADR-0046 decision 5, ADR-0047). A rail decides what happens to each request
//! from the faults of its binding (or the per-request script of the simulator's own tests),
//! renders its answer through the adapter's `response` paths and `map_state`, and the simulator
//! reads it back with `HttpRail`'s rules: an exact amount, the key echo, a missing field or an
//! unmapped state as `Unknown`, and one lookup after an answer that may never have been read.
//! The rail also keeps a balance per MSISDN, so a test can see what a customer was charged.

use std::collections::BTreeMap;

use std::sync::Arc;

use nolos_rails::{parse_major, Adapter, Custody, OpDef, Variant};

#[path = "rails_serve.rs"]
pub mod serve;

#[path = "rails_finality.rs"]
mod finality;

#[path = "rails_callback.rs"]
mod callback;
pub use callback::CallbackEvent;

use crate::faults::{Answer, Deposit, FateFault, FaultSet};
use crate::ledger::Ledger;
use crate::value::{Amount, HoldRef, Value};
use crate::SimError;

/// What the rail does with one request, in the simulator's own tests (ADR-0046).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Executes it and answers `Committed`.
    Commit,
    /// Refuses it and answers `Aborted` with this reason.
    Abort(String),
    /// Never receives it: the answer is lost, and a lookup finds nothing.
    Lose,
    /// Answers "not yet"; a later lookup gives this fate.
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

/// When a pending request is decided.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Due {
    /// When anyone next asks.
    NextLookup,
    /// At this time.
    At(i128),
    /// Never: `stuck_pending`.
    Never,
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
    due: Due,
    /// `late_success_after_abort`: when the rail commits what it reported aborted.
    flip_at: Option<i128>,
    /// The rail contradicted its own final abort (A1 broken, or A1′ past `abort_final_after`):
    /// the rail's fault, not the program's.
    pub flipped: bool,
    /// When the rail reported it aborted, for A1′ (ADR-0064).
    aborted_at: Option<i128>,
    party: Option<String>,
    internal: bool,
    currency: String,
    scale: u8,
    deposit: Option<Deposit>,
    /// The hold's amount, in minor units of `scale`.
    hold_minor: i128,
    /// How many times the rail calls back when it decides it (ADR-0068 decision 6).
    callbacks: u8,
    /// The forgery it meets (ADR-0069).
    forgery: Option<crate::faults::Forgery>,
}

/// A deposit a rail made into a collection account, for a host that keeps its own ledger
/// (`nolos sim serve`, ADR-0050).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositEvent {
    /// The binding.
    pub binding: String,
    /// The rail's reference.
    pub rail_ref: String,
    /// How much.
    pub amount: Amount,
    /// The key of the request it settles.
    pub key: String,
}

/// A report a rail made by itself, not in answer to a request: in the simulator, a rail
/// committing what it reported aborted (`late_success_after_abort`), as a callback or a statement
/// would bring it (P1.4, ADR-0065).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailReport {
    /// The binding.
    pub binding: String,
    /// The key.
    pub key: String,
    /// The fate it reports: `Committed` or `Aborted`.
    pub reported: &'static str,
}

/// What the rail did with a request it was sent.
enum Accepted {
    /// It never received it (`not_found`).
    Lost,
    /// It has it; its answer facet, if any.
    Took(Option<Answer>),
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

/// What an answer was, beside its outcome: for A4 and for ADR-0047 decision 5.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// The lookup found nothing under the key.
    pub not_found: bool,
    /// The rail committed an amount other than the hold's.
    pub amount_mismatch: bool,
    /// A failure from a rail with `aborts_final = false` was reported under the key for the
    /// first time: its hold and when, for the `abort_reported` entry (ADR-0064 D5).
    pub abort_reported: Option<(String, i128)>,
    /// The failure is not final yet: it is, at this time (A1′, ADR-0064).
    pub abort_final_at: Option<i128>,
}

/// An operation of a binding's adapter, kept alive with it.
pub(crate) struct OpRef {
    adapter: Arc<Adapter>,
    i: usize,
}

impl std::ops::Deref for OpRef {
    type Target = OpDef;
    fn deref(&self) -> &OpDef {
        &self.adapter.ops[self.i]
    }
}

/// The scripted rails of one simulation.
#[derive(Clone, Debug, Default)]
pub struct Rails {
    adapters: BTreeMap<String, Arc<Adapter>>,
    /// The fate of the n-th request (1-based), for the simulator's own tests.
    pub script: BTreeMap<usize, Fate>,
    /// The faults of each binding (ADR-0047).
    pub faults: BTreeMap<String, FaultSet>,
    /// Every request sent, in order: `(binding, key)`.
    pub posts: Vec<(String, String)>,
    /// Every lookup asked, in order.
    pub lookups: Vec<(String, String)>,
    /// What each binding has under each key.
    pub requests: BTreeMap<(String, String), Request>,
    /// Requests lost before the rail (`not_found(after = D)`): "pending" until this time.
    lost: BTreeMap<(String, String), i128>,
    /// Balances at the rails, per MSISDN, in XAF minor units (ADR-0047 decision 9).
    pub balances: BTreeMap<String, i128>,
    /// Each time a rail contradicted a final answer it gave (A1 broken): a rail's fault.
    pub broken_a1: Vec<String>,
    /// Sabotage: an `Aborted` answer is read as `Committed`.
    pub misread_aborts: bool,
    /// The next request is lost on the way, whatever the faults say (the pause of
    /// `run::Faults::pause`).
    pub lose_next: bool,
    /// Every deposit event the rails delivered, duplicates included.
    pub deliveries: usize,
    /// When set, deposits go here instead of into the simulator's ledger (ADR-0050).
    pub deposit_events: Option<Vec<DepositEvent>>,
    /// The reports the rails made by themselves and the runtime has not settled yet (ADR-0065).
    pub reports: Vec<RailReport>,
    /// Each fault the rails applied, by binding: one given that changed nothing is not here, so a
    /// runner can reject it (a fate on a binding never asked, a deposit fault on a payout).
    pub used: std::collections::BTreeSet<(String, &'static str)>,
    /// The callbacks the rails made and the runtime has not received yet (ADR-0068).
    pub callbacks: Vec<CallbackEvent>,
}

impl Rails {
    /// Rails for `bindings` (binding, adapter name), whose adapters are in `table`: the
    /// built-ins and the package's own (ADR-0062).
    pub fn new(
        bindings: &[(String, String)],
        table: &nolos_rails::Rails,
    ) -> Result<Self, SimError> {
        let mut adapters = BTreeMap::new();
        for (binding, adapter) in bindings {
            let name = adapter.rsplit("::").next().unwrap_or(adapter);
            let b = table
                .find(name)
                .ok_or_else(|| SimError::Ir(format!("no adapter `{name}`")))?;
            adapters.insert(binding.clone(), Arc::clone(&b.adapter));
        }
        Ok(Rails {
            adapters,
            ..Rails::default()
        })
    }

    pub(crate) fn op(&self, binding: &str, op: &str) -> Result<OpRef, SimError> {
        let a = self
            .adapters
            .get(binding)
            .ok_or_else(|| SimError::Ir(format!("no rail binding `{binding}`")))?;
        let i = a
            .ops
            .iter()
            .position(|o| o.name == op)
            .ok_or_else(|| SimError::Ir(format!("`{binding}` has no operation `{op}`")))?;
        Ok(OpRef {
            adapter: Arc::clone(a),
            i,
        })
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
    fn render(o: &OpDef, key: &str, r: &Request, hold_minor: i128) -> J {
        let mut j = J::Obj(Vec::new());
        let resp = &o.response;
        put(&mut j, &resp.reference, J::Str(format!("ref-{key}")));
        if let Some(k) = &resp.key {
            put(&mut j, k, J::Str(key.to_owned()));
        }
        let (variant, reason, minor) = match &r.fate {
            Final::Committed(m) => (Variant::Committed, None, *m),
            Final::Aborted(why) => (Variant::Aborted, Some(why.clone()), hold_minor),
            Final::Pending(_) => (Variant::Unknown, None, hold_minor),
        };
        put(&mut j, &resp.status, J::Str(Self::state_for(o, variant)));
        if let Some(p) = &resp.amount {
            if let Some(t) = nolos_rails::format_major(minor, r.scale) {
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
    ) -> (Value, Marks) {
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
        let plain = Marks::default();
        if let Some(k) = &resp.key {
            if text(at(answer, k)) != Some(key) {
                return (unknown(None), plain);
            }
        }
        let reference = text(at(answer, &resp.reference)).map(str::to_owned);
        let Some(state) = text(at(answer, &resp.status)) else {
            return (unknown(reference), plain);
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
            None | Some(Variant::Unknown) => (unknown(reference), plain),
            Some(Variant::Aborted) => {
                if self.misread_aborts {
                    return (committed(reference.unwrap_or_default()), plain);
                }
                let reason = match &resp.reason {
                    Some(p) => match text(at(answer, p)) {
                        Some(r) => r.to_owned(),
                        None => return (unknown(reference), plain),
                    },
                    None => state.to_owned(),
                };
                let abort = Value::Abort {
                    hold: hold.id.clone(),
                    reason,
                };
                (Value::Enum("Aborted".into(), vec![abort]), plain)
            }
            Some(Variant::Committed) => {
                let Some(reference) = reference else {
                    return (unknown(None), plain);
                };
                if let Some(p) = &resp.amount {
                    let want = hold.amount.minor
                        * 10i128.pow(u32::from(scale.saturating_sub(hold.amount.scale)));
                    match text(at(answer, p)).and_then(|t| parse_major(t, scale)) {
                        Some(m) if m == want => {}
                        Some(_) => {
                            let marks = Marks {
                                amount_mismatch: true,
                                ..plain
                            };
                            return (unknown(Some(reference)), marks);
                        }
                        None => return (unknown(Some(reference)), plain),
                    }
                }
                (committed(reference), plain)
            }
        }
    }

    /// What the rail does with the n-th request on `binding`: its faults, or the script.
    fn plan(&mut self, binding: &str, n: usize) -> FaultSet {
        if std::mem::take(&mut self.lose_next) {
            let mut f = self.faults.get(binding).cloned().unwrap_or_default();
            f.answer = None;
            f.fate = Some(FateFault::NotFound(0));
            return f;
        }
        if let Some(f) = self.faults.get(binding) {
            return f.clone();
        }
        let fate = match self.script.get(&n) {
            None | Some(Fate::Commit) => FateFault::Ok,
            Some(Fate::Abort(why)) => FateFault::Fail(why.clone()),
            Some(Fate::Lose) => FateFault::NotFound(0),
            Some(Fate::Later(then)) => match &**then {
                Fate::Abort(why) => return late_abort(why),
                Fate::Lose => FateFault::NotFound(0),
                _ => FateFault::LostCallback,
            },
        };
        FaultSet {
            fate: Some(fate),
            ..FaultSet::default()
        }
    }

    /// A request is executed: a commit moves the money at the rail, and a collection's deposit
    /// arrives in our account (ADR-0025 H4), as the deposit facet says.
    fn execute(&mut self, ledger: &mut Ledger, binding: &str, key: &str) -> Result<(), SimError> {
        let Some(r) = self
            .requests
            .get(&(binding.to_owned(), key.to_owned()))
            .cloned()
        else {
            return Ok(());
        };
        let Final::Committed(m) = r.fate else {
            return Ok(());
        };
        if let Some(p) = &r.party {
            let b = self.balances.entry(p.clone()).or_insert(0);
            if r.internal {
                *b -= m;
            } else {
                *b += m;
            }
        }
        // ADR-0073: a rail whose deposit evidence is our lookup reports no deposit by itself, so
        // no deposit fault applies to it.
        if r.internal && !self.deposit_by_lookup(binding) {
            // A deposit fault applies to a collection's committed request only.
            if let Some(name) = deposit_name(r.deposit.as_ref()) {
                self.used.insert((binding.to_owned(), name));
            }
            let deposited = match &r.deposit {
                Some(Deposit::Excess(n)) => m + n.minor,
                Some(Deposit::Mismatch(n)) => n.minor,
                _ => m,
            };
            if deposited > 0 {
                let a = Amount::of(deposited, &r.currency, r.scale)?;
                let reference = format!("ref-{key}");
                let twice = r.deposit == Some(Deposit::DuplicateCallback);
                // The rail's event, delivered again with `duplicate_callback`: recorded once
                // (ADR-0025).
                for _ in 0..if twice { 2 } else { 1 } {
                    match &mut self.deposit_events {
                        Some(events) => events.push(DepositEvent {
                            binding: binding.to_owned(),
                            rail_ref: reference.clone(),
                            amount: a.clone(),
                            key: key.to_owned(),
                        }),
                        None => ledger.record_deposit(binding, &reference, &a, Some(key))?,
                    }
                    self.deliveries += 1;
                }
            }
        }
        Ok(())
    }

    /// When the rails next decide something by themselves: a late fate, or a rail committing
    /// what it reported aborted.
    pub fn next_event(&self) -> Option<i128> {
        self.requests
            .values()
            .filter_map(|r| match (&r.fate, &r.due, r.flip_at) {
                (Final::Pending(_), Due::At(t), _) => Some(*t),
                (Final::Aborted(_), _, Some(t)) => Some(t),
                _ => None,
            })
            .chain(self.next_callback())
            .min()
    }

    /// Decides what is due by `now`: late fates, and a rail breaking A1.
    pub fn advance(&mut self, ledger: &mut Ledger, now: i128) -> Result<(), SimError> {
        let keys: Vec<(String, String)> = self.requests.keys().cloned().collect();
        for k in keys {
            self.decide(ledger, &k, now, false)?;
        }
        Ok(())
    }

    fn decide(
        &mut self,
        ledger: &mut Ledger,
        k: &(String, String),
        now: i128,
        asked: bool,
    ) -> Result<(), SimError> {
        let Some(r) = self.requests.get_mut(k) else {
            return Ok(());
        };
        let mut executed = false;
        let mut decided = false;
        if let Final::Pending(then) = &r.fate {
            let due = match r.due {
                Due::NextLookup => asked,
                Due::At(t) => now >= t,
                Due::Never => false,
            };
            if due {
                r.fate = (**then).clone();
                executed = matches!(r.fate, Final::Committed(_));
                decided = true;
            }
        }
        let abort_final_after = self
            .adapters
            .get(&k.0)
            .filter(|a| !a.aborts_final)
            .and_then(|a| a.abort_final_after_ms)
            .map(i128::from);
        if let (Some(t), Final::Aborted(_)) = (r.flip_at, &r.fate) {
            if now >= t {
                // `late_success_after_abort`: the rail commits what it reported aborted. Within
                // `abort_final_after` of its report that is allowed (A1′, ADR-0064); a final
                // abort, or one past it, is contradicted (A1 broken).
                let m = r.hold_minor;
                r.fate = Final::Committed(m);
                r.flip_at = None;
                let within = match (abort_final_after, r.aborted_at) {
                    (Some(d), Some(at)) => t < at + d,
                    _ => false,
                };
                self.reports.push(RailReport {
                    binding: k.0.clone(),
                    key: k.1.clone(),
                    reported: "Committed",
                });
                if !within {
                    r.flipped = true;
                    self.broken_a1.push(match abort_final_after {
                        Some(d) => format!(
                            "`{}` reported key `{}` aborted, then committed it past its \
                             abort_final_after of {d} ms (A1′)",
                            k.0, k.1
                        ),
                        None => format!(
                            "`{}` reported key `{}` aborted, then committed it",
                            k.0, k.1
                        ),
                    });
                }
                executed = true;
            }
        }
        if decided {
            self.call_back(k, now);
        }
        if executed {
            self.execute(ledger, &k.0, &k.1)?;
        }
        Ok(())
    }

    /// The rail side of a request: it is recorded, decided by the binding's faults and, if it
    /// commits, executed.
    #[allow(clippy::too_many_arguments)]
    fn accept(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        op: &str,
        hold: &HoldRef,
        key: &str,
        party: Option<&str>,
        now: i128,
    ) -> Result<Accepted, SimError> {
        let o = self.op(binding, op)?;
        self.posts.push((binding.to_owned(), key.to_owned()));
        // The script counts requests across bindings, from 1.
        let paused = self.lose_next;
        let plan = self.plan(binding, self.posts.len());
        if !paused && self.faults.contains_key(binding) {
            for name in [plan.answer_name(), plan.fate_name()].into_iter().flatten() {
                self.used.insert((binding.to_owned(), name));
            }
        }
        let scale = ledger.scale(&hold.amount.currency)?;
        let unit = 10i128.pow(u32::from(scale.saturating_sub(hold.amount.scale)));
        let k = (binding.to_owned(), key.to_owned());
        let mut committed = hold.amount.minor * unit;
        if let Some(Answer::CommitAmount(a)) = &plan.answer {
            committed = a.minor;
        }
        let (fate, due, flip_at) = match plan.fate.clone().unwrap_or(FateFault::Ok) {
            FateFault::Ok => (Final::Committed(committed), Due::Never, None),
            FateFault::Fail(why) => (Final::Aborted(why), Due::Never, None),
            FateFault::LateSuccess(d) => (
                Final::Pending(Box::new(Final::Committed(committed))),
                Due::At(now + d),
                None,
            ),
            // A scripted late abort (`Fate::Later(Abort)`) is decided at the next lookup.
            FateFault::LateFailure(d) if d < 0 => (
                Final::Pending(Box::new(Final::Aborted("declined".into()))),
                Due::NextLookup,
                None,
            ),
            FateFault::LateFailure(d) => (
                Final::Pending(Box::new(Final::Aborted("failed".into()))),
                Due::At(now + d),
                None,
            ),
            FateFault::StuckPending => (
                Final::Pending(Box::new(Final::Committed(committed))),
                Due::Never,
                None,
            ),
            FateFault::LostCallback => (
                Final::Pending(Box::new(Final::Committed(committed))),
                Due::NextLookup,
                None,
            ),
            FateFault::LateSuccessAfterAbort(d) => {
                (Final::Aborted("failed".into()), Due::Never, Some(now + d))
            }
            FateFault::NotFound(d) => {
                // Lost before the rail.
                self.lost.insert(k, now + d);
                return Ok(Accepted::Lost);
            }
        };
        let aborted_at = matches!(fate, Final::Aborted(_)).then_some(now);
        let callbacks = self.callbacks_for(binding, op, &plan);
        let forgery = self.forgery_for(binding, op, &plan);
        self.requests.insert(
            k.clone(),
            Request {
                op: op.to_owned(),
                hold: hold.id.clone(),
                fate,
                due,
                flip_at,
                flipped: false,
                aborted_at,
                party: party.map(str::to_owned),
                internal: o.custody == Custody::Internal,
                currency: hold.amount.currency.clone(),
                scale,
                deposit: plan.deposit.clone(),
                hold_minor: hold.amount.minor * unit,
                callbacks,
                forgery,
            },
        );
        self.forge(&k, now);
        self.call_back(&k, now);
        self.execute(ledger, binding, key)?;
        Ok(Accepted::Took(plan.answer))
    }

    /// Sends a request, once (ADR-0039): the rail decides its fate, and its answer is read back.
    /// A lost answer is followed by exactly one lookup; a 409 by none.
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        op: &str,
        hold: &HoldRef,
        key: &str,
        party: Option<&str>,
        now: i128,
    ) -> Result<(Value, Marks), SimError> {
        let o = self.op(binding, op)?;
        let scale = ledger.scale(&hold.amount.currency)?;
        let unit = 10i128.pow(u32::from(scale.saturating_sub(hold.amount.scale)));
        let k = (binding.to_owned(), key.to_owned());
        let answer = match self.accept(ledger, binding, op, hold, key, party, now)? {
            // The client times out and asks once.
            Accepted::Lost => return self.lookup(ledger, binding, hold, key, op, now),
            Accepted::Took(a) => a,
        };
        match answer {
            Some(Answer::Timeout | Answer::Http5xxButDone) => {
                self.lookup(ledger, binding, hold, key, op, now)
            }
            Some(Answer::DuplicateRejected) => {
                let probe = Value::HoldProbe {
                    hold: hold.id.clone(),
                    binding: binding.to_owned(),
                    key: key.to_owned(),
                    op: o.name.clone(),
                    amount: hold.amount.clone(),
                    reference: None,
                };
                Ok((Value::Enum("Unknown".into(), vec![probe]), Marks::default()))
            }
            _ => {
                let r = self
                    .requests
                    .get(&k)
                    .cloned()
                    .ok_or_else(|| SimError::Runtime("a request vanished".into()))?;
                let answer = Self::render(&o, key, &r, hold.amount.minor * unit);
                let read = self.read(&o, hold, binding, key, &answer, scale);
                let reference = text(at(&answer, &o.response.reference)).map(str::to_owned);
                Ok(self.non_final(ledger, binding, key, &o.name, hold, reference, read, now))
            }
        }
    }

    /// The adapter's `lookup` under `key`: the request's fate, "pending", or "not found".
    pub fn lookup(
        &mut self,
        ledger: &mut Ledger,
        binding: &str,
        hold: &HoldRef,
        key: &str,
        op: &str,
        now: i128,
    ) -> Result<(Value, Marks), SimError> {
        let o = self.op(binding, op)?;
        self.lookups.push((binding.to_owned(), key.to_owned()));
        let k = (binding.to_owned(), key.to_owned());
        let scale = ledger.scale(&hold.amount.currency)?;
        let unit = 10i128.pow(u32::from(scale.saturating_sub(hold.amount.scale)));
        self.decide(ledger, &k, now, true)?;
        let probe = Value::HoldProbe {
            hold: hold.id.clone(),
            binding: binding.to_owned(),
            key: key.to_owned(),
            op: o.name.clone(),
            amount: hold.amount.clone(),
            reference: None,
        };
        let Some(r) = self.requests.get(&k).cloned() else {
            // Lost before the rail: "pending" while it may still be in flight, then "not found".
            let pending = self.lost.get(&k).is_some_and(|until| now < *until);
            let marks = Marks {
                not_found: !pending,
                ..Marks::default()
            };
            return Ok((Value::Enum("Unknown".into(), vec![probe]), marks));
        };
        let answer = Self::render(&o, key, &r, hold.amount.minor * unit);
        let read = self.read(&o, hold, binding, key, &answer, scale);
        let reference = text(at(&answer, &o.response.reference)).map(str::to_owned);
        Ok(self.non_final(ledger, binding, key, &o.name, hold, reference, read, now))
    }

    /// Until when a request lost before the rail is still reported "pending", if it was lost.
    pub fn lost_until(&self, binding: &str, key: &str) -> Option<i128> {
        self.lost
            .get(&(binding.to_owned(), key.to_owned()))
            .copied()
    }

    /// How many times `(binding, key)` was sent.
    pub fn sent(&self, binding: &str, key: &str) -> usize {
        self.posts
            .iter()
            .filter(|(b, k)| b == binding && k == key)
            .count()
    }
}

/// A scripted late abort: "not yet", then aborted at the next lookup (a negative delay).
fn late_abort(_why: &str) -> FaultSet {
    FaultSet {
        fate: Some(FateFault::LateFailure(-1)),
        ..FaultSet::default()
    }
}

/// The name of a deposit fault.
fn deposit_name(d: Option<&Deposit>) -> Option<&'static str> {
    d.map(|d| match d {
        Deposit::Excess(_) => "excess_deposit",
        Deposit::Mismatch(_) => "deposit_mismatch",
        Deposit::DuplicateCallback => "duplicate_callback",
    })
}
