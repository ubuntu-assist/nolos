//! The simulator's values (ADR-0046), as `@nolos/runtime` has them: amounts in integer minor
//! units, exact decimals, and the runtime's evidence, holds and handles. There is no float
//! anywhere.

use crate::SimError;

/// A rounding mode (`01` §3.5), on non-negative quantities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    /// Toward zero.
    Down,
    /// Away from zero.
    Up,
    /// To nearest, ties away from zero.
    HalfUp,
    /// To nearest, ties to even.
    HalfEven,
}

impl Rounding {
    /// The mode named `w` (`down`, `up`, `half_up`, `half_even`).
    pub fn parse(w: &str) -> Result<Self, SimError> {
        Ok(match w {
            "down" => Rounding::Down,
            "up" => Rounding::Up,
            "half_up" => Rounding::HalfUp,
            "half_even" => Rounding::HalfEven,
            _ => return Err(SimError::Ir(format!("no rounding mode `{w}`"))),
        })
    }
}

/// `n / d`, rounded; `n` is not negative and `d` is positive (`rounding.ts`).
pub fn divide(n: i128, d: i128, mode: Rounding) -> Result<i128, SimError> {
    if n < 0 || d <= 0 {
        return Err(SimError::Runtime(format!("cannot divide {n} by {d}")));
    }
    let (q, r) = (n / d, n % d);
    if r == 0 {
        return Ok(q);
    }
    Ok(match mode {
        Rounding::Down => q,
        Rounding::Up => q + 1,
        Rounding::HalfUp => {
            if 2 * r >= d {
                q + 1
            } else {
                q
            }
        }
        Rounding::HalfEven => {
            let twice = 2 * r;
            if twice != d {
                if twice > d {
                    q + 1
                } else {
                    q
                }
            } else if q % 2 == 0 {
                q
            } else {
                q + 1
            }
        }
    })
}

/// `10^n`.
pub fn pow10(n: u32) -> i128 {
    10i128.pow(n)
}

/// A quantity of money, never negative, in minor units at a scale (`amount.ts`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Amount {
    /// Integer minor units.
    pub minor: i128,
    /// The ISO 4217 code.
    pub currency: String,
    /// Minor-unit digits.
    pub scale: u8,
}

impl Amount {
    /// `minor` minor units of `currency` at `scale`.
    pub fn of(minor: i128, currency: &str, scale: u8) -> Result<Self, SimError> {
        if minor < 0 {
            return Err(SimError::Runtime(format!(
                "an amount is never negative: {minor} {currency}"
            )));
        }
        Ok(Amount {
            minor,
            currency: currency.to_owned(),
            scale,
        })
    }

    fn same(&self, o: &Amount) -> Result<(), SimError> {
        if self.currency == o.currency && self.scale == o.scale {
            Ok(())
        } else {
            Err(SimError::Runtime(format!(
                "`{}@{}` and `{}@{}` do not mix",
                self.currency, self.scale, o.currency, o.scale
            )))
        }
    }

    fn make(&self, minor: i128) -> Result<Amount, SimError> {
        Amount::of(minor, &self.currency, self.scale)
    }

    /// `a + b`.
    pub fn add(&self, o: &Amount) -> Result<Amount, SimError> {
        self.same(o)?;
        self.make(self.minor + o.minor)
    }

    /// `a - b`, which the compiler proved is not negative.
    pub fn sub(&self, o: &Amount) -> Result<Amount, SimError> {
        self.same(o)?;
        self.make(self.minor - o.minor)
    }

    /// `a - b`, or `None` if negative.
    pub fn checked_sub(&self, o: &Amount) -> Result<Option<Amount>, SimError> {
        self.same(o)?;
        Ok(if self.minor >= o.minor {
            Some(self.make(self.minor - o.minor)?)
        } else {
            None
        })
    }

    /// `a.times(d, round)`.
    pub fn times(&self, d: &Decimal, round: Rounding) -> Result<Amount, SimError> {
        self.make(divide(self.minor * d.digits, d.denominator(), round)?)
    }

    /// `a.divided_by(n, round)`.
    pub fn divided_by(&self, n: i128, round: Rounding) -> Result<Amount, SimError> {
        self.make(divide(self.minor, n, round)?)
    }

    /// `a.percent(p, round)`.
    pub fn percent(&self, p: &Decimal, round: Rounding) -> Result<Amount, SimError> {
        self.make(divide(self.minor * p.digits, p.denominator() * 100, round)?)
    }

