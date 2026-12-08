//! `@test` functions on the simulator (ADR-0047): the fixtures, the test prelude's host calls,
//! and one run of a test that checks every invariant of ADR-0046.

use std::collections::BTreeMap;

use crate::check::{after, deadlines, equivalent, Violation};
use crate::faults::FaultSet;
use crate::interp::{Exit, Interp, Seg};
use crate::run::Sim;
use crate::value::{Amount, Value};
use crate::world::{Owner, Step, World};
use crate::{Program, SimError};

/// The fixtures' MSISDNs and opening balances (ADR-0047 decision 10).
pub const CUSTOMER: &str = "+237670000100";
/// The XAF the fixtures put on the FX desk when the program has FX rates.
pub const DESK_XAF: i128 = 10_000_000;
/// The PIN the simulated directory refuses (ADR-0052).
pub const WRONG_PIN: &str = "0000";
/// The merchant code the simulated directory does not know (ADR-0052).
pub const UNKNOWN_MERCHANT: &str = "0";
const AGENT: &str = "+237670000101";
const MERCHANT: &str = "+237670000102";
const OPENING: i128 = 100_000;

/// What one test did.
#[derive(Clone, Debug)]
pub struct TestRun {
    /// The test function.
    pub name: String,
    /// The fault `--simulate` added, if any.
    pub fault: Option<String>,
    /// How it ended: `Ok`, or why it stopped (an `assert`, a fault the simulator cannot run…).
    pub result: Result<(), SimError>,
    /// The invariants it broke.
    pub violations: Vec<Violation>,
    /// The world it left, for a closer look.
    pub world: Option<Box<World>>,
    /// The effects of its first process: commits and network steps, what `crash_after(k)`
    /// counts (the flow and session runners; 0 for the others).
    pub effects: usize,
}

impl TestRun {
    /// Passed: it ended and broke nothing.
    pub fn passed(&self) -> bool {
        self.result.is_ok() && self.violations.is_empty()
    }
}

/// The process and program facets a test's `simulate` calls asked for.
#[derive(Clone, Debug, Default)]
struct Host {
    crash_after: Option<usize>,
    host_retry: Option<usize>,
    reuse_key: bool,
    /// Whether `crash_after` has fired.
    crashed: bool,
    invocations: usize,
    /// The run to compare with: `crash_after` pauses instead of crashing.
    calm: bool,
    /// Whether `crash_after` was set for an invocation.
    armed: bool,
    /// The faults each `simulate(R, faults)` gave, `--simulate`'s merged in.
    given: Vec<(String, FaultSet)>,
}

/// Checks that a run applied every fault it was given (the flow, test and session runners): a
/// rail fault some request met, on its binding or, for `None`, on any; `crash_after` a crash.
/// A fault the run never used is an error naming it and the runner, never ignored.
fn check_applied(
    runner: &str,
    w: &World,
    given: &[(Option<String>, FaultSet)],
    crashed: bool,
) -> Result<(), SimError> {
    for (binding, set) in given {
        for name in set.rail_names() {
            let used = match binding {
                Some(b) => w.rails.used.contains(&(b.clone(), name)),
                None => w.rails.used.iter().any(|(_, n)| *n == name),
            };
            if !used {
                let on = binding
                    .as_ref()
                    .map_or_else(|| "any binding".to_owned(), |b| format!("`{b}`"));
                return Err(SimError::Fault(format!(
                    "the {runner} runner did not apply `{name}`: no request on {on} met it"
                )));
            }
        }
        if let (Some(n), false) = (set.crash_after, crashed) {
            return Err(SimError::Fault(format!(
                "the {runner} runner did not apply `crash_after({n})`: the run has fewer than \
                 {n} effects"
            )));
        }
    }
    Ok(())
}

