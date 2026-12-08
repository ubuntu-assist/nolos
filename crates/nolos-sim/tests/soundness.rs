//! The soundness property suite (`03` §9, `10` §3, ADR-0049): random well-typed flows × random
//! fault scripts on the simulator. Each case must hold every invariant of ADR-0046, crash
//! equivalence and termination (a step bound). A recipe the checker rejects is discarded, and the
//! discard rate is printed (above 50% fails). A failure is a P0: its shrunk case goes to
//! `tests/soundness/`, which [`regressions_hold`] runs on every `cargo test`.
//!
//! `PROPTEST_CASES` sets the case count (64 by default), `NOLOS_SOUNDNESS_SEED` the seed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::sync::Mutex;

use nolos_currency::CurrencyTable;
use nolos_driver::SourceModule;
use nolos_sim::check::{after, unresolved};
use nolos_sim::faults::FaultSet;
use nolos_sim::resolve::resolve_all;
use nolos_sim::testing::{run_case, TestRun, CUSTOMER};
use nolos_sim::value::Decimal;
use nolos_sim::world::World;
use nolos_sim::{Amount, Program, SimError, Value};
use nolos_span::SourceMap;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};

mod common;
mod soundness_cb;
use common::root;
use soundness_cb::MomoRail;

/// The seed CI records; `NOLOS_SOUNDNESS_SEED` overrides it.
const SEED: u64 = 0x4e4f_4c4f_5336;
/// The most instructions one case may execute (ADR-0049 decision 1).
const STEP_LIMIT: u64 = 200_000;
/// The binding names, as the generated module declares them.
const SWITCH: &str = "gen::Switch";
const MOMO: &str = "gen::Momo";

// --- recipes ------------------------------------------------------------------------------------

/// What happens to a request whose fate is not known.
#[derive(Clone, Debug)]
enum OnUnknown {
    Escalate,
    Status,
    /// `defer reconcile`, with what its `Committed` arm does after settling.
    Defer {
        every: u32,
        then: Vec<Snip>,
    },
}

/// What is done with `Money`.
#[derive(Clone, Debug)]
enum Use {
    Credit,
    /// `split` with a literal part, proven or rejected by the checker.
    SplitLit(u32),
    /// `split` with the `net` parameter: checked at run time (N0110, ADR-0048).
    SplitNet,
    /// The same, in a frameless fn.
    SplitFn,
    /// `hold_funds`, then out through the switch.
    HoldFunds(OnUnknown),
}

/// One statement of the flow.
#[derive(Clone, Debug)]
enum Snip {
    /// Reserve, send through the switch, and maybe more once committed.
    Send {
        amt: u32,
        expires: &'static str,
        unknown: OnUnknown,
        then: Vec<Snip>,
        sms: bool,
    },
    /// Reserve, then a durable fn sends it.
    Durable {
        amt: u32,
    },
    /// Reserve, capture, and use the money.
    Capture {
        amt: u32,
        then: Use,
    },
    /// Expect a collection, debit the customer, and use the money.
    Collect {
        amt: u32,
        unknown: OnUnknown,
        then: Use,
    },
    /// Quote, reserve USD, convert, and use the XAF.
    Convert {
        cents: u32,
        then: Use,
    },
    /// Reserve a total, `split_by` the payees, and send or capture each part.
    Fan {
        total: u32,
        durable: bool,
    },
    Sms,
}

/// A fault and its argument, as `nolos test --simulate` writes it.
#[derive(Clone, Debug)]
struct Fault(&'static str, Option<Arg>);

#[derive(Clone, Debug)]
enum Arg {
    Ms(i128),
    Xaf(i128),
    /// A kind, as `forged_callback("replay")` takes it.
    Kind(&'static str),
}

/// One case: the flow's body, its arguments, and the faults.
#[derive(Clone, Debug)]
struct Case {
    body: Vec<Snip>,
    /// The flow's `within`, if any: the deadline invariant then applies (ADR-0051).
    within: Option<&'static str>,
    wallet: u32,
    usd: u32,
    net: u32,
    gross: Vec<u32>,
    switch: Vec<Fault>,
    momo: Vec<Fault>,
    /// The adapter `Momo` runs: the built-in GSMA adapter, its non-final copy (A1′, ADR-0064),
    /// or a copy that calls back (ADR-0070).
    momo_rail: MomoRail,
    process: Vec<Fault>,
    /// After the run, the operations team resolves what it left, with this XAF threshold for
    /// a second approver (ADR-0058, Q-R4); `None`: no resolution.
    resolve: Option<u32>,
}

// --- strategies ---------------------------------------------------------------------------------

fn amt() -> impl Strategy<Value = u32> {
    prop_oneof![Just(100), Just(300), Just(1_000), 1u32..3_000]
}

fn expires() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("30s"), Just("2m"), Just("10m")]
}