    /// `1,234.50 USD`, as the runtime's `en` locale writes it.
    pub fn show(&self) -> String {
        let s = self.scale as usize;
        let mut digits = self.minor.to_string();
        while digits.len() < s + 1 {
            digits.insert(0, '0');
        }
        let (int, frac) = digits.split_at(digits.len() - s);
        let mut grouped = String::new();
        for (i, c) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(c);
        }
        if frac.is_empty() {
            format!("{grouped} {}", self.currency)
        } else {
            format!("{grouped}.{frac} {}", self.currency)
        }
    }
}

/// An exact, non-negative decimal: `digits × 10^-exp` (`decimal.ts`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Decimal {
    /// The digits, as one integer.
    pub digits: i128,
    /// How many are after the point.
    pub exp: u32,
}

impl Decimal {
    /// `"12.50"`, `"1_000"`; a percent's `%` is dropped.
    pub fn parse(text: &str) -> Result<Self, SimError> {
        let t = text.trim_end_matches('%').replace('_', "");
        let (int, frac) = t.split_once('.').unwrap_or((t.as_str(), ""));
        if int.is_empty()
            || !int.bytes().all(|b| b.is_ascii_digit())
            || !frac.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(SimError::Ir(format!("not a decimal: `{text}`")));
        }
        let digits = format!("{int}{frac}")
            .parse::<i128>()
            .map_err(|_| SimError::Ir(format!("decimal too large: `{text}`")))?;
        Ok(Decimal {
            digits,
            exp: frac.len() as u32,
        })
    }

    /// `10^exp`.
    pub fn denominator(&self) -> i128 {
        pow10(self.exp)
    }

    /// As written: `12.50`.
    pub fn show(&self) -> String {
        let mut s = self.digits.to_string();
        let e = self.exp as usize;
        while s.len() < e + 1 {
            s.insert(0, '0');
        }
        if e == 0 {
            s
        } else {
            let (a, b) = s.split_at(s.len() - e);
            format!("{a}.{b}")
        }
    }
}

/// What a hold is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoldKind {
    /// An outbound `Hold`.
    Hold,
    /// An inbound `Collection`.
    Collection,
}

/// A hold or collection, as generated code holds it: by id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldRef {
    /// Its ledger id, `h3` or `c4`.
    pub id: String,
    /// Which kind.
    pub kind: HoldKind,
    /// A collection's binding.
    pub binding: Option<String>,
    /// How much.
    pub amount: Amount,
    /// When it expires, in milliseconds.
    pub expiry: i128,
}

/// A runtime value of the simulator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `()`.
    Unit,
    /// `Int`, `Instant` and `Duration` (milliseconds).
    Int(i128),
    /// `Bool`.
    Bool(bool),
    /// `String`, `Reason`, `Msisdn`, `IdemKey`.
    Str(String),
    /// `Amount`.
    Amount(Amount),
    /// `Percent` (the number before `%`) and `Decimal`.
    Decimal(Decimal),
    /// Linear `Money`, by its token in the live set.
    Money {
        /// Its token.
        token: u64,
        /// How much.
        amount: Amount,
    },
    /// Linear `Remainder`.
    Remainder {
        /// Its token.
        token: u64,
        /// How much.
        amount: Amount,
    },
    /// A hold or collection.
    Hold(HoldRef),
    /// A wallet, by id.
    Wallet(String),
    /// A house account: its id and currency.
    Account(String, String),
    /// A name: `MTN::collection`.
    Word(String),
    /// A rail's commit, for one hold.
    Receipt {
        /// The hold.
        hold: String,
        /// The rail's reference.
        reference: String,
        /// The committed amount.
        amount: Amount,
    },
    /// A rail's abort, for one hold.
    Abort {
        /// The hold.
        hold: String,
        /// The reason.
        reason: String,
    },
    /// What to ask about a request whose fate is not known.
    HoldProbe {
        /// The hold.
        hold: String,
        /// The binding.
        binding: String,
        /// The key.
        key: String,
        /// The operation.
        op: String,
        /// The hold's amount.
        amount: Amount,
        /// The rail's reference, if it gave one.
        reference: Option<String>,
    },
    /// A plain probe.
    Probe {
        /// The binding.
        binding: String,
        /// The key.
        key: String,
    },
    /// An affine FX quote.
    Quote {
        /// Its token: a quote is used at most once.
        token: u64,
        /// From.
        from: String,
        /// To.
        to: String,
        /// The rate.
        rate: Decimal,
        /// When it expires.
        expires_at: i128,
        /// The most it converts.
        max: Amount,
    },
    /// A tuple.
    Tuple(Vec<Value>),
    /// A list.
    List(Vec<Value>),
    /// A record: its type name and fields.
    Record(String, Vec<(String, Value)>),
    /// An enum value (`Result`, `Option`, `Outcome` or a user enum): variant and payload.
    Enum(String, Vec<Value>),
    /// A closure: its function and captured values.
    Closure(String, Vec<Value>),
}

