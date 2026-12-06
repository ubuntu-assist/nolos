//! The simulator's ledger: a Rust port of `InMemoryLedger` (ADR-0046 decision 3), with the same
//! accounts, moves and refusals. Every operation is a balanced double-entry transaction, and
//! `Money` and `Remainder` are tokens in a live set, so the program's custody can be checked
//! against what the program holds.

use std::collections::{BTreeMap, BTreeSet};

use nolos_currency::CurrencyTable;

pub use crate::resolve::{ResolutionRec, SuspenseRec};
use crate::value::{divide, pow10, Amount, HoldKind, HoldRef, Rounding, Value};
use crate::SimError;

#[path = "ledger_aborts.rs"]
mod aborts;

/// A hold's state (`03` §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HoldState {
    /// Set aside.
    Reserved,
    /// Sent.
    Pending,
    /// Committed by its rail.
    Posted,
    /// Released.
    Voided,
    /// Taken into custody.
    Captured,
    /// Split into parts.
    Split,
    /// In front of a person.
    Escalated,
    /// Expired before it was sent.
    Expired,
    /// Resolved by a person: delivered, in full or in part (ADR-0058).
    Delivered,
    /// Resolved by a person: refunded to its source.
    Refunded,
    /// A collection resolved by a person: received, or not received.
    Resolved,
}

/// One leg of a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The transaction.
    pub tx: u64,
    /// The account.
    pub account: String,
    /// The currency.
    pub currency: String,
    /// The change.
    pub delta: i128,
}

/// A hold as the ledger keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldRec {
    /// Hold or collection.
    pub kind: HoldKind,
    /// Its state.
    pub state: HoldState,
    /// How much.
    pub amount: Amount,
    /// Where its funds go back to.
    pub source: String,
    /// When it expires.
    pub expiry: i128,
    /// Its binding, once sent (and always for a collection).
    pub binding: Option<String>,
    /// Its key, once sent.
    pub key: Option<String>,
    /// A collection's recorded deposit, in minor units.
    pub deposited: i128,
}

/// An escalation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Escalation {
    /// Its id.
    pub id: String,
    /// `hold`, `collection`, `suspense`, `probe` or `exception`.
    pub kind: &'static str,
    /// The hold it is about.
    pub hold: Option<String>,
    /// Why, as journal text.
    pub context: String,
}

/// A key bound by a write-ahead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRec {
    /// The hold it is bound to.
    pub hold: String,
    /// When.
    pub at: i128,
    /// When a final "not found" was recorded (A4 evidence).
    pub never_received_at: Option<i128>,
    /// When a rail with `aborts_final = false` first reported a failure under it (A1′,
    /// ADR-0064).
    pub first_abort_at: Option<i128>,
}

/// A deposit nobody's collection expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unattributed {
    /// The binding.
    pub binding: String,
    /// How much.
    pub amount: Amount,
    /// The rail's reference.
    pub rail_ref: String,
    /// Attributed by a resolution, and released to its destination.
    pub released: bool,
}

/// Accounts that pay to or receive from outside the ledger, so may go negative.
fn outside(account: &str) -> bool {
    account.starts_with("seed")
        || account.starts_with("external:")
        || account.starts_with("outbound:")
}

/// The ledger. `Clone`, so a transaction is a copy that is kept or dropped.
#[derive(Clone, Debug)]
pub struct Ledger {
    balances: BTreeMap<(String, String), i128>,
    /// Every entry so far.
    pub entries: Vec<Entry>,
    /// Every hold, by id.
    pub holds: BTreeMap<String, HoldRec>,
    /// Hold ids in creation order.
    pub order: Vec<String>,
    deposits: BTreeMap<(String, String), (Option<String>, i128)>,
    /// Unattributed deposits, `U(K)`.
    pub unattributed: Vec<Unattributed>,
    /// Every escalation, in order.
    pub escalations: Vec<Escalation>,
    /// Money in suspense, one record per escalation of money.
    pub suspense: Vec<SuspenseRec>,
    /// Every resolution, in order (ADR-0058).
    pub resolutions: Vec<ResolutionRec>,
    /// `[escalation] second_approver_above`, per currency, in minor units.
    pub second_approver_above: BTreeMap<String, i128>,
    escalation_of: BTreeMap<String, String>,
    exceptions: BTreeSet<(String, String)>,
    /// Keys bound by write-ahead.
    pub keys: BTreeMap<(String, String), KeyRec>,
    /// Live `Money` and `Remainder`: token to amount.
    pub live: BTreeMap<u64, Amount>,
    quotes: BTreeSet<u64>,
    next: u64,
    next_token: u64,
    /// The transaction running, if any.
    pub tx: Option<u64>,
    currencies: CurrencyTable,
}