fn every() -> impl Strategy<Value = u32> {
    prop_oneof![Just(10), Just(30), Just(60)]
}

fn unknown(depth: u32) -> BoxedStrategy<OnUnknown> {
    // An arm may not reserve, hold or expect (N0603, ADR-0051): of the snips, only `sms` is
    // allowed after the arm settles.
    let then = if depth == 0 {
        Just(Vec::new()).boxed()
    } else {
        vec(Just(Snip::Sms), 0..=1).boxed()
    };
    prop_oneof![
        1 => Just(OnUnknown::Escalate),
        1 => Just(OnUnknown::Status),
        2 => (every(), then).prop_map(|(every, then)| OnUnknown::Defer { every, then }),
    ]
    .boxed()
}

fn money_use() -> BoxedStrategy<Use> {
    prop_oneof![
        Just(Use::Credit),
        amt().prop_map(Use::SplitLit),
        Just(Use::SplitNet),
        Just(Use::SplitFn),
        unknown(0).prop_map(Use::HoldFunds),
    ]
    .boxed()
}

fn snip(depth: u32) -> BoxedStrategy<Snip> {
    let then = if depth == 0 {
        Just(Vec::new()).boxed()
    } else {
        vec(snip(depth - 1), 0..=2).boxed()
    };
    prop_oneof![
        3 => (amt(), expires(), unknown(depth), then, any::<bool>()).prop_map(
            |(amt, expires, unknown, then, sms)| Snip::Send { amt, expires, unknown, then, sms }
        ),
        1 => amt().prop_map(|amt| Snip::Durable { amt }),
        2 => (amt(), money_use()).prop_map(|(amt, then)| Snip::Capture { amt, then }),
        2 => (amt(), unknown(0), money_use()).prop_map(|(amt, unknown, then)| {
            // A deferred collection uses its money in an arm, where `hold_funds` is N0603.
            let then = match (&unknown, then) {
                (OnUnknown::Defer { .. }, Use::HoldFunds(_)) => Use::Credit,
                (_, then) => then,
            };
            Snip::Collect { amt, unknown, then }
        }),
        1 => (prop_oneof![Just(250u32), Just(1_000), 1u32..2_000], money_use())
            .prop_map(|(cents, then)| Snip::Convert { cents, then }),
        1 => (prop_oneof![Just(1_500u32), Just(2_000), 1u32..4_000], any::<bool>())
            .prop_map(|(total, durable)| Snip::Fan { total, durable }),
        1 => Just(Snip::Sms),
    ]
    .boxed()
}

fn ms() -> impl Strategy<Value = i128> {
    prop_oneof![Just(1_000), Just(45_000), Just(90_000), Just(600_000)]
}

/// One binding's faults: at most one per facet (ADR-0047 decision 7).
fn binding_faults() -> impl Strategy<Value = Vec<Fault>> {
    let answer = prop_oneof![
        4 => Just(None),
        1 => Just(Some(Fault("timeout", None))),
        1 => Just(Some(Fault("http_5xx_but_done", None))),
        1 => Just(Some(Fault("duplicate_rejected", None))),
        1 => (1i128..500).prop_map(|n| Some(Fault("commit_amount", Some(Arg::Xaf(n))))),
    ];
    let fate = prop_oneof![
        3 => Just(None),
        1 => Just(Some(Fault("ok", None))),
        1 => Just(Some(Fault("fail", None))),
        1 => ms().prop_map(|d| Some(Fault("late_success", Some(Arg::Ms(d))))),
        1 => ms().prop_map(|d| Some(Fault("late_failure", Some(Arg::Ms(d))))),
        1 => Just(Some(Fault("stuck_pending", None))),
        1 => ms().prop_map(|d| Some(Fault("not_found", Some(Arg::Ms(d))))),
        1 => ms().prop_map(|d| Some(Fault("late_success_after_abort", Some(Arg::Ms(d))))),
        1 => Just(Some(Fault("lost_callback", None))),
    ];
    let deposit = prop_oneof![
        4 => Just(None),
        1 => (1i128..100).prop_map(|n| Some(Fault("excess_deposit", Some(Arg::Xaf(n))))),
        1 => (1i128..2_000).prop_map(|n| Some(Fault("deposit_mismatch", Some(Arg::Xaf(n))))),
        1 => Just(Some(Fault("duplicate_callback", None))),
    ];
    (answer, fate, deposit).prop_map(|(a, f, d)| [a, f, d].into_iter().flatten().collect())
}

fn process_faults() -> impl Strategy<Value = Vec<Fault>> {
    let process = prop_oneof![
        2 => Just(None),
        1 => (1i128..16).prop_map(|n| Some(Fault("crash_after", Some(Arg::Ms(n))))),
        1 => (1i128..3).prop_map(|n| Some(Fault("host_retry", Some(Arg::Ms(n))))),
    ];
    let program = prop_oneof![4 => Just(None), 1 => Just(Some(Fault("reuse_key", None)))];
    (process, program).prop_map(|(a, b)| [a, b].into_iter().flatten().collect())
}