impl<'p> Sim<'p> {
    /// A simulation with the test prelude's fixtures.
    pub fn with_fixtures(p: &'p Program) -> Result<Self, SimError> {
        let mut sim = Sim::new(p)?;
        let xaf = |n: i128| Amount::of(n, "XAF", 0);
        let w = &mut sim.w;
        let wallet = w.ledger.open_wallet("test_wallet", &[xaf(OPENING)?])?;
        // A sender's USD wallet, so a flow that sends from one (`remit`) reaches its rail call
        // with fixture arguments; with FX rates, a desk to convert against.
        let usd = w.ledger.open_wallet(
            "test_sender_wallet",
            &[Amount::of(OPENING * 100, "USD", 2)?],
        )?;
        if !p.rates.is_empty() {
            w.ledger.fund_desk(&xaf(DESK_XAF)?)?;
        }
        let float = w.ledger.open_wallet("test_agent_float", &[])?;
        let shop = w.ledger.open_wallet("test_merchant_wallet", &[])?;
        let s = |t: &str| Value::Str(t.to_owned());
        let fixtures = [
            ("test_wallet", wallet.clone()),
            ("test_sender_wallet", usd),
            (
                "test_customer",
                Value::Record(
                    "Customer".into(),
                    vec![("msisdn".into(), s(CUSTOMER)), ("wallet".into(), wallet)],
                ),
            ),
            (
                "test_agent",
                Value::Record(
                    "Agent".into(),
                    vec![("msisdn".into(), s(AGENT)), ("float".into(), float)],
                ),
            ),
            (
                "test_merchant",
                Value::Record(
                    "Merchant".into(),
                    vec![
                        ("msisdn".into(), s(MERCHANT)),
                        ("wallet".into(), shop),
                        ("name".into(), s("Test Merchant")),
                    ],
                ),
            ),
            ("ledger", Value::Word("ledger".into())),
        ];
        w.fixtures = fixtures
            .into_iter()
            .map(|(n, v)| (n.to_owned(), v))
            .collect();
        w.rails.balances.insert(CUSTOMER.to_owned(), OPENING);
        Ok(sim)
    }

    /// `sim.balance(x)`, in XAF (ADR-0047 decision 9).
    fn balance_of(&self, x: &Value) -> Result<Value, SimError> {
        let minor = match x {
            Value::Wallet(_) => self.w.ledger.balance(x, "XAF")?,
            Value::Record(kind, _) if kind == "Customer" => match x.field("msisdn")? {
                Value::Str(m) => self.w.rails.balances.get(&m).copied().unwrap_or(0),
                _ => 0,
            },
            Value::Record(kind, _) if kind == "Agent" => {
                self.w.ledger.balance(&x.field("float")?, "XAF")?
            }
            Value::Record(kind, _) if kind == "Merchant" => {
                self.w.ledger.balance(&x.field("wallet")?, "XAF")?
            }
            other => return Err(SimError::Runtime(format!("no balance of {other:?}"))),
        };
        Ok(Value::Amount(Amount::of(minor, "XAF", 0)?))
    }

    /// `ledger.balanced()`: every transaction balances, per currency.
    fn balanced(&self) -> bool {
        let mut sums: BTreeMap<(u64, &str), i128> = BTreeMap::new();
        for e in &self.w.ledger.entries {
            *sums.entry((e.tx, e.currency.as_str())).or_default() += e.delta;
        }
        sums.values().all(|s| *s == 0)
    }