impl Default for Ledger {
    fn default() -> Self {
        Ledger::new()
    }
}

impl Ledger {
    /// An empty ledger.
    pub fn new() -> Self {
        Ledger {
            balances: BTreeMap::new(),
            entries: Vec::new(),
            holds: BTreeMap::new(),
            order: Vec::new(),
            deposits: BTreeMap::new(),
            unattributed: Vec::new(),
            escalations: Vec::new(),
            suspense: Vec::new(),
            resolutions: Vec::new(),
            second_approver_above: BTreeMap::new(),
            escalation_of: BTreeMap::new(),
            exceptions: BTreeSet::new(),
            keys: BTreeMap::new(),
            live: BTreeMap::new(),
            quotes: BTreeSet::new(),
            next: 1,
            next_token: 1,
            tx: None,
            currencies: CurrencyTable::iso(),
        }
    }

    /// The default scale of `currency`.
    pub fn scale(&self, currency: &str) -> Result<u8, SimError> {
        self.currencies
            .scale(currency)
            .ok_or_else(|| SimError::Runtime(format!("unknown currency `{currency}`")))
    }

    /// Starts a transaction, numbered like the runtime's.
    pub fn begin(&mut self) {
        let id = self.next;
        self.next += 1;
        self.tx = Some(id);
    }

    fn id(&mut self, prefix: &str) -> String {
        let n = self.next;
        self.next += 1;
        format!("{prefix}{n}")
    }