fn case() -> impl Strategy<Value = Case> {
    (
        (
            vec(snip(2), 1..=4),
            // Generous budgets: a tight one is mostly N0604, and a fan-out is N0605 under any.
            prop_oneof![3 => Just(None), 1 => Just(Some("1m")), 1 => Just(Some("10m"))],
        ),
        prop_oneof![1 => Just(0u32), 1 => Just(1_500), 3 => Just(100_000)],
        prop_oneof![1 => Just(0u32), 3 => Just(10_000)],
        amt(),
        vec(amt(), 1..=3),
        binding_faults(),
        binding_faults(),
        process_faults(),
        prop_oneof![1 => Just(None), 3 => amt().prop_map(Some)],
        (soundness_cb::momo_rail(), soundness_cb::forgery()),
    )
        .prop_map(
            |(
                (body, within),
                wallet,
                usd,
                net,
                gross,
                switch,
                momo,
                process,
                resolve,
                (momo_rail, forgery),
            )| Case {
                body,
                within,
                wallet,
                usd,
                net,
                gross,
                switch,
                // Only an adapter that signs its callbacks can meet a forgery (ADR-0069).
                momo: match momo_rail {
                    MomoRail::Calls(_) => momo.into_iter().chain(forgery).collect(),
                    _ => momo,
                },
                momo_rail,
                process,
                resolve,
            },
        )
}

// --- rendering ----------------------------------------------------------------------------------

const PRELUDE: &str = r#"import rails::mojaloop
import rails::gsma
import fx
rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }
rail Momo : GsmaMM_v1_2 { idempotency = reject }
account fees: Account<XAF>
account pool: Account<XAF>
account dust: Account<USD>

type Payee = { msisdn: Msisdn, gross: Amount<XAF, 0> }

fn send_d(h: Hold<XAF>, to: Msisdn, key: IdemKey) {
  match Switch::transfer(h, to, key) {
    Committed(r) => h.post(r)
    Aborted(why) => h.void(why)
    Unknown(p) => match p.status() {
      Committed(r) => h.post(r)
      Aborted(why) => h.void(why)
      Unknown(q) => escalate(h, q)
    }
  }
}

fn take_fee(m: Money<XAF, 0>, net: Amount<XAF, 0>, w: Wallet) {
  let (a, b) = split(m, [net])
  w.credit(a)
  fees.credit(b)
}

"#;

/// The generated flow's signature, before its `within` and body.
const FLOW: &str =
    "flow gen(w: Wallet, u: Wallet, to: Msisdn, net: Amount<XAF, 0>, staff: [Payee], key: IdemKey)";

/// Source lines at an indentation.
struct Out {
    lines: Vec<String>,
}

impl Out {
    fn line(&mut self, ind: usize, text: &str) {
        self.lines.push(format!("{}{text}", "  ".repeat(ind)));
    }
}

/// What a `Committed` outcome of hold `h` does with receipt `r`: post it, then `more`.
type Commit<'a> = &'a dyn Fn(&mut Out, usize, &str);

fn render_unknown(
    o: &mut Out,
    ind: usize,
    u: &OnUnknown,
    h: &str,
    q: &str,
    p: &str,
    commit: Commit<'_>,
) {
    match u {
        OnUnknown::Escalate => o.line(ind, &format!("Unknown({q}) => escalate({h}, {q})")),
        OnUnknown::Status => {
            o.line(ind, &format!("Unknown({q}) => match {q}.status() {{"));
            o.line(ind + 1, &format!("Committed(rs{p}) => {{"));
            commit(o, ind + 2, &format!("rs{p}"));
            o.line(ind + 1, "}");
            o.line(ind + 1, &format!("Aborted(as{p}) => {h}.void(as{p})"));
            o.line(ind + 1, &format!("Unknown(qs{p}) => escalate({h}, qs{p})"));
            o.line(ind, "}");
        }
        OnUnknown::Defer { every, then } => {
            o.line(
                ind,
                &format!(
                    "Unknown({q}) => defer reconcile({q}, every = {every}s, until = {h}.expiry) {{"
                ),
            );
            o.line(ind + 1, &format!("Committed(rd{p}) => {{"));
            commit(o, ind + 2, &format!("rd{p}"));
            for (i, s) in then.iter().enumerate() {
                render(o, ind + 2, s, &format!("{p}d{i}"));
            }
            o.line(ind + 1, "}");
            o.line(ind + 1, &format!("Aborted(ad{p}) => {h}.void(ad{p})"));
            o.line(ind + 1, &format!("Timeout => escalate({h})"));
            o.line(ind, "}");
        }
    }
}