    /// Runs `f` as a host would, restarting the process and retrying after `crash_after`.
    fn hosted<T>(
        &mut self,
        host: &mut Host,
        f: &mut dyn FnMut(&mut Sim<'p>) -> Result<T, SimError>,
    ) -> Result<T, SimError> {
        match f(self) {
            Err(SimError::Crash(_)) => {
                host.crashed = true;
                self.restart();
                f(self)
            }
            other => other,
        }
    }

    /// A host call of a test: the test prelude, or a flow the test invokes.
    fn host(
        &mut self,
        host: &mut Host,
        extra: &FaultSet,
        callee: &str,
        args: Vec<Value>,
        name: &str,
    ) -> Result<Value, SimError> {
        // `test::balance_2` is `test::balance` for another signature (ADR-0047's note).
        let callee = match callee.rsplit_once('_') {
            Some((base, n))
                if callee.starts_with("test::")
                    && !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit()) =>
            {
                base
            }
            _ => callee,
        };
        let fault = |n: &str, args: Vec<Value>| Value::Enum(n.to_owned(), args);
        Ok(match callee {
            "test::simulate" => {
                let (Some(Value::Word(binding)), Some(Value::List(faults))) =
                    (args.first(), args.get(1))
                else {
                    return Err(SimError::Ir(
                        "`simulate` takes a rail binding and faults".into(),
                    ));
                };
                let mut set = FaultSet::parse(faults)?;
                set.merge(extra)?;

                host.crash_after = host.crash_after.or(set.crash_after);
                host.host_retry = host.host_retry.or(set.host_retry);
                host.reuse_key |= set.reuse_key;
                self.w.rails.faults.insert(binding.clone(), set.rail_part());
                host.given.push((binding.clone(), set));
                Value::Word(binding.clone())
            }
            "test::balance" => self.balance_of(
                args.get(1)
                    .ok_or_else(|| SimError::Ir("`balance` of nothing".into()))?,
            )?,
            "test::run_until_idle" => {
                self.hosted(host, &mut |s| s.settle())?;
                Value::Unit
            }
            "test::balanced" => Value::Bool(self.balanced()),
            "test::assert" => {
                if args.first() != Some(&Value::Bool(true)) {
                    return Err(SimError::Assert(format!("`{name}`")));
                }
                Value::Unit
            }
            other if other.starts_with("test::") => fault(other.trim_start_matches("test::"), args),
            flow => {
                host.invocations += 1;
                let id = format!("test-{}", host.invocations);
                // `crash_after(n)` counts from the first invocation, and fires once.
                if let (Some(n), false) = (host.crash_after, host.armed) {
                    self.faults.n = Some(self.faults.trace.len() + n);
                    self.faults.pause = host.calm;
                    host.armed = true;
                }
                let result = self.hosted(host, &mut |s| s.invoke(flow, &args, &id))?;
                // `host_retry(n)`: the host asks again; the flow runs once. A crash in any of
                // these invocations is survived like one in the first (ADR-0049's first P0).
                for _ in 0..host.host_retry.unwrap_or(0) {
                    let again = self.hosted(host, &mut |s| s.invoke(flow, &args, &id))?;
                    if again.journal() != result.journal() {
                        return Err(SimError::Runtime(format!(
                            "a host retry of `{flow}` got another result"
                        )));
                    }
                }
                // `reuse_key`: another invocation with the same key, never sent.
                if host.reuse_key {
                    let reused = format!("{id}-reused");
                    self.hosted(host, &mut |s| s.invoke(flow, &args, &reused))?;
                }
                result
            }
        })
    }

    /// Runs test function `name` to its end; whether a crash happened.
    fn run_test_body(
        &mut self,
        name: &str,
        extra: &FaultSet,
        calm: bool,
    ) -> Result<(bool, Vec<(String, FaultSet)>), SimError> {
        let mut host = Host {
            calm,
            ..Host::default()
        };
        let interp = Interp { p: self.p };
        let mut frame = interp.frame(name, &[])?;
        loop {
            let mut seg = Seg {
                owner: Owner::Inv(format!("@{name}")),
                n: 0,
                outbox: Vec::new(),
                dups: Default::default(),
            };
            match interp.exec(&mut self.w, &mut seg, &mut frame)? {
                Exit::Return(_) => break,
                Exit::Suspend(Step::Host { callee, args }) => {
                    let v = self.host(&mut host, extra, &callee, args, name)?;
                    if let Some(b) = frame.bind.take() {
                        frame.env.insert(b, v);
                    }
                }
                Exit::Suspend(other) => {
                    return Err(SimError::Ir(format!("a test suspended on {}", other.tag())))
                }
            }
        }
        // What is still due when the test ends: its defers settle (A2), then the checks.
        self.hosted(&mut host, &mut |s| s.settle())?;
        Ok((host.crashed, host.given))
    }
}

