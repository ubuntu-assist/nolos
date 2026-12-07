//! The simulator on the example and codegen programs (ADR-0046 decision 7): each runs with no
//! faults and with `crash_after(n)` at every effect, and every invariant holds. One sabotaged
//! case per invariant shows that each check can fail (decision 8).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use nolos_ir::Module;
use nolos_sim::check::{after, deadlines, equivalent, Violation};
use nolos_sim::faults::{Answer, FaultSet};
use nolos_sim::rails::Fate;
use nolos_sim::world::World;
use nolos_sim::{Program, Sabotage, Sim, SimError, Value};

mod common;
use common::*;

type Setup = fn(&mut World) -> Vec<Value>;

/// One scenario: a flow of a program, its inputs, and what its rails do.
struct Case {
    name: &'static str,
    module: fn() -> Module,
    flow: &'static str,
    setup: Setup,
    script: &'static [(usize, ScriptFate)],
}

/// A `Fate` that can live in a `static`.
#[derive(Clone, Copy)]
enum ScriptFate {
    LateCommit,
    LateAbort,
}

impl ScriptFate {
    fn fate(self) -> Fate {
        match self {
            ScriptFate::LateCommit => Fate::Later(Box::new(Fate::Commit)),
            ScriptFate::LateAbort => Fate::Later(Box::new(Fate::Abort("declined".into()))),
        }
    }
}

/// A `Customer` with an empty wallet in our ledger (ADR-0067).
fn customer(w: &mut World, msisdn: &str) -> Value {
    let wallet = w.ledger.open_wallet("customer", &[]).unwrap();
    rec("Customer", &[("msisdn", s(msisdn)), ("wallet", wallet)])
}

fn p2p_setup(w: &mut World) -> Vec<Value> {
    let alice = w
        .ledger
        .open_wallet("alice", &[amt(10_000, "XAF", 0)])
        .unwrap();
    vec![alice, s("+237670000001"), xaf(3_000), s("k-p2p")]
}

fn cash_out_setup(w: &mut World) -> Vec<Value> {
    let float = w.ledger.open_wallet("agent", &[]).unwrap();
    vec![
        customer(w, "+237670000002"),
        rec("Agent", &[("msisdn", s("+237670000003")), ("float", float)]),
        xaf(5_000),
        s("k-cash"),
    ]
}

/// `PayMerchant`'s `execute` step body (ADR-0052): the session's names, the directory's merchant.
fn execute_setup(w: &mut World) -> Vec<Value> {
    let shop = w.ledger.open_wallet("shop", &[]).unwrap();
    w.fixtures.insert(
        "test_merchant".into(),
        rec(
            "Merchant",
            &[
                ("msisdn", s("+237670000005")),
                ("wallet", shop),
                ("name", s("Shop")),
            ],
        ),
    );
    vec![
        customer(w, "+237670000004"),
        s("k-ussd"),
        s("M1"),
        xaf(10_000),
        s("1234"),
    ]
}

/// `ShopHours`'s `tell` step body: the session's names only.
fn tell_setup(w: &mut World) -> Vec<Value> {
    vec![customer(w, "+237670000004"), s("k-hours"), s("M1")]
}

fn sessions() -> Module {
    codegen("sessions")
}

fn merchant_setup(w: &mut World) -> Vec<Value> {
    let shop = w.ledger.open_wallet("shop", &[]).unwrap();
    vec![
        customer(w, "+237670000004"),
        rec(
            "Merchant",
            &[
                ("msisdn", s("+237670000005")),
                ("wallet", shop),
                ("name", s("Shop")),
            ],
        ),
        xaf(10_000),
        s("k-pay"),
    ]
}

fn remittance_setup(w: &mut World) -> Vec<Value> {
    let wallet = w
        .ledger
        .open_wallet("sender", &[amt(1_000_000, "USD", 2)])
        .unwrap();
    w.ledger.fund_desk(&amt(10_000_000, "XAF", 0)).unwrap();
    vec![
        rec(
            "Sender",
            &[("msisdn", s("+237670000006")), ("wallet", wallet)],
        ),
        s("+237670000007"),
        Value::Amount(amt(2_550, "USD", 2)),
        s("k-remit"),
    ]
}