fn render_use(o: &mut Out, ind: usize, u: &Use, m: &str, p: &str) {
    match u {
        Use::Credit => o.line(ind, &format!("w.credit({m})")),
        Use::SplitLit(_) | Use::SplitNet => {
            let part = match u {
                Use::SplitLit(n) => format!("{n} XAF"),
                _ => "net".to_owned(),
            };
            o.line(ind, &format!("let (a{p}, b{p}) = split({m}, [{part}])"));
            o.line(ind, &format!("w.credit(a{p})"));
            o.line(ind, &format!("fees.credit(b{p})"));
        }
        Use::SplitFn => o.line(ind, &format!("take_fee({m}, net, w)")),
        Use::HoldFunds(unknown) => {
            let h = format!("o{p}");
            o.line(
                ind,
                &format!("let {h} = pool.hold_funds({m}, expires = 2m)"),
            );
            o.line(
                ind,
                &format!("match Switch::transfer({h}, to, key.derive(\"ko{p}\")) {{"),
            );
            o.line(ind + 1, &format!("Committed(ro{p}) => {h}.post(ro{p})"));
            o.line(ind + 1, &format!("Aborted(ao{p}) => {h}.void(ao{p})"));
            let post = |o: &mut Out, i: usize, r: &str| o.line(i, &format!("{h}.post({r})"));
            render_unknown(
                o,
                ind + 1,
                unknown,
                &h,
                &format!("qo{p}"),
                &format!("o{p}"),
                &post,
            );
            o.line(ind, "}");
        }
    }
}

/// A reservation of `amount` from `w` as `h`, `ok` in its `Ok` arm.
fn reserve(
    o: &mut Out,
    ind: usize,
    amount: &str,
    expires: &str,
    h: &str,
    p: &str,
    ok: &dyn Fn(&mut Out, usize),
) {
    o.line(
        ind,
        &format!("match w.reserve({amount}, expires = {expires}) {{"),
    );
    o.line(ind + 1, &format!("Ok({h}) => {{"));
    ok(o, ind + 2);
    o.line(ind + 1, "}");
    o.line(ind + 1, &format!("Err(_) => sms(to, \"no funds {p}\")"));
    o.line(ind, "}");
}

fn render(o: &mut Out, ind: usize, s: &Snip, p: &str) {
    match s {
        Snip::Send {
            amt,
            expires,
            unknown,
            then,
            sms,
        } => {
            let h = format!("h{p}");
            reserve(o, ind, &format!("{amt} XAF"), expires, &h, p, &|o, i| {
                o.line(
                    i,
                    &format!("match Switch::transfer({h}, to, key.derive(\"k{p}\")) {{"),
                );
                o.line(i + 1, &format!("Committed(r{p}) => {{"));
                o.line(i + 2, &format!("{h}.post(r{p})"));
                if *sms {
                    o.line(i + 2, &format!("sms(to, \"sent {p}\")"));
                }
                for (n, t) in then.iter().enumerate() {
                    render(o, i + 2, t, &format!("{p}_{n}"));
                }
                o.line(i + 1, "}");
                o.line(i + 1, &format!("Aborted(a{p}) => {h}.void(a{p})"));
                let post = |o: &mut Out, j: usize, r: &str| o.line(j, &format!("{h}.post({r})"));
                render_unknown(o, i + 1, unknown, &h, &format!("q{p}"), p, &post);
                o.line(i, "}");
            });
        }
        Snip::Durable { amt } => {
            let h = format!("hd{p}");
            reserve(o, ind, &format!("{amt} XAF"), "2m", &h, p, &|o, i| {
                o.line(i, &format!("send_d({h}, to, key.derive(\"kd{p}\"))"));
            });
        }
        Snip::Capture { amt, then } => {
            let h = format!("hc{p}");
            reserve(o, ind, &format!("{amt} XAF"), "2m", &h, p, &|o, i| {
                o.line(i, &format!("let mc{p} = {h}.capture()"));
                render_use(o, i, then, &format!("mc{p}"), p);
            });
        }
        Snip::Collect { amt, unknown, then } => {
            let c = format!("c{p}");
            o.line(
                ind,
                &format!("let {c} = Momo::expect({amt} XAF, expires = 2m)"),
            );
            o.line(
                ind,
                &format!("match Momo::debit({c}, to, key.derive(\"kc{p}\")) {{"),
            );
            o.line(ind + 1, &format!("Committed(rc{p}) => {{"));
            o.line(ind + 2, &format!("let mm{p} = {c}.post(rc{p})"));
            render_use(o, ind + 2, then, &format!("mm{p}"), &format!("{p}m"));
            o.line(ind + 1, "}");
            o.line(ind + 1, &format!("Aborted(ac{p}) => {c}.void(ac{p})"));
            let take = |o: &mut Out, j: usize, r: &str| {
                o.line(j, &format!("let mu{p} = {c}.post({r})"));
                render_use(o, j, then, &format!("mu{p}"), &format!("{p}u"));
            };
            render_unknown(
                o,
                ind + 1,
                unknown,
                &c,
                &format!("qc{p}"),
                &format!("c{p}"),
                &take,
            );
            o.line(ind, "}");
        }
        Snip::Convert { cents, then } => {
            let usd = format!("{}.{:02} USD", cents / 100, cents % 100);
            o.line(
                ind,
                "match fx::quote(USD, XAF, valid = 60s, max = 10.00 USD) {",
            );
            o.line(
                ind + 1,
                &format!("Ok(fq{p}) => match u.reserve({usd}, expires = 5m) {{"),
            );
            o.line(
                ind + 2,
                &format!("Ok(fs{p}) => match convert(fs{p}.capture(), fq{p}, round = down) {{"),
            );
            o.line(ind + 3, &format!("Ok((fx{p}, fd{p})) => {{"));
            render_use(o, ind + 4, then, &format!("fx{p}"), &format!("{p}x"));
            o.line(ind + 4, &format!("dust.credit(fd{p})"));
            o.line(ind + 3, "}");
            o.line(ind + 3, &format!("Err((fw{p}, fb{p})) => u.credit(fb{p})"));
            o.line(ind + 2, "}");
            o.line(ind + 2, &format!("Err(_) => sms(to, \"no usd {p}\")"));
            o.line(ind + 1, "}");
            o.line(ind + 1, &format!("Err(fe{p}) => sms(to, \"no quote {p}\")"));
            o.line(ind, "}");
        }
        Snip::Fan { total, durable } => {
            let h = format!("hf{p}");
            reserve(o, ind, &format!("{total} XAF"), "2h", &h, p, &|o, i| {
                o.line(
                    i,
                    &format!("for (e{p}, part{p}) in {h}.split_by(staff, x -> x.gross) {{"),
                );
                if *durable {
                    o.line(
                        i + 1,
                        &format!("send_d(part{p}, e{p}.msisdn, key.derive(\"kf{p}\").derive(part{p}.id))"),
                    );
                } else {
                    o.line(i + 1, &format!("w.credit(part{p}.capture())"));
                }
                o.line(i, "}");
            });
        }
        Snip::Sms => o.line(ind, &format!("sms(to, \"hello {p}\")")),
    }
}