/// Runs test `name` of `p`, with `extra` faults on every binding (from `--simulate`), and
/// checks every invariant. A test with `crash_after` is also compared with the same test
/// without it (ADR-0047 decision 12).
pub fn run_test(p: &Program, name: &str, extra: &FaultSet, label: Option<&str>) -> TestRun {
    let mut out = TestRun {
        name: name.to_owned(),
        fault: label.map(str::to_owned),
        result: Ok(()),
        violations: Vec::new(),
        world: None,
        effects: 0,
    };
    let mut sim = match Sim::with_fixtures(p) {
        Ok(s) => s,
        Err(e) => {
            out.result = Err(e);
            return out;
        }
    };
    let ended = sim.run_test_body(name, extra, false);
    out.violations = after(&sim.w);
    if calm_process(extra) {
        out.violations.extend(deadlines(p, &sim.w));
    }
    for (n, d) in &sim.found {
        out.violations.push(Violation {
            invariant: "conservation",
            detail: format!("after effect {n}: {d}"),
        });
    }
    match ended {
        Ok((crashed, given)) => {
            // Every fault given must be applied: a test's `simulate` faults on their binding, and
            // `--simulate`'s on a binding the test simulates (or none at all, an error).
            let mut sets: Vec<(Option<String>, FaultSet)> =
                given.into_iter().map(|(b, s)| (Some(b), s)).collect();
            if sets.is_empty() && *extra != FaultSet::default() {
                sets.push((None, extra.clone()));
            }
            if let Err(e) = check_applied("test", &sim.w, &sets, crashed) {
                out.result = Err(e);
            } else if crashed {
                // Crash equivalence: the same test, the crash left out.
                let calm = Sim::with_fixtures(p)
                    .and_then(|mut s| s.run_test_body(name, extra, true).map(|_| s));
                match calm {
                    Ok(want) => out.violations.extend(equivalent(&sim.w, &want.w)),
                    Err(e) => out.result = Err(e),
                }
            }
        }
        Err(e) => out.result = Err(e),
    }
    out.world = Some(Box::new(sim.w));
    out
}

impl Sim<'_> {
    /// A fixture argument for a parameter of type `t` (ADR-0047 decision 11): the fixtures by
    /// type, the customer's MSISDN, 1,000 units of an amount's currency, a key named for `flow`.
    pub(crate) fn fixture_for(
        &self,
        t: &nolos_ir::Ty,
        flow: &str,
        n: &mut u32,
    ) -> Result<Value, SimError> {
        use nolos_ir::{Ty, TyArg};
        *n += 1;
        // A list: two elements. A record of the program: each field a fixture of its type, so
        // strings differ (`e1`, `e2`) and so do the keys derived from them.
        if let Ty::List(elem) = t {
            return Ok(Value::List(vec![
                self.fixture_for(elem, flow, n)?,
                self.fixture_for(elem, flow, n)?,
            ]));
        }
        if let Ty::Con(name, _) = t {
            if let Some(fields) = self
                .p
                .module
                .types
                .iter()
                .any(|d| &d.name == name)
                .then(|| self.p.module.fields(t))
                .flatten()
            {
                let mut out = Vec::new();
                for (f, ft) in fields {
                    out.push((f, self.fixture_for(&ft, flow, n)?));
                }
                return Ok(Value::Record(name.clone(), out));
            }
        }
        let fixture = |n: &str| {
            self.w
                .fixtures
                .get(n)
                .cloned()
                .ok_or_else(|| SimError::Runtime(format!("no fixture `{n}`")))
        };
        Ok(match t {
            Ty::Con(name, args) => match name.as_str() {
                "Wallet" => fixture("test_wallet")?,
                "Customer" => fixture("test_customer")?,
                "Agent" => fixture("test_agent")?,
                "Merchant" => fixture("test_merchant")?,
                "Sender" => Value::Record(
                    "Sender".into(),
                    vec![
                        ("msisdn".into(), Value::Str(CUSTOMER.to_owned())),
                        ("wallet".into(), fixture("test_sender_wallet")?),
                    ],
                ),
                "Msisdn" => Value::Str(CUSTOMER.to_owned()),
                "IdemKey" => Value::Str(format!("k-{flow}")),
                "String" => Value::Str(format!("s{n}")),
                // A session's inputs (ADR-0052): a PIN the directory accepts, a known code.
                "Pin" => Value::Str("1234".to_owned()),
                "MerchantCode" => Value::Str("M1".to_owned()),
                // A menu choice: 1, the confirming answer (ADR-0072 §5).
                "Int" => Value::Int(1),
                "Amount" => {
                    let (Some(TyArg::Ty(Ty::Con(c, _))), Some(TyArg::Int(s))) =
                        (args.first(), args.get(1))
                    else {
                        return Err(SimError::Fault(format!("no fixture for `{t}`")));
                    };
                    let scale = u8::try_from(*s)
                        .map_err(|_| SimError::Fault(format!("no fixture for `{t}`")))?;
                    Value::Amount(Amount::of(1_000 * 10i128.pow(u32::from(scale)), c, scale)?)
                }
                _ => {
                    return Err(SimError::Fault(format!(
                        "no fixture for a parameter of type `{t}`"
                    )))
                }
            },
            _ => {
                return Err(SimError::Fault(format!(
                    "no fixture for a parameter of type `{t}`"
                )))
            }
        })
    }

    /// Runs flow `flow` once with fixture arguments and `extra` on every binding.
    fn run_flow_body(
        &mut self,
        flow: &str,
        extra: &FaultSet,
        calm: bool,
    ) -> Result<bool, SimError> {
        let f = Interp { p: self.p }.func(flow)?;
        let mut args = Vec::new();
        let mut n = 0;
        for &v in &f.params {
            let t = f
                .value_ty(v)
                .ok_or_else(|| SimError::Ir(format!("@{flow}: an untyped parameter")))?;
            args.push(self.fixture_for(t, flow, &mut n)?);
        }
        let faults: BTreeMap<String, FaultSet> = self
            .p
            .module
            .rails
            .iter()
            .map(|r| (r.name.clone(), extra.rail_part()))
            .collect();
        self.run_case_body(flow, args, &faults, extra, calm)
    }

    /// Invokes `flow` with `args` as the host, `faults` on each binding and `process`'s process
    /// and program facets, then lets its defers settle; whether a crash happened.
    fn run_case_body(
        &mut self,
        flow: &str,
        args: Vec<Value>,
        faults: &BTreeMap<String, FaultSet>,
        process: &FaultSet,
        calm: bool,
    ) -> Result<bool, SimError> {
        for (b, set) in faults {
            self.w.rails.faults.insert(b.clone(), set.clone());
        }
        let mut host = Host {
            crash_after: process.crash_after,
            host_retry: process.host_retry,
            reuse_key: process.reuse_key,
            calm,
            ..Host::default()
        };
        self.host(&mut host, &FaultSet::default(), flow, args, flow)?;
        self.hosted(&mut host, &mut |s| s.settle())?;
        Ok(host.crashed)
    }
}

