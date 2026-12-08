//! The fault vocabulary of `08` §3 (ADR-0047 decisions 6–8): each fault belongs to one facet,
//! faults on different facets compose, and two on the same facet are an error.

use crate::value::{Amount, Value};
use crate::SimError;

/// What happens to the rail's immediate answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Lost: no response in time. One lookup follows (ADR-0039).
    Timeout,
    /// A 5xx, although the rail has the request. One lookup follows.
    Http5xxButDone,
    /// A 409: the rail says it has the key. `Unknown`, and no lookup.
    DuplicateRejected,
    /// The rail commits this amount instead of the hold's (ADR-0023).
    CommitAmount(Amount),
}

/// What the rail decides about a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FateFault {
    /// Committed at once.
    Ok,
    /// Aborted at once, with this reason.
    Fail(String),
    /// "Not yet" now, committed this long after the request.
    LateSuccess(i128),
    /// "Not yet" now, aborted this long after the request.
    LateFailure(i128),
    /// "Not yet", for ever.
    StuckPending,
    /// Never received: "pending" before this long, then "not found".
    NotFound(i128),
    /// Aborted now, then committed this long after: the rail breaks A1.
    LateSuccessAfterAbort(i128),
    /// "Not yet", and no event after it: only polling learns it committed.
    LostCallback,
}

/// What happens to a collection's deposit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deposit {
    /// This much more than expected (to `U(K)`).
    Excess(Amount),
    /// This much instead of what is expected, with a committed report.
    Mismatch(Amount),
    /// The rail's event delivered twice.
    DuplicateCallback,
}

/// A callback forged by someone other than the rail (ADR-0069). The runtime must refuse it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forgery {
    /// Signed with the binding's credentials, then corrupted.
    WrongSignature,
    /// Signed with a key the binding was never given.
    WrongKey,
    /// Signed with another binding's valid credentials.
    OtherBinding,
    /// The rail's own callback sent again past the signature window, as it was signed.
    Replay,
}

impl Forgery {
    /// Its name, as `forged_callback` takes it.
    pub fn name(self) -> &'static str {
        match self {
            Forgery::WrongSignature => "wrong_signature",
            Forgery::WrongKey => "wrong_key",
            Forgery::OtherBinding => "other_binding",
            Forgery::Replay => "replay",
        }
    }

    /// Every forgery.
    pub const ALL: [Forgery; 4] = [
        Forgery::WrongSignature,
        Forgery::WrongKey,
        Forgery::OtherBinding,
        Forgery::Replay,
    ];
}

/// The faults of one binding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultSet {
    /// The answer facet.
    pub answer: Option<Answer>,
    /// The fate facet.
    pub fate: Option<FateFault>,
    /// The deposit facet.
    pub deposit: Option<Deposit>,
    /// The forgery facet: `forged_callback(kind)` (ADR-0069).
    pub forgery: Option<Forgery>,
    /// The process facet: `crash_after(n)`.
    pub crash_after: Option<usize>,
    /// The process facet: `host_retry(n)`.
    pub host_retry: Option<usize>,
    /// The program facet: `reuse_key`.
    pub reuse_key: bool,
}

fn int(v: Option<&Value>, what: &str) -> Result<i128, SimError> {
    match v {
        Some(Value::Int(n)) => Ok(*n),
        other => Err(SimError::Fault(format!(
            "`{what}` takes a number, not {other:?}"
        ))),
    }
}

fn amount(v: Option<&Value>, what: &str) -> Result<Amount, SimError> {
    match v {
        Some(Value::Amount(a)) => Ok(a.clone()),
        other => Err(SimError::Fault(format!(
            "`{what}` takes an amount, not {other:?}"
        ))),
    }
}

impl FaultSet {
    /// The set of `faults`: words (`timeout`) and constructor values (`late_success(75s)`).
    pub fn parse(faults: &[Value]) -> Result<Self, SimError> {
        let mut s = FaultSet::default();
        for f in faults {
            let (name, args): (&str, &[Value]) = match f {
                Value::Word(w) => (w, &[]),
                Value::Enum(n, a) => (n, a),
                other => return Err(SimError::Fault(format!("not a fault: {other:?}"))),
            };
            s.add(name, args)?;
        }
        Ok(s)
    }