fn payroll_setup(w: &mut World) -> Vec<Value> {
    let company = w
        .ledger
        .open_wallet("company", &[amt(100_000, "XAF", 0)])
        .unwrap();
    let staff = Value::List(vec![
        rec(
            "Employee",
            &[
                ("id", s("e1")),
                ("msisdn", s("+237670000008")),
                ("salary", xaf(20_000)),
            ],
        ),
        rec(
            "Employee",
            &[
                ("id", s("e2")),
                ("msisdn", s("+237670000009")),
                ("salary", xaf(30_000)),
            ],
        ),
    ]);
    vec![company, staff, s("k-payroll")]
}

fn wallet_setup(w: &mut World) -> Vec<Value> {
    let wallet = w.ledger.open_wallet("w", &[amt(10_000, "XAF", 0)]).unwrap();
    vec![wallet, s("+237670000010"), xaf(3_000), s("k-w")]
}

fn collect_setup(w: &mut World) -> Vec<Value> {
    let shop = w.ledger.open_wallet("shop", &[]).unwrap();
    vec![s("+237670000011"), shop, xaf(2_000), s("k-collect")]
}

/// `split_failure::charge`: `net` 2 000 of 1 000 captured does not fit.
fn charge_setup(w: &mut World) -> Vec<Value> {
    let wallet = w.ledger.open_wallet("w", &[amt(10_000, "XAF", 0)]).unwrap();
    vec![
        wallet,
        s("+237670000010"),
        xaf(1_000),
        xaf(2_000),
        s("k-charge"),
    ]
}

/// `split_failure::late`: the arm's split does not fit.
fn late_setup(w: &mut World) -> Vec<Value> {
    let wallet = w.ledger.open_wallet("w", &[]).unwrap();
    vec![
        wallet,
        s("+237670000011"),
        xaf(1_000),
        xaf(2_000),
        s("k-late"),
    ]
}

fn payees(gross: &[i128], net: &[i128]) -> Value {
    Value::List(
        gross
            .iter()
            .zip(net)
            .enumerate()
            .map(|(i, (g, n))| {
                rec(
                    "Payee",
                    &[
                        ("msisdn", s(&format!("+23767000002{i}"))),
                        ("gross", xaf(*g)),
                        ("net", xaf(*n)),
                    ],
                )
            })
            .collect(),
    )
}

/// `split_failure::fan`: the second payee's `net` is more than its part.
fn fan_setup(w: &mut World) -> Vec<Value> {
    let wallet = w.ledger.open_wallet("w", &[amt(10_000, "XAF", 0)]).unwrap();
    let staff = payees(&[1_000, 500, 700], &[900, 600, 600]);
    vec![wallet, staff, xaf(2_200), s("k-fan")]
}

/// `split_failure::fan`: the parts add up to 2 200, not 2 100.
fn fan_by_setup(w: &mut World) -> Vec<Value> {
    let wallet = w.ledger.open_wallet("w", &[amt(10_000, "XAF", 0)]).unwrap();
    let staff = payees(&[1_000, 500, 700], &[900, 400, 600]);
    vec![wallet, staff, xaf(2_100), s("k-fan")]
}

fn split_failure() -> Module {
    codegen("split_failure")
}

fn durable() -> Module {
    codegen("durable")
}
fn arms() -> Module {
    codegen("arms")
}
fn aggregator() -> Module {
    codegen("aggregator")
}