/// Whether `f` has no process fault, so the deadline invariant applies (ADR-0051 decision D7).
fn calm_process(f: &FaultSet) -> bool {
    f.crash_after.is_none() && f.host_retry.is_none()
}

/// Every violation `sim` found: after each commit, and once it is done.
fn violations(sim: &Sim<'_>) -> Vec<Violation> {
    let mut out = after(&sim.w);
    for (n, d) in &sim.found {
        out.push(Violation {
            invariant: "conservation",
            detail: format!("after effect {n}: {d}"),
        });
    }
    out
}

/// Sets up the world of one run: the fixtures, then what `prepare` adds; the case's arguments.
pub type Prepare<'a> = &'a dyn Fn(&mut World) -> Result<Vec<Value>, SimError>;

/// One soundness case (ADR-0049): `flow` of `p` invoked with the arguments `prepare` makes,
/// `faults` on each binding and `process`'s process and program facets. It checks every
/// invariant of ADR-0046, and crash equivalence against the same case with the crash replaced
/// by a pause (ADR-0047 decision 12).
pub fn run_case(
    p: &Program,
    flow: &str,
    prepare: Prepare<'_>,
    faults: &BTreeMap<String, FaultSet>,
    process: &FaultSet,
) -> TestRun {
    let mut out = TestRun {
        name: flow.to_owned(),
        fault: None,
        result: Ok(()),
        violations: Vec::new(),
        world: None,
        effects: 0,
    };
    let start = |p| -> Result<(Sim<'_>, Vec<Value>), SimError> {
        let mut sim = Sim::with_fixtures(p)?;
        let args = prepare(&mut sim.w)?;
        Ok((sim, args))
    };
    // The durable runner gives each binding its rail faults and the host the process and
    // program ones: a fault on the wrong side would be ignored, so it is an error.
    for (b, set) in faults {
        if let Some(name) = set.host_names().first() {
            out.result = Err(SimError::Fault(format!(
                "the durable runner does not apply `{name}` on binding `{b}`: give process and \
                 program faults in `process`"
            )));
            return out;
        }
    }
    if let Some(name) = process.rail_names().first() {
        out.result = Err(SimError::Fault(format!(
            "the durable runner does not apply `{name}` in `process`: give rail faults per binding"
        )));
        return out;
    }
    let (mut sim, args) = match start(p) {
        Ok(s) => s,
        Err(e) => {
            out.result = Err(e);
            return out;
        }
    };
    let ended = sim.run_case_body(flow, args, faults, process, false);
    out.violations = violations(&sim);
    if calm_process(process) {
        out.violations.extend(deadlines(p, &sim.w));
    }
    match ended {
        Ok(true) => {
            let calm = start(p).and_then(|(mut s, args)| {
                s.run_case_body(flow, args, faults, process, true)
                    .map(|_| s)
            });
            match calm {
                Ok(want) => out.violations.extend(equivalent(&sim.w, &want.w)),
                Err(e) => out.result = Err(e),
            }
        }
        Ok(false) => {}
        Err(e) => out.result = Err(e),
    }
    out.world = Some(Box::new(sim.w));
    out
}