impl Value {
    /// The field `f` of a record-like value.
    pub fn field(&self, f: &str) -> Result<Value, SimError> {
        let missing = || SimError::Runtime(format!("no field `{f}` on {self:?}"));
        Ok(match (self, f) {
            (Value::Record(_, fields), _) => fields
                .iter()
                .find(|(n, _)| n == f)
                .map(|(_, v)| v.clone())
                .ok_or_else(missing)?,
            (Value::Hold(h), "amount") => Value::Amount(h.amount.clone()),
            (Value::Hold(h), "expiry") => Value::Int(h.expiry),
            (Value::Hold(h), "id") => {
                let digits: String = h.id.chars().filter(char::is_ascii_digit).collect();
                Value::Int(digits.parse().map_err(|_| missing())?)
            }
            (Value::Quote { expires_at, .. }, "expiry") => Value::Int(*expires_at),
            (Value::Quote { max, .. }, "max") => Value::Amount(max.clone()),
            (Value::Abort { reason, .. }, "reason") => Value::Str(reason.clone()),
            (Value::Receipt { reference, .. }, "reference") => Value::Str(reference.clone()),
            (Value::Receipt { amount, .. }, "amount") => Value::Amount(amount.clone()),
            (Value::Money { amount, .. } | Value::Remainder { amount, .. }, "amount") => {
                Value::Amount(amount.clone())
            }
            (Value::Amount(a), "currency") => Value::Str(a.currency.clone()),
            _ => return Err(missing()),
        })
    }