const CASES: &[Case] = &[
    Case {
        name: "p2p",
        module: examples,
        flow: "p2p::p2p",
        setup: p2p_setup,
        script: &[],
    },
    Case {
        name: "p2p, late success",
        module: examples,
        flow: "p2p::p2p",
        setup: p2p_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "cash_out",
        module: examples,
        flow: "cash_out::cash_out",
        setup: cash_out_setup,
        script: &[],
    },
    Case {
        name: "merchant_pay",
        module: examples,
        flow: "merchant_pay::pay",
        setup: merchant_setup,
        script: &[],
    },
    Case {
        name: "merchant_pay, late success",
        module: examples,
        flow: "merchant_pay::pay",
        setup: merchant_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "merchant_pay session step",
        module: examples,
        flow: "merchant_pay::PayMerchant$execute",
        setup: execute_setup,
        script: &[],
    },
    Case {
        name: "merchant_pay session step, late success",
        module: examples,
        flow: "merchant_pay::PayMerchant$execute",
        setup: execute_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "shop hours session step",
        module: sessions,
        flow: "sessions::ShopHours$tell",
        setup: tell_setup,
        script: &[],
    },
    Case {
        name: "remittance",
        module: examples,
        flow: "remittance::remit",
        setup: remittance_setup,
        script: &[],
    },
    Case {
        name: "payroll",
        module: examples,
        flow: "payroll::payroll",
        setup: payroll_setup,
        script: &[],
    },
    Case {
        name: "durable",
        module: durable,
        flow: "durable::pay",
        setup: wallet_setup,
        script: &[],
    },
    Case {
        name: "durable, late success",
        module: durable,
        flow: "durable::pay",
        setup: wallet_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "arms, committed arm",
        module: arms,
        flow: "arms::pay",
        setup: wallet_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "arms, aborted arm",
        module: arms,
        flow: "arms::pay",
        setup: wallet_setup,
        script: &[(1, ScriptFate::LateAbort)],
    },
    Case {
        name: "aggregator send",
        module: aggregator,
        flow: "aggregator::send",
        setup: wallet_setup,
        script: &[],
    },
    Case {
        name: "aggregator collect",
        module: aggregator,
        flow: "aggregator::collect",
        setup: collect_setup,
        script: &[],
    },
    Case {
        name: "split failure in a frameless fn",
        module: split_failure,
        flow: "split_failure::charge",
        setup: charge_setup,
        script: &[],
    },
    Case {
        name: "split failure in a defer arm",
        module: split_failure,
        flow: "split_failure::late",
        setup: late_setup,
        script: &[(1, ScriptFate::LateCommit)],
    },
    Case {
        name: "split failure in a for over split_by parts",
        module: split_failure,
        flow: "split_failure::fan",
        setup: fan_setup,
        script: &[],
    },
    Case {
        name: "split_by whose parts do not add up",
        module: split_failure,
        flow: "split_failure::fan",
        setup: fan_by_setup,
        script: &[],
    },
];

/// What one scenario left.
struct Ran {
    world: World,
    result: Value,
    /// The first process's effects.
    trace: Vec<String>,
    /// Conservation violations found after commits.
    found: Vec<(usize, String)>,
}

/// Runs `case`; with `n`, the first process crashes after its n-th effect and another retries.
/// With `lose`, the rail loses that request (1-based) on the way; with `decide`, a "not yet"
/// answer to that request is its final one at once.
fn scenario(
    case: &Case,
    p: &Program,
    n: Option<usize>,
    lose: Option<usize>,
) -> Result<Ran, SimError> {
    scenario_with(case, p, n, lose, None)
}