/// Runs flow `flow` of `p` with fixture arguments, `extra` on every binding (`nolos test` on a
/// file without `@test` functions, ADR-0047 decision 11), and checks every invariant.
pub fn run_flow(p: &Program, flow: &str, extra: &FaultSet, label: Option<&str>) -> TestRun {
    let mut out = TestRun {
        name: flow.to_owned(),
        fault: label.map(str::to_owned),
        result: Ok(()),
        violations: Vec::new(),
        world: None,
        effects: 0,
    };
    let mut sim = match Sim::with_fixtures(p) {
        Ok(s) => s,
        Err(e) => {
            out.result = Err(e);
            return out;
        }
    };
    let ended = sim.run_flow_body(flow, extra, false);
    out.effects = sim.faults.trace.len();
    // Conservation after each commit too, as `run_test` reports it.
    out.violations = violations(&sim);
    if calm_process(extra) {
        out.violations.extend(deadlines(p, &sim.w));
    }
    // Every fault given must be applied (on any binding: `extra` is on all of them).
    let ended = ended.and_then(|crashed| {
        check_applied("flow", &sim.w, &[(None, extra.clone())], crashed).map(|()| crashed)
    });
    match ended {
        Ok(true) => {
            let calm = Sim::with_fixtures(p)
                .and_then(|mut s| s.run_flow_body(flow, extra, true).map(|_| s));
            match calm {
                Ok(want) => out.violations.extend(equivalent(&sim.w, &want.w)),
                Err(e) => out.result = Err(e),
            }
        }
        Ok(false) => {}
        Err(e) => out.result = Err(e),
    }
    out.world = Some(Box::new(sim.w));
    out
}

/// How a simulated session ended (ADR-0052 S7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// Every step ran.
    Done,
    /// An input step got no answer: nothing was done.
    NoAnswer(String),
    /// The body of this step outlived the USSD session: it ran on, and its screen went by SMS.
    TimedOut(String),
}

/// Where a simulated session's host keeps its runs (ADR-0052), as `createRuntime` is given one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// A durable store: each body is an invocation, a late screen goes through the outbox.
    Durable,
    /// None: only a session whose bodies move no money may run, a late screen through the
    /// notifier.
    None,
}

/// Whether a function with `effects` moves money: ledger work, a rail call or a reconciliation.
pub fn moves_money(effects: &std::collections::BTreeSet<String>) -> bool {
    effects
        .iter()
        .any(|e| e == "ledger" || e == "reconcile" || e.starts_with("rail("))
}

/// A simulated session: the run's invariants, the screens shown, and how it ended.
pub struct SessionRun {
    /// The run, as a test's.
    pub run: TestRun,
    /// The screens the gateway showed, in order, the last one included.
    pub screens: Vec<String>,
    /// How it ended, if it did.
    pub end: Option<SessionEnd>,
}