    /// Adds one fault; two on the same facet are an error (ADR-0047 decision 7).
    pub fn add(&mut self, name: &str, args: &[Value]) -> Result<(), SimError> {
        let twice = |facet: &str| {
            SimError::Fault(format!("`{name}`: the {facet} facet already has a fault"))
        };
        let a = args.first();
        match name {
            "timeout" | "http_5xx_but_done" | "duplicate_rejected" | "commit_amount" => {
                if self.answer.is_some() {
                    return Err(twice("answer"));
                }
                self.answer = Some(match name {
                    "timeout" => Answer::Timeout,
                    "http_5xx_but_done" => Answer::Http5xxButDone,
                    "duplicate_rejected" => Answer::DuplicateRejected,
                    _ => Answer::CommitAmount(amount(a, name)?),
                });
            }
            "ok"
            | "fail"
            | "late_success"
            | "late_failure"
            | "stuck_pending"
            | "not_found"
            | "late_success_after_abort"
            | "lost_callback" => {
                if self.fate.is_some() {
                    return Err(twice("fate"));
                }
                self.fate = Some(match name {
                    "ok" => FateFault::Ok,
                    "fail" => FateFault::Fail(match a {
                        Some(Value::Str(r)) => r.clone(),
                        _ => "failed".to_owned(),
                    }),
                    "late_success" => FateFault::LateSuccess(int(a, name)?),
                    "late_failure" => FateFault::LateFailure(int(a, name)?),
                    "stuck_pending" => FateFault::StuckPending,
                    "not_found" => FateFault::NotFound(int(a, name)?),
                    "late_success_after_abort" => FateFault::LateSuccessAfterAbort(int(a, name)?),
                    _ => FateFault::LostCallback,
                });
            }
            "excess_deposit" | "deposit_mismatch" | "duplicate_callback" => {
                if self.deposit.is_some() {
                    return Err(twice("deposit"));
                }
                self.deposit = Some(match name {
                    "excess_deposit" => Deposit::Excess(amount(a, name)?),
                    "deposit_mismatch" => Deposit::Mismatch(amount(a, name)?),
                    _ => Deposit::DuplicateCallback,
                });
            }
            "forged_callback" => {
                if self.forgery.is_some() {
                    return Err(twice("forgery"));
                }
                let kind = match a {
                    Some(Value::Str(k)) => k.as_str(),
                    other => {
                        return Err(SimError::Fault(format!(
                            "`forged_callback` takes a kind, not {other:?}"
                        )))
                    }
                };
                self.forgery = Some(
                    Forgery::ALL
                        .into_iter()
                        .find(|f| f.name() == kind)
                        .ok_or_else(|| {
                            SimError::Fault(format!(
                                "`forged_callback`: no kind `{kind}` (wrong_signature, \
                                 wrong_key, other_binding or replay)"
                            ))
                        })?,
                );
            }
            "crash_after" | "host_retry" => {
                if self.crash_after.is_some() || self.host_retry.is_some() {
                    return Err(twice("process"));
                }
                let n = usize::try_from(int(a, name)?)
                    .map_err(|_| SimError::Fault(format!("`{name}` takes a count")))?;
                if name == "crash_after" {
                    self.crash_after = Some(n);
                } else {
                    self.host_retry = Some(n);
                }
            }
            "reuse_key" => {
                if self.reuse_key {
                    return Err(twice("program"));
                }
                self.reuse_key = true;
            }
            other => return Err(SimError::Fault(format!("no fault `{other}`"))),
        }
        Ok(())
    }