    /// The balance of a raw account, e.g. `custody` or `K:mtn`.
    pub fn raw(&self, account: &str, currency: &str) -> i128 {
        self.balances
            .get(&(account.to_owned(), currency.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    /// Every account with a balance, and its balance.
    pub fn balances(&self) -> impl Iterator<Item = (&(String, String), &i128)> {
        self.balances.iter()
    }

    pub(crate) fn mv(
        &mut self,
        from: &str,
        to: &str,
        currency: &str,
        minor: i128,
    ) -> Result<(), SimError> {
        if minor < 0 {
            return Err(SimError::Runtime(format!("a negative move of {minor}")));
        }
        if minor == 0 {
            return Ok(());
        }
        let tx = match self.tx {
            Some(t) => t,
            None => {
                let t = self.next;
                self.next += 1;
                t
            }
        };
        for (account, delta) in [(from, -minor), (to, minor)] {
            let k = (account.to_owned(), currency.to_owned());
            let next = self.balances.get(&k).copied().unwrap_or(0) + delta;
            if next < 0 && !outside(account) {
                return Err(SimError::Runtime(format!(
                    "{account} would go negative in {currency}"
                )));
            }
            self.balances.insert(k, next);
            self.entries.push(Entry {
                tx,
                account: account.to_owned(),
                currency: currency.to_owned(),
                delta,
            });
        }
        Ok(())
    }

    /// New `Money` in custody, live.
    pub fn issue(&mut self, amount: Amount) -> Value {
        let token = self.next_token;
        self.next_token += 1;
        self.live.insert(token, amount.clone());
        Value::Money { token, amount }
    }

    fn remainder(&mut self, amount: Amount) -> Value {
        let token = self.next_token;
        self.next_token += 1;
        self.live.insert(token, amount.clone());
        Value::Remainder { token, amount }
    }

    /// Uses `Money` or a `Remainder` once.
    pub fn spend(&mut self, v: &Value) -> Result<Amount, SimError> {
        match v {
            Value::Money { token, amount } | Value::Remainder { token, amount } => {
                if self.live.remove(token).is_none() {
                    return Err(SimError::Runtime(format!("money {token} was already used")));
                }
                Ok(amount.clone())
            }
            other => Err(SimError::Runtime(format!("not money: {other:?}"))),
        }
    }

    /// The next quote token.
    pub fn quote_token(&mut self) -> u64 {
        let t = self.next_token;
        self.next_token += 1;
        t
    }

    fn rec(&mut self, id: &str) -> Result<&mut HoldRec, SimError> {
        self.holds
            .get_mut(id)
            .ok_or_else(|| SimError::Runtime(format!("unknown hold {id}")))
    }

    fn expect_state(id: &str, r: &HoldRec, states: &[HoldState]) -> Result<(), SimError> {
        if states.contains(&r.state) {
            Ok(())
        } else {
            Err(SimError::Runtime(format!(
                "hold {id} is {:?}, not {states:?}",
                r.state
            )))
        }
    }

    fn destination(to: &Value, currency: &str) -> Result<String, SimError> {
        match to {
            Value::Wallet(id) => Ok(format!("wallet:{id}")),
            Value::Account(id, c) if c == currency => Ok(format!("account:{id}")),
            other => Err(SimError::Runtime(format!(
                "cannot credit {currency} to {other:?}"
            ))),
        }
    }

    fn new_hold(&mut self, source: &str, a: &Amount, expiry: i128) -> Result<HoldRef, SimError> {
        let id = self.id("h");
        self.holds.insert(
            id.clone(),
            HoldRec {
                kind: HoldKind::Hold,
                state: HoldState::Reserved,
                amount: a.clone(),
                source: source.to_owned(),
                expiry,
                binding: None,
                key: None,
                deposited: 0,
            },
        );
        self.order.push(id.clone());
        self.mv(source, &format!("hold:{id}"), &a.currency, a.minor)?;
        Ok(HoldRef {
            id,
            kind: HoldKind::Hold,
            binding: None,
            amount: a.clone(),
            expiry,
        })
    }

    /// A wallet with opening balances, paid in from outside.
    pub fn open_wallet(&mut self, id: &str, balances: &[Amount]) -> Result<Value, SimError> {
        for a in balances {
            self.mv("seed", &format!("wallet:{id}"), &a.currency, a.minor)?;
        }
        Ok(Value::Wallet(id.to_owned()))
    }

    /// Money on the FX desk.
    pub fn fund_desk(&mut self, a: &Amount) -> Result<(), SimError> {
        self.mv("seed", "desk", &a.currency, a.minor)
    }

    /// `reserve`: `Ok(hold)`, or `Err(Insufficient)`.
    pub fn reserve(
        &mut self,
        wallet: &Value,
        amount: &Amount,
        expiry: i128,
    ) -> Result<Value, SimError> {
        let Value::Wallet(w) = wallet else {
            return Err(SimError::Runtime(format!("reserve from {wallet:?}")));
        };
        let account = format!("wallet:{w}");
        let have = self.raw(&account, &amount.currency);
        if have < amount.minor {
            let available = Amount::of(have, &amount.currency, amount.scale)?;
            return Ok(Value::Enum(
                "Err".into(),
                vec![insufficient("insufficient_funds", amount, &available)],
            ));
        }
        let h = self.new_hold(&account, amount, expiry)?;
        Ok(Value::Enum("Ok".into(), vec![Value::Hold(h)]))
    }

    /// `hold_funds`.
    pub fn hold_funds(
        &mut self,
        account: &Value,
        money: &Value,
        expiry: i128,
    ) -> Result<Value, SimError> {
        let Value::Account(id, currency) = account else {
            return Err(SimError::Runtime(format!("hold_funds on {account:?}")));
        };
        let a = self.spend(money)?;
        if &a.currency != currency {
            return Err(SimError::Runtime("hold_funds in another currency".into()));
        }
        let h = self.new_hold("custody", &a, expiry)?;
        self.rec(&h.id)?.source = format!("account:{id}");
        Ok(Value::Hold(h))
    }

    /// `expect`: a collection on `binding`.
    pub fn expect(
        &mut self,
        binding: &str,
        amount: &Amount,
        expiry: i128,
    ) -> Result<Value, SimError> {
        let id = self.id("c");
        self.holds.insert(
            id.clone(),
            HoldRec {
                kind: HoldKind::Collection,
                state: HoldState::Reserved,
                amount: amount.clone(),
                source: format!("K:{binding}"),
                expiry,
                binding: Some(binding.to_owned()),
                key: None,
                deposited: 0,
            },
        );
        self.order.push(id.clone());
        Ok(Value::Hold(HoldRef {
            id,
            kind: HoldKind::Collection,
            binding: Some(binding.to_owned()),
            amount: amount.clone(),
            expiry,
        }))
    }

    /// The write-ahead; `false` if the key is bound to another hold (ADR-0044 decision 5).
    pub fn mark_pending(
        &mut self,
        hold: &HoldRef,
        binding: &str,
        key: &str,
        now: i128,
    ) -> Result<bool, SimError> {
        let r = self.rec(&hold.id)?;
        Self::expect_state(&hold.id, r, &[HoldState::Reserved])?;
        r.state = HoldState::Pending;
        r.binding = Some(binding.to_owned());
        r.key = Some(key.to_owned());
        let k = (binding.to_owned(), key.to_owned());
        match self.keys.get(&k) {
            None => {
                self.keys.insert(
                    k,
                    KeyRec {
                        hold: hold.id.clone(),
                        at: now,
                        never_received_at: None,
                        first_abort_at: None,
                    },
                );
                Ok(true)
            }
            Some(b) => Ok(b.hold == hold.id),
        }
    }

    /// When `key` was bound on `binding`.
    pub fn write_ahead_at(&self, binding: &str, key: &str) -> Option<i128> {
        self.keys
            .get(&(binding.to_owned(), key.to_owned()))
            .map(|k| k.at)
    }

    /// A4 as evidence: records a final "not found" once; the hold and write-ahead time if new.
    pub fn never_received(
        &mut self,
        binding: &str,
        key: &str,
        at: i128,
        final_after: i128,
    ) -> Option<(String, i128)> {
        let k = self.keys.get_mut(&(binding.to_owned(), key.to_owned()))?;
        if k.never_received_at.is_some() || at < k.at + final_after {
            return None;
        }
        k.never_received_at = Some(at);
        Some((k.hold.clone(), k.at))
    }

    fn evidence(hold: &str, e: &Value) -> Result<(), SimError> {
        let of = match e {
            Value::Receipt { hold, .. }
            | Value::Abort { hold, .. }
            | Value::HoldProbe { hold, .. } => hold,
            other => return Err(SimError::Runtime(format!("not evidence: {other:?}"))),
        };
        if of == hold {
            Ok(())
        } else {
            Err(SimError::Runtime(format!(
                "evidence for hold {of} used with hold {hold}"
            )))
        }
    }

    /// `post`: `()` for a hold, the deposit as `Money` for a collection.
    pub fn post(&mut self, hold: &HoldRef, receipt: &Value) -> Result<Value, SimError> {
        Self::evidence(&hold.id, receipt)?;
        let r = self.rec(&hold.id)?;
        Self::expect_state(&hold.id, r, &[HoldState::Pending])?;
        r.state = HoldState::Posted;
        let r = r.clone();
        let binding = r.binding.clone().unwrap_or_else(|| "?".into());
        if r.kind == HoldKind::Hold {
            self.mv(
                &format!("hold:{}", hold.id),
                &format!("outbound:{binding}"),
                &r.amount.currency,
                r.amount.minor,
            )?;
            return Ok(Value::Unit);
        }
        if r.deposited != r.amount.minor {
            return Err(SimError::Runtime(format!(
                "collection {} has not received its deposit",
                hold.id
            )));
        }
        self.mv(
            &format!("K:{binding}"),
            "custody",
            &r.amount.currency,
            r.deposited,
        )?;
        Ok(self.issue(r.amount))
    }

    /// `void`, with a rail's abort or a reason of the program's.
    pub fn void(&mut self, hold: &HoldRef, why: &Value) -> Result<(), SimError> {
        let voluntary = matches!(why, Value::Str(_));
        if !voluntary {
            Self::evidence(&hold.id, why)?;
        }
        let r = self.rec(&hold.id)?;
        Self::expect_state(
            &hold.id,
            r,
            if voluntary {
                &[HoldState::Reserved]
            } else {
                &[HoldState::Pending]
            },
        )?;
        r.state = HoldState::Voided;
        let r = r.clone();
        if r.kind == HoldKind::Hold {
            self.mv(
                &format!("hold:{}", hold.id),
                &r.source,
                &r.amount.currency,
                r.amount.minor,
            )?;
        } else if r.deposited > 0 {
            // A deposit for a collection that will not be posted is nobody's (ADR-0025).
            self.unattributed.push(Unattributed {
                binding: r.binding.unwrap_or_else(|| "?".into()),
                amount: Amount::of(r.deposited, &r.amount.currency, r.amount.scale)?,
                rail_ref: format!("void:{}", hold.id),
                released: false,
            });
        }
        Ok(())
    }

    /// `capture`.
    pub fn capture(&mut self, hold: &HoldRef) -> Result<Value, SimError> {
        let r = self.rec(&hold.id)?;
        if r.kind != HoldKind::Hold {
            return Err(SimError::Runtime("a collection cannot be captured".into()));
        }
        Self::expect_state(&hold.id, r, &[HoldState::Reserved])?;
        r.state = HoldState::Captured;
        let a = r.amount.clone();
        self.mv(
            &format!("hold:{}", hold.id),
            "custody",
            &a.currency,
            a.minor,
        )?;
        Ok(self.issue(a))
    }

    /// `split_by`: one child hold per amount, or `None` (and no change) when they do not add up
    /// to the hold's amount.
    pub fn split_by(
        &mut self,
        hold: &HoldRef,
        amounts: &[Amount],
    ) -> Result<Option<Vec<HoldRef>>, SimError> {
        let r = self.rec(&hold.id)?.clone();
        Self::expect_state(&hold.id, &r, &[HoldState::Reserved])?;
        let total: i128 = amounts.iter().map(|a| a.minor).sum();
        if total != r.amount.minor {
            return Ok(None);
        }
        self.rec(&hold.id)?.state = HoldState::Split;
        let mut out = Vec::new();
        for a in amounts {
            let child = self.new_hold(&format!("hold:{}", hold.id), a, r.expiry)?;
            self.rec(&child.id)?.source = r.source.clone();
            out.push(child);
        }
        Ok(Some(out))
    }

    /// `credit`: Money or a Remainder into a wallet or account.
    pub fn credit(&mut self, to: &Value, money: &Value) -> Result<(), SimError> {
        let a = self.spend(money)?;
        let dest = Self::destination(to, &a.currency)?;
        self.mv("custody", &dest, &a.currency, a.minor)
    }

    /// `merge`: two Money into one.
    pub fn merge(&mut self, a: &Value, b: &Value) -> Result<Value, SimError> {
        let x = self.spend(a)?;
        let y = self.spend(b)?;
        let total = x.add(&y)?;
        Ok(self.issue(total))
    }

    /// `split`: one Money per part and the Remainder; `None` if the parts do not fit.
    pub fn split(
        &mut self,
        m: &Value,
        parts: &[Amount],
    ) -> Result<Option<(Vec<Value>, Value)>, SimError> {
        let Value::Money { amount, .. } = m else {
            return Err(SimError::Runtime(format!("split of {m:?}")));
        };
        let mut total = Amount::of(0, &amount.currency, amount.scale)?;
        for p in parts {
            total = total.add(p)?;
        }
        let Some(left) = amount.checked_sub(&total)? else {
            return Ok(None);
        };
        self.spend(m)?;
        let out = parts.iter().map(|p| self.issue(p.clone())).collect();
        let rest = self.remainder(left);
        Ok(Some((out, rest)))
    }

    /// `rest.into_money()`.
    pub fn into_money(&mut self, r: &Value) -> Result<Value, SimError> {
        let a = self.spend(r)?;
        Ok(self.issue(a))
    }

    /// `convert` against the FX desk (ADR-0024): `Ok((converted, dust))` or `Err((Insufficient, money))`.
    pub fn convert(
        &mut self,
        money: &Value,
        quote: &Value,
        round: Rounding,
        now: i128,
    ) -> Result<Value, SimError> {
        let Value::Quote {
            token,
            from,
            to,
            rate,
            expires_at,
            max,
        } = quote
        else {
            return Err(SimError::Runtime(format!("convert with {quote:?}")));
        };
        if !self.quotes.insert(*token) {
            return Err(SimError::Runtime("a quote was already used".into()));
        }
        let Value::Money { amount: m, .. } = money else {
            return Err(SimError::Runtime(format!("convert of {money:?}")));
        };
        if &m.currency != from {
            return Err(SimError::Runtime(format!(
                "a {from} quote used for {}",
                m.currency
            )));
        }
        let fail = |reason: &str, available: Amount| {
            Value::Enum(
                "Err".into(),
                vec![Value::Tuple(vec![
                    insufficient(reason, m, &available),
                    money.clone(),
                ])],
            )
        };
        if now > *expires_at {
            return Ok(fail("quote_expired", Amount::of(0, &m.currency, m.scale)?));
        }
        if m.minor > max.minor {
            return Ok(fail("quote_max_exceeded", max.clone()));
        }
        let to_scale = self.scale(to)?;
        let converted = divide(
            m.minor * rate.digits * pow10(u32::from(to_scale)),
            pow10(u32::from(m.scale)) * rate.denominator(),
            round,
        )?;
        let desk = self.raw("desk", to);
        if desk < converted {
            return Ok(fail("fx_desk_short", Amount::of(desk, to, to_scale)?));
        }
        let needed = divide(
            converted * pow10(u32::from(m.scale)) * rate.denominator(),
            rate.digits * pow10(u32::from(to_scale)),
            Rounding::Up,
        )?;
        let used = needed.min(m.minor);
        let m = self.spend(money)?;
        self.mv("custody", "desk", &m.currency, used)?;
        self.mv("desk", "custody", to, converted)?;
        let a = self.issue(Amount::of(converted, to, to_scale)?);
        let dust = self.issue(Amount::of(m.minor - used, &m.currency, m.scale)?);
        Ok(Value::Enum("Ok".into(), vec![Value::Tuple(vec![a, dust])]))
    }

    /// `escalate`: a hold or collection, money into suspense, or a plain probe.
    pub fn escalate(
        &mut self,
        target: &Value,
        evidence: Option<&Value>,
        context: &str,
    ) -> Result<String, SimError> {
        let id = self.id("e");
        let (kind, hold) = match target {
            Value::Money { .. } | Value::Remainder { .. } => {
                let a = self.spend(target)?;
                self.mv("custody", "suspense", &a.currency, a.minor)?;
                self.suspense.push(SuspenseRec {
                    escalation: id.clone(),
                    amount: a,
                    released: false,
                });
                ("suspense", None)
            }
            Value::Probe { .. } => ("probe", None),
            Value::Hold(h) => {
                if let Some(e) = evidence {
                    Self::evidence(&h.id, e)?;
                }
                let r = self.rec(&h.id)?;
                Self::expect_state(&h.id, r, &[HoldState::Reserved, HoldState::Pending])?;
                r.state = HoldState::Escalated;
                let kind = if r.kind == HoldKind::Hold {
                    "hold"
                } else {
                    "collection"
                };
                self.escalation_of.insert(h.id.clone(), id.clone());
                (kind, Some(h.id.clone()))
            }
            other => return Err(SimError::Runtime(format!("cannot escalate {other:?}"))),
        };
        self.escalations.push(Escalation {
            id: id.clone(),
            kind,
            hold,
            context: context.to_owned(),
        });
        Ok(id)
    }

    /// The open escalation of `hold`.
    pub fn open_escalation(&self, hold: &str) -> Option<String> {
        self.escalation_of.get(hold).cloned()
    }

    /// A reconciliation exception, once per hold and cause.
    /// Its context is the runtime's: `{ cause, holdId, detail? }` (ADR-0050).
    pub fn exception(
        &mut self,
        hold: &str,
        cause: &str,
        detail: Option<crate::json::Json>,
    ) -> Option<String> {
        use crate::json::Json;
        if !self.exceptions.insert((hold.to_owned(), cause.to_owned())) {
            return None;
        }
        let id = self.id("e");
        let mut context = vec![
            ("cause".to_owned(), Json::Str(cause.to_owned())),
            ("holdId".to_owned(), Json::Str(hold.to_owned())),
        ];
        if let Some(d) = detail {
            context.push(("detail".to_owned(), d));
        }
        self.escalations.push(Escalation {
            id: id.clone(),
            kind: "exception",
            hold: Some(hold.to_owned()),
            context: Json::Obj(context).canonical(),
        });
        Some(id)
    }

    /// A collection's expected amount and recorded deposit, and `report`, as the runtime puts
    /// them in a deposit exception: `{ expected, deposited, report }`.
    pub fn deposit_detail(&self, hold: &str, report: &str) -> Option<crate::json::Json> {
        use crate::json::Json;
        let r = self.holds.get(hold)?;
        let amount = |minor: i128| {
            Amount::of(minor, &r.amount.currency, r.amount.scale)
                .ok()
                .map(|a| Value::Amount(a).journal_json())
        };
        Some(Json::Obj(vec![
            ("expected".to_owned(), amount(r.amount.minor)?),
            ("deposited".to_owned(), amount(r.deposited)?),
            ("report".to_owned(), Json::Str(report.to_owned())),
        ]))
    }

    /// A collection's expected amount and recorded deposit.
    pub fn collection_deposit(&self, hold: &str) -> Option<(i128, i128)> {
        let r = self.holds.get(hold)?;
        (r.kind == HoldKind::Collection).then_some((r.amount.minor, r.deposited))
    }

    /// A deposit event (ADR-0025 H4): up to what an open collection still expects, the rest to `U(K)`.
    /// A deposit event (ADR-0025): it counts for the open collection whose request was sent
    /// under `key` on `binding`, and only that one (ADR-0049); with no key, or a key that names
    /// no open collection, it goes to `U(K)`.
    pub fn record_deposit(
        &mut self,
        binding: &str,
        rail_ref: &str,
        amount: &Amount,
        key: Option<&str>,
    ) -> Result<(), SimError> {
        let k = (binding.to_owned(), rail_ref.to_owned());
        if self.deposits.contains_key(&k) {
            return Ok(());
        }
        self.mv(
            &format!("external:{binding}"),
            &format!("K:{binding}"),
            &amount.currency,
            amount.minor,
        )?;
        let mut left = amount.minor;
        let mut collection = None;
        // ADR-0049: only the collection the key names, never a guess such as the oldest open one.
        let id = key.and_then(|k| {
            self.keys
                .get(&(binding.to_owned(), k.to_owned()))
                .map(|r| r.hold.clone())
        });
        if let Some(id) = id {
            if let Some(r) = self.holds.get_mut(&id) {
                // An escalated collection is still open: a person resolves it with its deposit
                // (`01` §11, ADR-0058).
                let open = matches!(
                    r.state,
                    HoldState::Pending | HoldState::Reserved | HoldState::Escalated
                );
                if r.kind == HoldKind::Collection
                    && r.binding.as_deref() == Some(binding)
                    && r.amount.currency == amount.currency
                    && open
                {
                    // Up to its expected amount; the excess goes to `U(K)`.
                    let take = left.min(r.amount.minor - r.deposited);
                    if take > 0 {
                        r.deposited += take;
                        left -= take;
                        collection = Some(id);
                    }
                }
            }
        }
        if left > 0 {
            self.unattributed.push(Unattributed {
                binding: binding.to_owned(),
                amount: Amount::of(left, &amount.currency, amount.scale)?,
                rail_ref: rail_ref.to_owned(),
                released: false,
            });
        }
        self.deposits.insert(k, (collection, amount.minor));
        Ok(())
    }

    /// A wallet's or account's balance.
    pub fn balance(&self, of: &Value, currency: &str) -> Result<i128, SimError> {
        Ok(match of {
            Value::Wallet(id) => self.raw(&format!("wallet:{id}"), currency),
            Value::Account(id, _) => self.raw(&format!("account:{id}"), currency),
            other => return Err(SimError::Runtime(format!("no balance of {other:?}"))),
        })
    }

    /// A hold's state.
    pub fn state(&self, hold: &str) -> Option<HoldState> {
        self.holds.get(hold).map(|r| r.state)
    }
}

/// `Insufficient { reason, requested, available }`.
pub fn insufficient(reason: &str, requested: &Amount, available: &Amount) -> Value {
    Value::Record(
        "Insufficient".into(),
        vec![
            ("reason".into(), Value::Str(reason.to_owned())),
            ("requested".into(), Value::Amount(requested.clone())),
            ("available".into(), Value::Amount(available.clone())),
        ],
    )
}