impl Case {
    fn source(&self) -> String {
        let mut o = Out { lines: Vec::new() };
        for (i, s) in self.body.iter().enumerate() {
            render(&mut o, 1, s, &i.to_string());
        }
        let within = self
            .within
            .map_or(String::new(), |d| format!(" within {d}"));
        let prelude = self.momo_rail.bind(PRELUDE);
        format!("{prelude}{FLOW}{within} {{\n{}\n}}\n", o.lines.join("\n"))
    }

    /// The header a regression file starts with: its arguments and faults.
    fn header(&self) -> String {
        let list = |fs: &[Fault]| fs.iter().map(Fault::show).collect::<Vec<_>>().join(", ");
        let gross: Vec<String> = self.gross.iter().map(u32::to_string).collect();
        let mut h = String::new();
        let _ = writeln!(h, "// wallet: {}", self.wallet);
        let _ = writeln!(h, "// usd: {}", self.usd);
        let _ = writeln!(h, "// net: {}", self.net);
        let _ = writeln!(h, "// gross: {}", gross.join(", "));
        let _ = writeln!(h, "// Switch: {}", list(&self.switch));
        let _ = writeln!(h, "// Momo: {}", list(&self.momo));
        let _ = writeln!(h, "// process: {}", list(&self.process));
        let _ = writeln!(h, "// resolve: {:?}", self.resolve);
        h
    }
}

impl Fault {
    fn show(&self) -> String {
        match &self.1 {
            None => self.0.to_owned(),
            Some(Arg::Ms(n)) => format!("{}({n})", self.0),
            Some(Arg::Xaf(n)) => format!("{}({n} XAF)", self.0),
            Some(Arg::Kind(k)) => format!("{}({k})", self.0),
        }
    }

    fn value(&self) -> Option<Value> {
        self.1.as_ref().map(|a| match a {
            Arg::Ms(n) => Value::Int(*n),
            Arg::Xaf(n) => Value::Amount(Amount::of(*n, "XAF", 0).unwrap()),
            Arg::Kind(k) => Value::Str((*k).to_owned()),
        })
    }
}

// --- running ------------------------------------------------------------------------------------