    /// The name of its answer fault, if any.
    pub fn answer_name(&self) -> Option<&'static str> {
        self.answer.as_ref().map(|a| match a {
            Answer::Timeout => "timeout",
            Answer::Http5xxButDone => "http_5xx_but_done",
            Answer::DuplicateRejected => "duplicate_rejected",
            Answer::CommitAmount(_) => "commit_amount",
        })
    }

    /// The name of its fate fault, if any.
    pub fn fate_name(&self) -> Option<&'static str> {
        self.fate.as_ref().map(|f| match f {
            FateFault::Ok => "ok",
            FateFault::Fail(_) => "fail",
            FateFault::LateSuccess(_) => "late_success",
            FateFault::LateFailure(_) => "late_failure",
            FateFault::StuckPending => "stuck_pending",
            FateFault::NotFound(_) => "not_found",
            FateFault::LateSuccessAfterAbort(_) => "late_success_after_abort",
            FateFault::LostCallback => "lost_callback",
        })
    }

    /// The name of its deposit fault, if any.
    pub fn deposit_name(&self) -> Option<&'static str> {
        self.deposit.as_ref().map(|d| match d {
            Deposit::Excess(_) => "excess_deposit",
            Deposit::Mismatch(_) => "deposit_mismatch",
            Deposit::DuplicateCallback => "duplicate_callback",
        })
    }

    /// The name of its forgery fault, if any.
    pub fn forgery_name(&self) -> Option<&'static str> {
        self.forgery.map(|_| "forged_callback")
    }

    /// The names of its faults the rails apply: the answer, fate, deposit and forgery facets.
    pub fn rail_names(&self) -> Vec<&'static str> {
        [
            self.answer_name(),
            self.fate_name(),
            self.deposit_name(),
            self.forgery_name(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The names of its faults the host applies: the process and program facets.
    pub fn host_names(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.crash_after.is_some() {
            out.push("crash_after");
        }
        if self.host_retry.is_some() {
            out.push("host_retry");
        }
        if self.reuse_key {
            out.push("reuse_key");
        }
        out
    }

    /// Only the faults the rails apply: what a binding is given.
    pub fn rail_part(&self) -> FaultSet {
        FaultSet {
            answer: self.answer.clone(),
            fate: self.fate.clone(),
            deposit: self.deposit.clone(),
            forgery: self.forgery,
            ..FaultSet::default()
        }
    }

    /// Merges `other` into this set: a fault `nolos test --simulate` adds to a test's own.
    pub fn merge(&mut self, other: &FaultSet) -> Result<(), SimError> {
        let clash = |facet: &str| {
            SimError::Fault(format!(
                "the {facet} facet has a fault from the test and one from `--simulate`"
            ))
        };
        if other.answer.is_some() {
            if self.answer.is_some() {
                return Err(clash("answer"));
            }
            self.answer.clone_from(&other.answer);
        }
        if other.fate.is_some() {
            if self.fate.is_some() {
                return Err(clash("fate"));
            }
            self.fate.clone_from(&other.fate);
        }
        if other.deposit.is_some() {
            if self.deposit.is_some() {
                return Err(clash("deposit"));
            }
            self.deposit.clone_from(&other.deposit);
        }
        if other.forgery.is_some() {
            if self.forgery.is_some() {
                return Err(clash("forgery"));
            }
            self.forgery = other.forgery;
        }
        if other.crash_after.is_some() || other.host_retry.is_some() {
            if self.crash_after.is_some() || self.host_retry.is_some() {
                return Err(clash("process"));
            }
            self.crash_after = other.crash_after;
            self.host_retry = other.host_retry;
        }
        if other.reuse_key {
            if self.reuse_key {
                return Err(clash("program"));
            }
            self.reuse_key = true;
        }
        Ok(())
    }
}

/// Every fault name of `08` §3, and an example argument for the ones that take one.
pub const ALL: &[&str] = &[
    "ok",
    "fail",
    "timeout",
    "late_success",
    "late_failure",
    "duplicate_callback",
    "lost_callback",
    "stuck_pending",
    "http_5xx_but_done",
    "crash_after",
    "excess_deposit",
    "reuse_key",
    "host_retry",
    "not_found",
    "duplicate_rejected",
    "deposit_mismatch",
    "late_success_after_abort",
    "commit_amount",
    "forged_callback",
];

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn faults_compose_by_facet_and_clash_on_one() {
        let s = FaultSet::parse(&[
            Value::Word("timeout".into()),
            Value::Enum("late_success".into(), vec![Value::Int(75_000)]),
        ])
        .unwrap();
        assert_eq!(s.answer, Some(Answer::Timeout));
        assert_eq!(s.fate, Some(FateFault::LateSuccess(75_000)));
        let clash = FaultSet::parse(&[
            Value::Word("ok".into()),
            Value::Word("stuck_pending".into()),
        ]);
        assert!(matches!(clash, Err(SimError::Fault(m)) if m.contains("fate")));
        assert!(FaultSet::parse(&[Value::Word("nope".into())]).is_err());
    }
}