    /// As an interpolated string shows it (`show` in `values.ts`).
    pub fn show(&self) -> String {
        match self {
            Value::Amount(a) => a.show(),
            Value::Str(s) | Value::Word(s) => s.clone(),
            Value::Int(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Decimal(d) => d.show(),
            Value::Unit => "undefined".to_owned(),
            other => format!("{other:?}"),
        }
    }

    /// A canonical text of this value, as the journal records it: holds by id, money by
    /// amount, evidence by kind and hold (`journal-value.ts`). Deterministic, so the same value
    /// always gives the same text and the same derived key.
    pub fn journal(&self) -> String {
        self.journal_json().canonical()
    }

    /// The value as the runtime's `journalValue` makes it (ADR-0050): a hold by its id, money by
    /// its amount, an `Int` as a decimal string (a `bigint`), a `Result`'s `Err` payload under
    /// `error`, and a variant without a payload as its tag alone.
    pub fn journal_json(&self) -> crate::json::Json {
        use crate::json::Json;
        let s = |t: &str| Json::Str(t.to_owned());
        let obj = |m: Vec<(&str, Json)>| {
            Json::Obj(m.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        let amount = |a: &Amount| {
            obj(vec![
                ("currency", s(&a.currency)),
                ("minor", Json::Str(a.minor.to_string())),
                ("scale", Json::Num(a.scale.to_string())),
            ])
        };
        match self {
            Value::Unit => Json::Null,
            Value::Int(n) => Json::Str(n.to_string()),
            Value::Bool(b) => Json::Bool(*b),
            Value::Str(t) | Value::Word(t) => s(t),
            Value::Amount(a) => amount(a),
            Value::Decimal(d) => Json::Str(d.show()),
            Value::Money { amount: a, .. } | Value::Remainder { amount: a, .. } => {
                obj(vec![("money", amount(a))])
            }
            Value::Hold(h) => {
                let k = if h.kind == HoldKind::Hold {
                    "hold"
                } else {
                    "collection"
                };
                obj(vec![(k, s(&h.id))])
            }
            Value::Wallet(id) => obj(vec![("wallet", s(id))]),
            Value::Account(id, _) => obj(vec![("account", s(id))]),
            Value::Receipt {
                hold,
                reference,
                amount: a,
            } => obj(vec![
                ("amount", amount(a)),
                ("holdId", s(hold)),
                ("kind", s("receipt")),
                ("reference", s(reference)),
            ]),
            Value::Abort { hold, reason } => obj(vec![
                ("holdId", s(hold)),
                ("kind", s("abort")),
                ("reason", s(reason)),
            ]),
            Value::HoldProbe { hold, binding, .. } => obj(vec![
                ("binding", s(binding)),
                ("holdId", s(hold)),
                ("kind", s("probe")),
            ]),
            Value::Probe { binding, .. } => {
                obj(vec![("binding", s(binding)), ("kind", s("probe"))])
            }
            Value::Quote {
                from,
                to,
                rate,
                max,
                ..
            } => obj(vec![
                ("from", s(from)),
                ("kind", s("quote")),
                ("max", amount(max)),
                ("rate", Json::Str(rate.show())),
                ("to", s(to)),
            ]),
            Value::Tuple(items) | Value::List(items) => {
                Json::Arr(items.iter().map(Value::journal_json).collect())
            }
            Value::Record(_, fields) => Json::Obj(
                fields
                    .iter()
                    .map(|(n, v)| (n.clone(), v.journal_json()))
                    .collect(),
            ),
            Value::Enum(tag, payload) => {
                // As `nolos-codegen-ts`'s `enum.make` builds it.
                let result = tag == "Ok" || tag == "Err";
                let field = if tag == "Err" { "error" } else { "value" };
                match payload.as_slice() {
                    [] if result => obj(vec![("tag", s(tag)), (field, Json::Null)]),
                    [] => obj(vec![("tag", s(tag))]),
                    [one] => obj(vec![("tag", s(tag)), (field, one.journal_json())]),
                    many => obj(vec![
                        ("tag", s(tag)),
                        (
                            "value",
                            Json::Arr(many.iter().map(Value::journal_json).collect()),
                        ),
                    ]),
                }
            }
            Value::Closure(f, _) => obj(vec![("fn", s(f))]),
        }
    }

    /// The linear tokens this value holds: its `Money` and `Remainder`, anywhere inside it.
    pub fn tokens(&self, out: &mut Vec<u64>) {
        match self {
            Value::Money { token, .. } | Value::Remainder { token, .. } => out.push(*token),
            Value::Tuple(items)
            | Value::List(items)
            | Value::Enum(_, items)
            | Value::Closure(_, items) => {
                items.iter().for_each(|v| v.tokens(out));
            }
            Value::Record(_, fields) => fields.iter().for_each(|(_, v)| v.tokens(out)),
            _ => {}
        }
    }
}

/// Milliseconds of a duration literal: `120s`, `2m`, `2h`, `30d`, `500ms`.
pub fn millis(w: &str) -> Result<i128, SimError> {
    let bad = || SimError::Ir(format!("not a duration: `{w}`"));
    let (num, unit) = match w.find(|c: char| !c.is_ascii_digit() && c != '_') {
        Some(i) => w.split_at(i),
        None => return Err(bad()),
    };
    let n: i128 = num.replace('_', "").parse().map_err(|_| bad())?;
    Ok(n * match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(bad()),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn rounding_matches_the_runtime() {
        assert_eq!(divide(5, 2, Rounding::Down).unwrap(), 2);
        assert_eq!(divide(5, 2, Rounding::Up).unwrap(), 3);
        assert_eq!(divide(5, 2, Rounding::HalfUp).unwrap(), 3);
        assert_eq!(divide(5, 2, Rounding::HalfEven).unwrap(), 2);
        assert_eq!(divide(7, 2, Rounding::HalfEven).unwrap(), 4);
        assert_eq!(divide(4, 3, Rounding::HalfUp).unwrap(), 1);
    }

    #[test]
    fn amounts_show_as_the_runtime_does() {
        assert_eq!(Amount::of(300_000, "XAF", 0).unwrap().show(), "300,000 XAF");
        assert_eq!(
            Amount::of(123_450, "USD", 2).unwrap().show(),
            "1,234.50 USD"
        );
        assert_eq!(Amount::of(5, "USD", 2).unwrap().show(), "0.05 USD");
        let p = Decimal::parse("1.5%").unwrap();
        assert_eq!(
            Amount::of(10_000, "XAF", 0)
                .unwrap()
                .percent(&p, Rounding::Up)
                .unwrap()
                .minor,
            150
        );
        assert_eq!(millis("2m").unwrap(), 120_000);
    }
}