/// The subscriber's `text` as a step's input of type `t`, or `None` if it is not one (the
/// runtime's `parseInput`).
fn parse_input(t: &nolos_ir::Ty, text: &str) -> Option<Value> {
    use nolos_ir::{Ty, TyArg};
    let t_ = text.trim();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match t {
        Ty::Con(name, args) if args.is_empty() => match name.as_str() {
            "MerchantCode" => {
                (t_.len() <= 12 && !t_.is_empty() && t_.bytes().all(|b| b.is_ascii_alphanumeric()))
                    .then(|| Value::Str(t_.to_owned()))
            }
            "Pin" => {
                ((4..=12).contains(&t_.len()) && digits(t_)).then(|| Value::Str(t_.to_owned()))
            }
            "Msisdn" | "String" => Some(Value::Str(t_.to_owned())),
            "Int" => t_.parse::<i128>().ok().map(Value::Int),
            _ => None,
        },
        Ty::Con(name, args) if name == "Amount" => {
            let (Some(TyArg::Ty(Ty::Con(c, _))), Some(TyArg::Int(s))) = (args.first(), args.get(1))
            else {
                return None;
            };
            let scale = u8::try_from(*s).ok()?;
            let (int, frac) = t_.split_once('.').unwrap_or((t_, ""));
            if !digits(int)
                || (!frac.is_empty() && !digits(frac))
                || frac.len() > usize::from(scale)
            {
                return None;
            }
            let minor: i128 = format!("{int}{frac:0<w$}", w = usize::from(scale))
                .parse()
                .ok()?;
            Amount::of(minor, c, scale).ok().map(Value::Amount)
        }
        _ => None,
    }
}

/// Plays session `session` of `p` (ADR-0052 S7): `inputs` are the subscriber's answers, in
/// order, a bad one asked again; `extra` is on every binding, as `run_flow` sets it; and the
/// gateway ends the USSD session once a body's latency meter passes `drop_after_ms`, or its
/// step's `within`. A body that outlives the session runs on, and its screen goes by SMS. Every
/// invariant of ADR-0046 is checked at the end.
pub fn run_session(
    p: &Program,
    session: &str,
    inputs: &[&str],
    extra: &FaultSet,
    drop_after_ms: Option<i128>,
    store: Store,
    label: Option<&str>,
) -> SessionRun {
    let mut out = SessionRun {
        run: TestRun {
            name: session.to_owned(),
            fault: label.map(str::to_owned),
            result: Ok(()),
            violations: Vec::new(),
            world: None,
            effects: 0,
        },
        screens: Vec::new(),
        end: None,
    };
    let mut sim = match Sim::with_fixtures(p) {
        Ok(s) => s,
        Err(e) => {
            out.run.result = Err(e);
            return out;
        }
    };
    // Every fault given must be applied (on any binding: `extra` is on all of them).
    match sim
        .session_body(
            session,
            inputs,
            extra,
            drop_after_ms,
            store,
            &mut out.screens,
        )
        .and_then(|(end, crashed)| {
            check_applied("session", &sim.w, &[(None, extra.clone())], crashed).map(|()| end)
        }) {
        Ok(end) => out.end = Some(end),
        Err(e) => out.run.result = Err(e),
    }
    out.run.effects = sim.faults.trace.len();
    out.run.violations = violations(&sim);
    if calm_process(extra) {
        out.run.violations.extend(deadlines(p, &sim.w));
    }
    out.run.world = Some(Box::new(sim.w));
    out
}

