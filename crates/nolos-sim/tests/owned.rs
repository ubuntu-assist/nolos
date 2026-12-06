//! The independent owned-list check (ADR-0060, pilot precondition P3): it runs at every compare
//! point and finds nothing on correct runs, and each compare point fires on a run broken there.
//! The other simulator tests and the soundness suite report it through `check::after`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nolos_ir::{Item, Module, Op};
use nolos_sim::check::after;
use nolos_sim::resolve::resolve_all;
use nolos_sim::{Amount, Program, Sabotage, Sim, SimError, Value};

mod common;
use common::{codegen, compile, program};

/// Verified IR of `source`, as module `own`. Each call has its own file: tests run in parallel.
fn module(source: &str) -> Module {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("owned-{}", N.fetch_add(1, Ordering::SeqCst)));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("own.nolos");
    fs::write(&file, source).unwrap();
    compile(&[("own".to_owned(), file)])
}

const OWN: &str = "\
flow keep(w: Wallet, to: Wallet, amt: Amount<XAF, 0>) -> Result<(), Insufficient> {
  let h = w.reserve(amt, expires = 2m)?
  let m = h.capture()
  to.credit(m)
  Ok(())
}

flow park(w: Wallet, amt: Amount<XAF, 0>) -> Result<(), Insufficient> {
  let h = w.reserve(amt, expires = 2m)?
  escalate(h)
  Ok(())
}
";

fn xaf(n: i128) -> Amount {
    Amount::of(n, "XAF", 0).unwrap()
}

/// `durable::pay`'s arguments, in `sim`'s world.
fn pay_args(sim: &mut Sim<'_>) -> Vec<Value> {
    let w = sim.w.ledger.open_wallet("w", &[xaf(10_000)]).unwrap();
    vec![
        w,
        Value::Str("+237670000001".into()),
        Value::Amount(xaf(300)),
        Value::Str("k-own".into()),
    ]
}

/// `durable::pay` with a crash after effect `k`, then a restart and a retry, to the end.
fn pay(p: &Program, k: Option<usize>) -> Sim<'_> {
    let mut sim = Sim::new(p).unwrap();
    let args = pay_args(&mut sim);
    sim.faults.n = k;
    match sim.invoke("durable::pay", &args, "inv") {
        Err(SimError::Crash(_)) => {
            sim.restart();
            // A sabotaged resume may not get to the end: the check has already spoken.
            let _ = sim.invoke("durable::pay", &args, "inv");
        }
        other => {
            other.unwrap();
        }
    }
    let _ = sim.settle();
    sim
}

/// `own::park`, then the operations team resolves its escalation.
fn park(p: &Program) -> nolos_sim::world::World {
    let mut sim = Sim::new(p).unwrap();
    let w = sim.w.ledger.open_wallet("w", &[xaf(10_000)]).unwrap();
    sim.invoke("own::park", &[w, Value::Amount(xaf(300))], "inv")
        .unwrap();
    let mut world = sim.w;
    resolve_all(&mut world, p).unwrap();
    world
}

fn mismatches(w: &nolos_sim::world::World) -> Vec<String> {
    after(w)
        .into_iter()
        .filter(|v| v.invariant == "owned-list mismatch")
        .map(|v| v.detail)
        .collect()
}

#[test]
fn every_compare_point_runs_and_finds_nothing_on_correct_runs() {
    let p = program(codegen("durable"), Sabotage::default());
    let mut checked = std::collections::BTreeMap::new();
    for k in [None, Some(1), Some(2), Some(3), Some(4)] {
        let sim = pay(&p, k);
        assert!(
            mismatches(&sim.w).is_empty(),
            "{k:?}: {:?}",
            mismatches(&sim.w)
        );
        for (point, n) in &sim.w.witness.checked {
            *checked.entry(*point).or_insert(0) += n;
        }
    }
    let own = program(module(OWN), Sabotage::default());
    let world = park(&own);
    assert!(mismatches(&world).is_empty(), "{:?}", mismatches(&world));
    for (point, n) in &world.witness.checked {
        *checked.entry(*point).or_insert(0) += n;
    }
    for point in ["commit", "recovery", "end", "resolution"] {
        assert!(
            checked.get(point).copied().unwrap_or(0) > 0,
            "no comparison at `{point}`: {checked:?}"
        );
    }
}

/// A compiler that forgot the hold in `@durable::send`'s first checkpoint: after the commit
/// that writes it, the independent list still has the hold, the interpreter's view does not.
#[test]
fn a_live_list_missing_a_hold_fires_after_the_commit() {
    let mut m = codegen("durable");
    let send = m
        .functions
        .iter_mut()
        .find(|f| f.name == "durable::send")
        .unwrap();
    let cp = send.blocks[0]
        .insts
        .iter_mut()
        .find(|i| i.op == Op::Checkpoint)
        .unwrap();
    for (name, item) in &mut cp.named {
        if name == "live" {
            *item = Item::List(Vec::new());
        }
    }
    let p = program(m, Sabotage::default());
    let sim = pay(&p, None);
    let found = mismatches(&sim.w);
    assert!(
        found.iter().any(|f| f.contains("after commit")
            && f.contains("only in the independent list: [h")
            && f.contains("created at @durable::pay")),
        "{found:?}"
    );
}

/// A compiler that dropped `to.credit(m)`: the money is still owned when the run ends.
#[test]
fn a_dropped_credit_fires_at_the_end_of_the_run() {
    let mut m = module(OWN);
    let keep = m
        .functions
        .iter_mut()
        .find(|f| f.name == "own::keep")
        .unwrap();
    for b in &mut keep.blocks {
        b.insts.retain(|i| i.op != Op::LedgerCredit);
    }
    let p = program(m, Sabotage::default());
    let mut sim = Sim::new(&p).unwrap();
    let w = sim.w.ledger.open_wallet("w", &[xaf(10_000)]).unwrap();
    let to = sim.w.ledger.open_wallet("to", &[]).unwrap();
    sim.invoke("own::keep", &[w, to, Value::Amount(xaf(300))], "inv")
        .unwrap();
    let found = mismatches(&sim.w);
    assert!(
        found.iter().any(|f| f.contains("an ended run")
            && f.contains("money#")
            && f.contains("ledger.capture")),
        "{found:?}"
    );
}

/// A resume that loses a live value: the checkpoint the restarted process loads no longer
/// names the hold the run owns.
#[test]
fn a_resume_that_loses_a_live_value_fires_after_crash_recovery() {
    let p = program(
        codegen("durable"),
        Sabotage {
            resume_loses_live_value: true,
            ..Sabotage::default()
        },
    );
    // The first mismatch is the recovery's: every commit before the crash was right.
    let fired = (1..=4).any(|k| {
        let sim = pay(&p, Some(k));
        mismatches(&sim.w).first().is_some_and(|f| {
            f.contains("after crash recovery") && f.contains("only in the independent list: [h")
        })
    });
    assert!(fired, "no crash point fired after recovery");
}

/// A resolution applied without its record: the queue lost the hold, the ledger still lists its
/// escalation open.
#[test]
fn a_resolution_without_its_record_fires_after_the_resolution() {
    let p = program(
        module(OWN),
        Sabotage {
            resolve_unrecorded: true,
            ..Sabotage::default()
        },
    );
    let world = park(&p);
    let found = mismatches(&world);
    assert!(
        found.iter().any(|f| f.contains("after the resolution of")
            && f.contains("only in the ledger's open escalations: [h")),
        "{found:?}"
    );
}