/// Verified IR of `source` and its adapters (the built-ins and [`soundness_cb::ADAPTERS`]), `Ok(None)`
/// if the checker rejects it, `Err` if a later phase fails.
fn compile(source: &str) -> Result<Option<(nolos_ir::Module, nolos_rails::Rails)>, String> {
    let mut sources = SourceMap::new();
    let file = sources
        .add("gen.nolos".to_owned(), source.to_owned())
        .unwrap();
    let inputs = [SourceModule {
        path: "gen".into(),
        file,
    }];
    let toml = sources
        .add("nolos.toml".to_owned(), soundness_cb::ADAPTERS.to_owned())
        .unwrap();
    let mut config =
        nolos_driver::Config::parse(toml, soundness_cb::ADAPTERS).map_err(|d| d.message)?;
    nolos_driver::read_adapters(
        &mut config,
        &root().join("tests/packages"),
        &mut sources,
        &|p| fs::read_to_string(p),
    );
    let currencies = CurrencyTable::iso();
    let Ok(checked) =
        nolos_driver::check_with_adapters(&sources, &inputs, Some(&config), &currencies)
    else {
        return Ok(None);
    };
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        return Ok(None);
    }
    let ir = nolos_driver::lower_ir(&checked, &currencies)
        .map_err(|e| format!("a checked program does not lower: {e}"))?;
    nolos_driver::verify_ir(&ir).map_err(|e| format!("lowered IR does not verify: {e}"))?;
    Ok(Some((ir, checked.package.rails.clone())))
}

fn program(module: nolos_ir::Module, rails: nolos_rails::Rails) -> Program {
    let mut p = Program::new(module);
    p.rails = rails;
    for (name, id, c) in [
        ("gen::fees", "fees", "XAF"),
        ("gen::pool", "pool", "XAF"),
        ("gen::dust", "dust", "USD"),
    ] {
        p.accounts.insert(name.into(), (id.into(), c.into()));
    }
    p.rates
        .insert(("USD".into(), "XAF".into()), Decimal::parse("600").unwrap());
    p.step_limit = Some(STEP_LIMIT);
    p
}

fn faults(fs: &[Fault]) -> FaultSet {
    let mut set = FaultSet::default();
    for f in fs {
        let args: Vec<Value> = f.value().into_iter().collect();
        set.add(f.0, &args).unwrap();
    }
    set
}

/// The owned-list check's comparisons over the whole run, by compare point (ADR-0060): each
/// point must have run, or the property passed without checking it.
static CHECKED: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());

/// Runs on a non-final `Momo` binding (ADR-0064) whose rail a request reached: the property must
/// have run some, or A1′ passed without being exercised.
static NON_FINAL_REACHED: Mutex<usize> = Mutex::new(0);

/// Runs whose runtime journaled and escalated a rail contradiction (P1.4, ADR-0065): the property
/// must have run some, or `contradiction escalated` passed without being exercised.
static CONTRADICTIONS: Mutex<usize> = Mutex::new(0);

fn count(w: &World, only: Option<&str>) {
    let mut all = CHECKED.lock().unwrap();
    for (point, n) in &w.witness.checked {
        if only.map_or(true, |o| o == *point) {
            *all.entry(*point).or_default() += n;
        }
    }
}

/// Runs `case` (whose source is `source`): `Ok(false)` if the checker rejects it, `Ok(true)`
/// if it holds, `Err` with what broke.
fn run(case: &Case, source: &str) -> Result<bool, String> {
    let Some((module, rails)) = compile(source)? else {
        return Ok(false);
    };
    let p = program(module, rails);
    let gross = case.gross.clone();
    let (wallet, usd, net) = (case.wallet, case.usd, case.net);
    let prepare = move |w: &mut World| -> Result<Vec<Value>, SimError> {
        let xaf = |n: u32| Amount::of(i128::from(n), "XAF", 0);
        let wv = w.ledger.open_wallet("w", &[xaf(wallet)?])?;
        let uv = w
            .ledger
            .open_wallet("u", &[Amount::of(i128::from(usd), "USD", 2)?])?;
        w.ledger.fund_desk(&xaf(10_000_000)?)?;
        let staff = gross
            .iter()
            .enumerate()
            .map(|(i, g)| {
                Ok(Value::Record(
                    "Payee".into(),
                    vec![
                        ("msisdn".into(), Value::Str(format!("+23767000030{i}"))),
                        ("gross".into(), Value::Amount(xaf(*g)?)),
                    ],
                ))
            })
            .collect::<Result<Vec<_>, SimError>>()?;
        Ok(vec![
            wv,
            uv,
            Value::Str(CUSTOMER.into()),
            Value::Amount(xaf(net)?),
            Value::List(staff),
            Value::Str("k-gen".into()),
        ])
    };
    let mut by_binding = BTreeMap::new();
    by_binding.insert(SWITCH.to_owned(), faults(&case.switch));
    by_binding.insert(MOMO.to_owned(), faults(&case.momo));
    let r = run_case(
        &p,
        "gen::gen",
        &prepare,
        &by_binding,
        &faults(&case.process),
    );
    verdict(case, &r)?;
    if let Some(w) = r.world.as_deref() {
        count(w, None);
        soundness_cb::check(w, &case.momo)?;
        if w.rails.abort_final_after(MOMO).is_some() && w.rails.posts.iter().any(|(b, _)| b == MOMO)
        {
            *NON_FINAL_REACHED.lock().unwrap() += 1;
        }
        if w.journal.iter().any(|e| e.kind == "rail_contradiction") {
            *CONTRADICTIONS.lock().unwrap() += 1;
        }
    }
    let Some(threshold) = case.resolve else {
        return Ok(true);
    };
    // Q-R4: the run's escalations resolved, then every invariant again, and no orphan.
    let mut w = r.world.as_deref().ok_or("the run left no world")?.clone();
    w.ledger
        .second_approver_above
        .insert("XAF".into(), i128::from(threshold));
    resolve_all(&mut w, &p).map_err(|e| format!("resolution did not end: {e}"))?;
    count(&w, Some("resolution"));
    let mut violations = after(&w);
    violations.extend(unresolved(&w));
    let resolved = TestRun {
        name: r.name.clone(),
        fault: r.fault.clone(),
        result: Ok(()),
        violations,
        world: Some(Box::new(w)),
        effects: r.effects,
    };
    verdict(case, &resolved)
        .map(|()| true)
        .map_err(|e| format!("after resolution: {e}"))
}