fn scenario_with(
    case: &Case,
    p: &Program,
    n: Option<usize>,
    lose: Option<usize>,
    decide: Option<usize>,
) -> Result<Ran, SimError> {
    let mut sim = Sim::new(p)?;
    let args = (case.setup)(&mut sim.w);
    for (i, f) in case.script {
        sim.w.rails.script.insert(*i, f.fate());
    }
    if let Some(k) = lose {
        sim.w.rails.script.insert(k, Fate::Lose);
    }
    if let Some(k) = decide {
        if let Some(Fate::Later(f)) = sim.w.rails.script.get(&k).cloned() {
            sim.w.rails.script.insert(k, *f);
        }
    }
    sim.faults.n = n;
    let first = sim
        .invoke(case.flow, &args, "inv")
        .and_then(|v| sim.settle().map(|()| v));
    let trace = sim.faults.trace.clone();
    // A crash point past the run's last effect never fires: an error, never a silent pass.
    if let (Some(k), Ok(_)) = (n, &first) {
        return Err(SimError::Fault(format!(
            "crash_after({k}) did not apply: the run has {} effects",
            trace.len()
        )));
    }
    let result = match first {
        Err(SimError::Crash(_)) => {
            sim.restart();
            let v = sim.invoke(case.flow, &args, "inv")?;
            sim.settle()?;
            v
        }
        other => other?,
    };
    Ok(Ran {
        found: sim.found.clone(),
        world: sim.w,
        result,
        trace,
    })
}

fn violations(ran: &Ran) -> Vec<Violation> {
    let mut out: Vec<Violation> = ran
        .found
        .iter()
        .map(|(n, d)| Violation {
            invariant: "conservation",
            detail: format!("after effect {n}: {d}"),
        })
        .collect();
    out.extend(after(&ran.world));
    out
}

fn fail(case: &str, n: Option<usize>, v: &[Violation]) -> ! {
    let at = n.map_or("no fault".to_owned(), |n| format!("crash_after({n})"));
    let lines: Vec<String> = v
        .iter()
        .map(|v| format!("  {}: {}", v.invariant, v.detail))
        .collect();
    panic!("scenario `{case}`, {at}:\n{}", lines.join("\n"));
}

/// The per-flow crash sweep (`docs/10-testing.md` §1): for each case, `n` is the number of
/// effects of its run with no fault; `crash_after(k)` runs for every `k` in `1..=n` and must end
/// like the run without the crash, and `crash_after(n + 1)` must fail loudly. The table of flows,
/// `n`, crash points run and whether all passed is printed and kept in
/// `target/crash-sweeps/sim.md`.
#[test]
fn every_program_holds_every_invariant_with_no_fault_and_a_crash_at_every_effect() {
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for case in CASES {
        let p = program((case.module)(), Sabotage::default());
        let clean =
            scenario(case, &p, None, None).unwrap_or_else(|e| panic!("`{}`: {e}", case.name));
        let mut v = violations(&clean);
        // The deadline holds when no process fails (ADR-0051 decision D6).
        v.extend(deadlines(&p, &clean.world));
        if !v.is_empty() {
            fail(case.name, None, &v);
        }
        let n = clean.trace.len();
        assert!(n > 0, "`{}` has no effects", case.name);
        let mut errors = Vec::new();
        for k in 1..=n {
            let effect = &clean.trace[k - 1];
            // A crash after a write-ahead, before its request left: never resent, so it ends like
            // the run whose request was lost (ADR-0025 H1).
            let lost = effect == "commit:rail";
            let sent_before = clean.trace[..k - 1].iter().filter(|e| *e == "rail").count();
            // A crash once a request was sent: the retry learns its fate by lookup, so a "not yet"
            // answer is replaced by what the rail decided, as if it had answered that at once.
            let want = if lost {
                scenario(case, &p, None, Some(sent_before + 1))
            } else if effect == "rail" {
                scenario_with(case, &p, None, None, Some(sent_before + 1))
            } else {
                scenario(case, &p, None, None)
            };
            let got = scenario(case, &p, Some(k), None);
            let (want, got) = match (want, got) {
                (Ok(w), Ok(g)) => (w, g),
                (w, g) => {
                    errors.push(format!(
                        "crash_after({k}) ({effect}): {:?} / {:?}",
                        w.err(),
                        g.err()
                    ));
                    continue;
                }
            };
            let mut v = violations(&got);
            if let Some(e) = equivalent(&got.world, &want.world) {
                v.push(e);
            }
            if got.result.journal() != want.result.journal() {
                v.push(Violation {
                    invariant: "crash equivalence",
                    detail: format!("result {:?} instead of {:?}", got.result, want.result),
                });
            }
            for x in v {
                errors.push(format!(
                    "crash_after({k}) ({effect}): {}: {}",
                    x.invariant, x.detail
                ));
            }
        }
        // One past the last effect: no crash happens, and the harness says so.
        match scenario(case, &p, Some(n + 1), None) {
            Err(SimError::Fault(m)) if m.contains("did not apply") => {}
            other => errors.push(format!(
                "crash_after({}) should fail loudly, got {:?}",
                n + 1,
                other.map(|r| r.result)
            )),
        }
        rows.push(SweepRow {
            flow: case.name.to_owned(),
            effects: n,
            run: n + 1,
            passed: errors.is_empty(),
        });
        failures.extend(errors.into_iter().map(|e| format!("`{}`: {e}", case.name)));
    }
    record_sweep("sim", &rows);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A sabotaged run: the invariants it breaks.
fn broken(
    case: &Case,
    sabotage: Sabotage,
    n: Option<usize>,
    module: Option<Module>,
    misread: bool,
) -> (Vec<Violation>, Option<SimError>, Option<Ran>) {
    let p = program(module.unwrap_or_else(case.module), sabotage);
    let run = || -> Result<Ran, SimError> {
        let mut sim = Sim::new(&p)?;
        sim.w.rails.misread_aborts = misread;
        let args = (case.setup)(&mut sim.w);
        for (i, f) in case.script {
            sim.w.rails.script.insert(*i, f.fate());
        }
        sim.faults.n = n;
        let first = sim
            .invoke(case.flow, &args, "inv")
            .and_then(|v| sim.settle().map(|()| v));
        let trace = sim.faults.trace.clone();
        let result = match first {
            Err(SimError::Crash(_)) => {
                sim.restart();
                let v = sim.invoke(case.flow, &args, "inv")?;
                sim.settle()?;
                v
            }
            other => other?,
        };
        Ok(Ran {
            found: sim.found.clone(),
            world: sim.w,
            result,
            trace,
        })
    };
    match run() {
        Ok(ran) => (violations(&ran), None, Some(ran)),
        Err(e) => (Vec::new(), Some(e), None),
    }
}

fn case(name: &str) -> &'static Case {
    CASES.iter().find(|c| c.name == name).unwrap()
}