impl Sim<'_> {
    fn session_body(
        &mut self,
        session: &str,
        inputs: &[&str],
        extra: &FaultSet,
        drop_after_ms: Option<i128>,
        store: Store,
        screens: &mut Vec<String>,
    ) -> Result<(SessionEnd, bool), SimError> {
        let s = self
            .p
            .module
            .sessions
            .iter()
            .find(|s| s.name == session)
            .ok_or_else(|| SimError::Ir(format!("no session @{session}")))?
            .clone();
        // A session that moves money needs a durable store, as `createRuntime` requires
        // (ADR-0052).
        if store == Store::None {
            for st in &s.steps {
                let Some(b) = &st.body else { continue };
                let f = self.interp().func(&b.fun)?;
                if moves_money(&f.effects) {
                    return Err(SimError::Runtime(format!(
                        "session `{session}`: step `{}` moves money, so the runtime needs a \
                         durable store (ADR-0052)",
                        st.name
                    )));
                }
            }
        }
        for r in &self.p.module.rails {
            self.w
                .rails
                .faults
                .insert(r.name.clone(), extra.rail_part());
        }
        let mut host = Host {
            crash_after: extra.crash_after,
            host_retry: extra.host_retry,
            reuse_key: extra.reuse_key,
            ..Host::default()
        };
        // `crash_after(n)` counts from the session's first effect, and fires once.
        if let Some(n) = host.crash_after {
            self.faults.n = Some(self.faults.trace.len() + n);
            host.armed = true;
        }
        let sid = format!("ussd-{}", session.rsplit("::").next().unwrap_or(session));
        let customer = self
            .w
            .fixtures
            .get("test_customer")
            .cloned()
            .ok_or_else(|| SimError::Runtime("no fixture `test_customer`".into()))?;
        let mut names: BTreeMap<String, Value> = BTreeMap::new();
        names.insert("customer".into(), customer.clone());
        names.insert(
            "key".into(),
            Value::Str(crate::idem_from(&Value::Str(sid.clone()))),
        );
        let args = |names: &BTreeMap<String, Value>, c: &nolos_ir::StepCall| {
            c.args
                .iter()
                .map(|a| {
                    names
                        .get(a)
                        .cloned()
                        .ok_or_else(|| SimError::Ir(format!("session name `{a}` is not bound")))
                })
                .collect::<Result<Vec<Value>, SimError>>()
        };
        let mut answers = inputs.iter();
        for st in &s.steps {
            let screen = match &st.screen {
                Some(c) => {
                    let a = args(&names, c)?;
                    let id = format!("ussd:{sid}:{}:screen", st.name);
                    match self.hosted(&mut host, &mut |s| s.invoke(&c.fun, &a, &id))? {
                        Value::Str(text) => Some(text),
                        other => {
                            return Err(SimError::Ir(format!("a screen rendered {other:?}")));
                        }
                    }
                }
                None => None,
            };
            if let Some(t) = &st.input {
                screens.extend(screen.clone());
                let value = loop {
                    let Some(text) = answers.next() else {
                        return Ok((SessionEnd::NoAnswer(st.name.clone()), host.crashed));
                    };
                    if let Some(v) = parse_input(t, text) {
                        break v;
                    }
                    screens.extend(screen.clone());
                };
                names.insert(st.name.clone(), value);
                continue;
            }
            if let Some(b) = &st.body {
                let a = args(&names, b)?;
                let id = format!("ussd:{sid}:{}", st.name);
                let limit = drop_after_ms.map_or(i128::from(st.within_ms), |d| {
                    d.min(i128::from(st.within_ms))
                });
                // The screen goes in the body's final segment, if the step is over by then
                // (ADR-0052): the outbox sends it once, crash or not.
                let note_id = format!("{id}:screen");
                if let (Some(text), Store::Durable) = (&screen, store) {
                    let to = match customer.field("msisdn")? {
                        Value::Str(m) => m,
                        _ => String::new(),
                    };
                    self.w.notes.insert(
                        id.clone(),
                        crate::world::Note {
                            to,
                            text: text.clone(),
                            id: note_id.clone(),
                            after_ms: limit,
                        },
                    );
                }
                let result = self.hosted(&mut host, &mut |s| s.invoke(&b.fun, &a, &id))?;
                // `host_retry(n)`: the body is asked again; it runs once.
                for _ in 0..host.host_retry.unwrap_or(0) {
                    let again = self.hosted(&mut host, &mut |s| s.invoke(&b.fun, &a, &id))?;
                    if again.journal() != result.journal() {
                        return Err(SimError::Runtime(format!(
                            "a host retry of `{}` got another result",
                            b.fun
                        )));
                    }
                }
                // `reuse_key`: another invocation under the session's key, never sent.
                if host.reuse_key {
                    let reused = format!("{id}-reused");
                    self.hosted(&mut host, &mut |s| s.invoke(&b.fun, &a, &reused))?;
                }
                let charged = self.w.charged.get(&id).copied().unwrap_or(0);
                if charged > limit {
                    // The USSD session is over; the body ran on, and its screen is in the outbox, or,
                    // with no durable store, goes through the notifier.
                    self.hosted(&mut host, &mut |s| s.settle())?;
                    if let (Some(text), Store::None) = (&screen, store) {
                        self.w.sent.push(format!("{note_id}|{text}"));
                    }
                    return Ok((SessionEnd::TimedOut(st.name.clone()), host.crashed));
                }
            }
            if let Some(text) = screen {
                screens.push(text);
                break;
            }
        }
        self.hosted(&mut host, &mut |s| s.settle())?;
        Ok((SessionEnd::Done, host.crashed))
    }
}