/// ADR-0049 decisions 1 and 3: the run ended, and broke nothing; with
/// `late_success_after_abort` on a binding a request reached, the rail broke A1 and nothing else
/// broke. Where that contradicted a final answer, the runtime journaled and escalated it once:
/// `after` reports `contradiction escalated` otherwise (P1.4, ADR-0065).
fn verdict(case: &Case, r: &TestRun) -> Result<(), String> {
    if let Err(e) = &r.result {
        return Err(format!("the run did not end: {e}"));
    }
    let world = r.world.as_deref().ok_or("the run left no world")?;
    // A rail undoing its failure breaks A1, or A1′ when it does so `abort_final_after` or more
    // after the failure (ADR-0064); within that time it is allowed.
    let lsaa = |fs: &[Fault], b: &str| {
        fs.iter().any(|f| {
            f.0 == "late_success_after_abort"
                && match (world.rails.abort_final_after(b), &f.1) {
                    (Some(d), Some(Arg::Ms(after))) => *after >= d,
                    _ => true,
                }
        })
    };
    let reached = |b: &str| world.rails.posts.iter().any(|(pb, _)| pb == b);
    let a1_due = (lsaa(&case.switch, SWITCH) && reached(SWITCH))
        || (lsaa(&case.momo, MOMO) && reached(MOMO));
    let (a1, others): (Vec<_>, Vec<_>) = r
        .violations
        .iter()
        .partition(|v| v.invariant == "rail honesty (A1)");
    if !others.is_empty() {
        let lines: Vec<String> = others
            .iter()
            .map(|v| format!("{}: {}", v.invariant, v.detail))
            .collect();
        return Err(lines.join("\n"));
    }
    match (a1_due, a1.is_empty()) {
        (true, true) => Err(
            "late_success_after_abort reached a rail, and no A1 contradiction was reported".into(),
        ),
        (false, false) => Err(format!(
            "an A1 contradiction with no late_success_after_abort due: {a1:?}"
        )),
        _ => Ok(()),
    }
}

fn env_u64(name: &str) -> Option<u64> {
    let v = std::env::var(name).ok()?;
    let v = v.trim();
    match v.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => v.parse().ok(),
    }
}