fn has(v: &[Violation], invariant: &str) -> bool {
    v.iter().any(|x| x.invariant == invariant)
}

#[test]
fn conservation_fails_when_credited_money_stays_live() {
    let (v, e, _) = broken(
        case("merchant_pay"),
        Sabotage {
            leak_on_credit: true,
            ..Sabotage::default()
        },
        None,
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    assert!(has(&v, "conservation"), "{v:?}");
}

#[test]
fn no_orphan_fails_when_the_scheduler_never_runs() {
    let (v, e, _) = broken(
        case("p2p, late success"),
        Sabotage {
            ignore_defers: true,
            ..Sabotage::default()
        },
        None,
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    assert!(has(&v, "no orphan"), "{v:?}");
}

#[test]
fn totality_fails_on_a_variant_with_no_arm() {
    // p2p without its `Unknown` arm, and a rail that loses the request.
    let mut m = examples();
    let f = m
        .functions
        .iter_mut()
        .find(|f| f.name == "p2p::p2p$s" || f.name == "p2p::p2p")
        .unwrap();
    for b in &mut f.blocks {
        if let nolos_ir::Term::Switch {
            kind: nolos_ir::SwitchKind::Outcome,
            arms,
            ..
        } = &mut b.term
        {
            arms.retain(|(a, _)| a != "unknown");
        }
    }
    let c = case("p2p");
    let p = program(m, Sabotage::default());
    let mut sim = Sim::new(&p).unwrap();
    let args = (c.setup)(&mut sim.w);
    sim.w.rails.script.insert(1, Fate::Lose);
    match sim.invoke(c.flow, &args, "inv") {
        Err(SimError::Totality(why)) => assert!(why.contains("unknown"), "{why}"),
        other => panic!("expected a totality violation, got {other:?}"),
    }
}

#[test]
fn agreement_fails_when_an_abort_is_read_as_a_commit() {
    let c = Case {
        name: "p2p, aborted",
        module: examples,
        flow: "p2p::p2p",
        setup: p2p_setup,
        script: &[],
    };
    let p = program(examples(), Sabotage::default());
    let mut sim = Sim::new(&p).unwrap();
    sim.w.rails.misread_aborts = true;
    let args = (c.setup)(&mut sim.w);
    sim.w.rails.script.insert(1, Fate::Abort("declined".into()));
    sim.invoke(c.flow, &args, "inv").unwrap();
    sim.settle().unwrap();
    let v = after(&sim.w);
    assert!(has(&v, "agreement"), "{v:?}");
    let _ = broken;
}

#[test]
fn crash_equivalence_fails_when_a_resume_loses_a_journal_entry() {
    let c = case("p2p");
    let want = scenario(c, &program(examples(), Sabotage::default()), None, None).unwrap();
    // A crash once the request was sent: the resume asks the rail, and loses its first entry.
    let (_, e, got) = broken(
        c,
        Sabotage {
            resume_skips_journal: true,
            ..Sabotage::default()
        },
        Some(2),
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    let got = got.unwrap();
    let v = equivalent(&got.world, &want.world);
    assert!(
        v.as_ref()
            .is_some_and(|v| v.invariant == "crash equivalence"),
        "{v:?}"
    );
}

#[test]
fn request_twice_fails_when_a_resume_resends() {
    // A crash once the request was sent: a resume that resends instead of looking up.
    let (v, e, _) = broken(
        case("p2p"),
        Sabotage {
            resend_on_resume: true,
            ..Sabotage::default()
        },
        Some(2),
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    assert!(has(&v, "request twice"), "{v:?}");
}

#[test]
fn segment_twice_fails_when_a_resume_starts_again() {
    let (v, e, _) = broken(
        case("p2p"),
        Sabotage {
            retry_from_start: true,
            ..Sabotage::default()
        },
        Some(2),
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    assert!(has(&v, "segment twice"), "{v:?}");
}

#[test]
fn sms_twice_fails_when_the_outbox_sends_twice() {
    let (v, e, _) = broken(
        case("merchant_pay"),
        Sabotage {
            flush_twice: true,
            ..Sabotage::default()
        },
        None,
        None,
        false,
    );
    assert!(e.is_none(), "{e:?}");
    assert!(has(&v, "sms twice"), "{v:?}");
}

#[test]
fn the_ledger_port_passes_the_conformance_cases() {
    // The cases of `runtime/ts/test/conformance.ts` that the simulator's ledger implements.
    use nolos_sim::ledger::{HoldState, Ledger};
    let mut l = Ledger::new();
    let alice = l
        .open_wallet("alice", &[amt(10_000, "XAF", 0), amt(5_000, "USD", 2)])
        .unwrap();
    // reserve: Ok, then Err with what is available.
    let Value::Enum(tag, p) = l.reserve(&alice, &amt(3_000, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    assert_eq!(tag, "Ok");
    let Value::Hold(h) = &p[0] else { panic!() };
    let Value::Enum(tag, _) = l.reserve(&alice, &amt(20_000, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    assert_eq!(tag, "Err");
    // write-ahead, then post with a receipt for this hold only.
    assert!(l.mark_pending(h, "mtn", "k1", 0).unwrap());
    let wrong = Value::Receipt {
        hold: "h999".into(),
        reference: "r".into(),
        amount: amt(3_000, "XAF", 0),
    };
    assert!(l.post(h, &wrong).is_err());
    let r = Value::Receipt {
        hold: h.id.clone(),
        reference: "r".into(),
        amount: amt(3_000, "XAF", 0),
    };
    l.post(h, &r).unwrap();
    assert_eq!(l.state(&h.id), Some(HoldState::Posted));
    assert_eq!(l.balance(&alice, "XAF").unwrap(), 7_000);
    // A key bound to another hold is reported, not bound again (ADR-0044 decision 5).
    let Value::Enum(_, p) = l.reserve(&alice, &amt(1, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    let Value::Hold(h2) = &p[0] else { panic!() };
    assert!(!l.mark_pending(h2, "mtn", "k1", 0).unwrap());
    l.void(
        h2,
        &Value::Abort {
            hold: h2.id.clone(),
            reason: "DuplicateKey".into(),
        },
    )
    .unwrap();
    // capture, split, credit: conserved, and Money is used once.
    let Value::Enum(_, p) = l.reserve(&alice, &amt(1_000, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    let Value::Hold(h3) = &p[0] else { panic!() };
    let m = l.capture(h3).unwrap();
    let (parts, rest) = l.split(&m, &[amt(300, "XAF", 0)]).unwrap().unwrap();
    assert!(l.credit(&alice, &m).is_err(), "money used twice");
    l.credit(&alice, &parts[0]).unwrap();
    l.credit(&alice, &rest).unwrap();
    assert!(l.live.is_empty());
    assert_eq!(l.balance(&alice, "XAF").unwrap(), 7_000);
    // A deposit splits between a collection and U(K).
    let Value::Hold(c) = l.expect("mtn", &amt(500, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    l.mark_pending(&c, "mtn", "k-dep", 0).unwrap();
    l.record_deposit("mtn", "dep-1", &amt(800, "XAF", 0), Some("k-dep"))
        .unwrap();
    l.record_deposit("mtn", "dep-1", &amt(800, "XAF", 0), Some("k-dep"))
        .unwrap();
    assert_eq!(l.collection_deposit(&c.id), Some((500, 500)));
    assert_eq!(l.unattributed.len(), 1);
    // ADR-0049: two open collections, deposits in reverse order, each to the one its key names.
    let Value::Hold(a) = l.expect("mtn", &amt(100, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    let Value::Hold(b) = l.expect("mtn", &amt(100, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    l.mark_pending(&a, "mtn", "k-a", 0).unwrap();
    l.mark_pending(&b, "mtn", "k-b", 0).unwrap();
    l.record_deposit("mtn", "dep-b", &amt(100, "XAF", 0), Some("k-b"))
        .unwrap();
    assert_eq!(l.collection_deposit(&a.id), Some((100, 0)));
    assert_eq!(l.collection_deposit(&b.id), Some((100, 100)));
    l.record_deposit("mtn", "dep-a", &amt(100, "XAF", 0), Some("k-a"))
        .unwrap();
    assert_eq!(l.collection_deposit(&a.id), Some((100, 100)));
    // No key, or a key naming no open collection: U(K), never a guess.
    l.record_deposit("mtn", "dep-x", &amt(100, "XAF", 0), None)
        .unwrap();
    l.record_deposit("mtn", "dep-y", &amt(100, "XAF", 0), Some("nobody"))
        .unwrap();
    assert_eq!(l.unattributed.len(), 3);
    // escalate Money into suspense.
    let Value::Enum(_, p) = l.reserve(&alice, &amt(10, "XAF", 0), 60_000).unwrap() else {
        panic!()
    };
    let Value::Hold(h4) = &p[0] else { panic!() };
    let m = l.capture(h4).unwrap();
    l.escalate(&m, None, "test").unwrap();
    assert_eq!(l.raw("suspense", "XAF"), 10);
    let total: i128 = l
        .balances()
        .filter(|((_, c), _)| c == "XAF")
        .map(|(_, b)| b)
        .sum();
    assert_eq!(total, 0, "double entry");
    let _ = Path::new("");
}

/// ADR-0048: each failed split stops its run, escalates what decision 1 names with
/// `split_failed`, journals one `split_failed` entry, and leaves a defer arm's row `stopped`.
#[test]
fn a_failed_split_stops_the_run_and_escalates_everything_it_owns() {
    let p = program(split_failure(), Sabotage::default());
    // Each case: its escalation kinds, sorted, and what went to suspense.
    let want: [(&str, &[&str], i128); 4] = [
        (
            "split failure in a frameless fn",
            &["hold", "suspense"],
            1_000,
        ),
        ("split failure in a defer arm", &["suspense"], 1_000),
        (
            "split failure in a for over split_by parts",
            &["hold", "suspense"],
            500,
        ),
        ("split_by whose parts do not add up", &["hold"], 0),
    ];
    for (name, kinds, suspense) in want {
        let ran = scenario(case(name), &p, None, None).unwrap_or_else(|e| panic!("`{name}`: {e}"));
        let v = violations(&ran);
        if !v.is_empty() {
            fail(name, None, &v);
        }
        assert_eq!(
            ran.trace.last().map(String::as_str),
            Some("commit:stop"),
            "`{name}`"
        );
        let mut got: Vec<&str> = ran
            .world
            .ledger
            .escalations
            .iter()
            .filter(|e| e.context.contains("\"reason\":\"split_failed\""))
            .map(|e| e.kind)
            .collect();
        got.sort_unstable();
        assert_eq!(got, kinds, "`{name}`");
        assert_eq!(
            ran.world.ledger.raw("suspense", "XAF"),
            suspense,
            "`{name}`"
        );
        let entries = ran
            .world
            .journal
            .iter()
            .filter(|e| e.kind == "split_failed")
            .count();
        assert_eq!(entries, 1, "`{name}`");
        if name.contains("defer arm") {
            assert_eq!(ran.result, Value::Unit, "`{name}`: the flow itself is done");
            let row = &ran.world.defers[0];
            assert!(row.stopped && !row.interrupted, "`{name}`: {row:?}");
        } else {
            assert_eq!(
                ran.result,
                Value::Enum("Stopped".into(), Vec::new()),
                "`{name}`"
            );
        }
    }
}

/// merchant_pay (`within 4s`, a 1500 ms binding timeout) with `answer` on its rail: the latency
/// meter's charge, and the deadline violations (ADR-0051 decision D6).
fn merchant_pay_meter(answer: Option<Answer>, sabotage: Sabotage) -> (i128, Vec<Violation>) {
    let p = program(examples(), sabotage);
    let mut sim = Sim::new(&p).unwrap();
    let args = merchant_setup(&mut sim.w);
    sim.w.rails.faults.insert(
        "merchant_pay::MTN_MoMo".into(),
        FaultSet {
            answer,
            ..FaultSet::default()
        },
    );
    sim.invoke("merchant_pay::pay", &args, "inv").unwrap();
    sim.settle().unwrap();
    let charged = sim.w.charged.get("inv").copied().unwrap_or(0);
    (charged, deadlines(&p, &sim.w))
}

#[test]
fn the_deadline_holds_under_a_lost_answer() {
    let wcet = examples()
        .functions
        .iter()
        .find(|f| f.name == "merchant_pay::pay")
        .and_then(|f| f.wcet_ms)
        .unwrap();
    let (calm, v) = merchant_pay_meter(None, Sabotage::default());
    assert!(v.is_empty(), "{v:?}");
    // A lost answer waits the timeout, then the lookup's: the worst case the checker costs.
    let (lost, v) = merchant_pay_meter(Some(Answer::Timeout), Sabotage::default());
    assert!(v.is_empty(), "{v:?}");
    assert_eq!(lost - calm, 1_500, "the lookup is charged one timeout");
    assert!(lost <= i128::from(wcet) && wcet <= 4_000, "{lost} {wcet}");
}

#[test]
fn deadline_fails_when_a_call_waits_twice() {
    let (_, v) = merchant_pay_meter(
        Some(Answer::Timeout),
        Sabotage {
            wait_twice: true,
            ..Sabotage::default()
        },
    );
    assert!(has(&v, "deadline"), "{v:?}");
}