/// Random well-typed flows × random faults (ADR-0049).
#[test]
fn random_well_typed_flows_hold_every_invariant_under_random_faults() {
    let cases = env_u64("PROPTEST_CASES").map_or(64, |n| u32::try_from(n).unwrap());
    let seed = env_u64("NOLOS_SOUNDNESS_SEED").unwrap_or(SEED);
    println!("soundness: {cases} cases, seed {seed:#x}");
    let config = Config {
        cases,
        max_global_rejects: cases.saturating_mul(2),
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner = TestRunner::new(config);
    let (tried, discarded) = (Cell::new(0u64), Cell::new(0u64));
    // ADR-0059: Nightly's `force_failure` input fails the first case through the usual path, so
    // its alert (seed, invariant, shrunk case) can be checked on GitHub. Only "1" turns it on.
    let forced = std::env::var("NOLOS_SOUNDNESS_FORCE_FAILURE").is_ok_and(|v| v == "1");
    let outcome = runner.run(&case(), |case| {
        let source = case.source();
        tried.set(tried.get() + 1);
        let result = if forced {
            Err("synthetic (force_failure): Nightly alerting check, no invariant was broken".into())
        } else {
            run(&case, &source)
        };
        match result {
            Ok(true) => Ok(()),
            Ok(false) => {
                discarded.set(discarded.get() + 1);
                Err(TestCaseError::reject("the checker rejects it"))
            }
            Err(why) => Err(TestCaseError::fail(format!(
                "{why}\n--- case (seed {seed:#x}) ---\n{}{source}",
                case.header()
            ))),
        }
    });
    let (t, d) = (tried.get(), discarded.get());
    println!(
        "soundness: {t} recipes tried, {d} discarded by the checker ({}%)",
        d * 100 / t.max(1)
    );
    if let Err(e) = outcome {
        panic!("soundness (seed {seed:#x}): {e}");
    }
    assert!(d * 2 <= t, "the discard rate is above 50%: {d} of {t}");
    let checked = CHECKED.lock().unwrap().clone();
    println!("soundness: owned-list comparisons by compare point (ADR-0060): {checked:?}");
    for point in ["commit", "recovery", "end", "resolution"] {
        assert!(
            checked.get(point).copied().unwrap_or(0) > 0,
            "the owned-list check never ran at `{point}`: {checked:?}"
        );
    }
    let non_final = *NON_FINAL_REACHED.lock().unwrap();
    println!("soundness: {non_final} runs reached a non-final Momo binding (ADR-0064)");
    assert!(non_final > 0, "no run reached a non-final Momo binding");
    let contradictions = *CONTRADICTIONS.lock().unwrap();
    println!("soundness: {contradictions} runs journaled and escalated a rail contradiction");
    assert!(contradictions > 0, "no run escalated a rail contradiction");
    // Every kind of callback once the run is large enough to draw each (ADR-0070).
    if let Err(e) = soundness_cb::report(cases >= 1_000) {
        panic!("{e}");
    }
}

// --- regressions --------------------------------------------------------------------------------

/// A fault list as a header writes it: `timeout, late_success(45000), excess_deposit(10 XAF)`.
fn parse_faults(text: &str) -> Vec<Fault> {
    text.split(", ")
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            let t = t.trim();
            let (name, arg) = match t.split_once('(') {
                Some((n, rest)) => {
                    let a = rest.trim_end_matches(')');
                    let arg = match (a.strip_suffix(" XAF"), a.parse()) {
                        (Some(x), _) => Arg::Xaf(x.parse().unwrap()),
                        (None, Ok(n)) => Arg::Ms(n),
                        (None, Err(_)) => Arg::Kind(
                            nolos_sim::faults::Forgery::ALL
                                .into_iter()
                                .map(nolos_sim::faults::Forgery::name)
                                .find(|k| *k == a)
                                .unwrap_or_else(|| panic!("no kind `{a}`")),
                        ),
                    };
                    (n, Some(arg))
                }
                None => (t, None),
            };
            let name = nolos_sim::faults::ALL
                .iter()
                .find(|f| **f == name)
                .unwrap_or_else(|| panic!("no fault `{name}`"));
            Fault(name, arg)
        })
        .collect()
}

/// Every committed case in `tests/soundness/`: its header's arguments and faults, its source.
#[test]
fn regressions_hold() {
    let dir = root().join("tests/soundness");
    let (mut n, mut failed) = (0, Vec::new());
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "nolos") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        let field = |k: &str| {
            source
                .lines()
                .find_map(|l| {
                    l.strip_prefix(&format!("// {k}: "))
                        .or_else(|| (l == format!("// {k}:")).then_some(""))
                })
                .unwrap_or_else(|| panic!("{}: no `// {k}:` line", path.display()))
                .to_owned()
        };
        let num = |k: &str| field(k).parse::<u32>().unwrap();
        let case = Case {
            body: Vec::new(),
            within: None,
            wallet: num("wallet"),
            usd: num("usd"),
            net: num("net"),
            gross: field("gross")
                .split(", ")
                .map(|g| g.parse().unwrap())
                .collect(),
            switch: parse_faults(&field("Switch")),
            momo: parse_faults(&field("Momo")),
            // The source says which adapter `Momo` runs.
            momo_rail: MomoRail::Builtin,
            process: parse_faults(&field("process")),
            // Cases older than ADR-0058 have no `// resolve:` line: they are resolved too.
            resolve: source
                .lines()
                .find_map(|l| l.strip_prefix("// resolve: "))
                .map_or(Some(1_000), |r| {
                    r.strip_prefix("Some(")
                        .and_then(|n| n.strip_suffix(')'))
                        .map(|n| n.parse().unwrap())
                }),
        };
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match run(&case, &source) {
            Ok(true) => {}
            Ok(false) => failed.push(format!("{name}: the checker rejects it")),
            Err(why) => failed.push(format!("{name}: {why}")),
        }
        n += 1;
    }
    assert!(n > 0, "no regression cases in {}", dir.display());
    assert!(
        failed.is_empty(),
        "{} of {n} regressions fail:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
