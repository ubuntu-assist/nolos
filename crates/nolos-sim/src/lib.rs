//! Fault-injection rail simulator that executes Nolos IR directly (ADR-0046).
//!
//! [`Sim`] runs a verified [`nolos_ir::Module`] with the TypeScript runtime's contracts: one
//! transaction per segment, resume from the last checkpoint by lookup only, the notification
//! outbox, the defer scheduler, `DuplicateKey`, deposits against reports, A4 as evidence and the
//! `until` clamp. Its ledger is a port of `InMemoryLedger`, its rails are scripted and read back
//! through each adapter's mapping, and [`check`] holds the invariants of `03` §9 and the
//! runtime's. `crash_after(n)` ([`run::Faults`]) counts effects as the TypeScript harness does.
//!
//! See `docs/04-compiler-architecture.md` §2 and `docs/08-rails.md` §3.

#![deny(unsafe_code)]

pub mod callbacks;
pub mod check;
mod compare;
pub mod contradiction;
pub mod diff;
pub mod faults;
mod insts;
mod interp;
pub mod json;
pub mod ledger;
mod network;
pub mod ownership;
pub mod rails;
pub mod resolve;
pub mod run;
mod scheduler;
mod stop;
pub mod testing;
pub mod value;
pub mod world;

use std::collections::BTreeMap;
use std::fmt;

pub use run::Sim;
pub use value::{Amount, Decimal, Value};

/// `IdemKey::from(v)` (ADR-0050 decision 3): `k:` and the first 32 hex characters of
/// sha256(JCS(journalValue(v))), byte for byte the runtime's.
pub fn idem_from(v: &Value) -> String {
    format!("k:{}", interp::digest(v))
}

/// `k.derive(v)` (ADR-0050 decision 3): `k`, `/`, and the same digest of `v`.
pub fn idem_derive(k: &str, v: &Value) -> String {
    format!("{k}/{}", interp::digest(v))
}

/// Why a simulation stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimError {
    /// `crash_after(n)` stopped the process (ADR-0044 decision 1).
    Crash(String),
    /// A switch met a variant with no arm (`03` §9 totality).
    Totality(String),
    /// A `split` or `split_by` whose parts did not fit, on its way out to the segment, which
    /// stops the run and escalates what it carries (ADR-0048). Seen outside a run only when a
    /// test calls such a function inline.
    SplitFailed(Box<SplitStop>),
    /// A misuse the runtime would refuse: a bug in the program or the simulator.
    Runtime(String),
    /// IR the simulator cannot run.
    Ir(String),
    /// A fault list the simulator cannot run (two faults on one facet, ADR-0047 decision 7).
    Fault(String),
    /// A test's `assert` was false.
    Assert(String),
    /// A stale event: the row it is about was taken by another run.
    Lost(String),
    /// A case ran past its step bound, or its scheduler did not settle (ADR-0049).
    Termination(String),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimError::Crash(s) => write!(f, "crash: {s}"),
            SimError::Totality(s) => write!(f, "totality: {s}"),
            SimError::SplitFailed(s) => write!(f, "split failed in @{}: {}", s.f, s.detail),
            SimError::Runtime(s) => write!(f, "runtime: {s}"),
            SimError::Ir(s) => write!(f, "IR: {s}"),
            SimError::Fault(s) => write!(f, "fault: {s}"),
            SimError::Assert(s) => write!(f, "assertion failed: {s}"),
            SimError::Lost(s) => write!(f, "lost: {s}"),
            SimError::Termination(s) => write!(f, "termination: {s}"),
        }
    }
}

impl std::error::Error for SimError {}

/// A failed split (ADR-0048): where it failed, why, and what is to escalate. Each frameless call
/// it passes on its way out adds what that caller owns after the call (its `owned` list).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitStop {
    /// The function whose split failed.
    pub f: String,
    /// What did not fit.
    pub detail: String,
    /// What was split.
    pub amount: Amount,
    /// What the parts add up to.
    pub total: Amount,
    /// The split's input, then what each frame owns.
    pub owned: Vec<Value>,
}

/// Deliberate bugs, each breaking one invariant, so the simulator's own tests can show that
/// every check can fail (ADR-0046 decision 8). All off by default.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sabotage {
    /// `credit` moves the money but leaves it live: conservation.
    pub leak_on_credit: bool,
    /// The scheduler never runs: no orphan.
    pub ignore_defers: bool,
    /// The outbox sends each entry twice: no SMS twice.
    pub flush_twice: bool,
    /// A resume resends its pending request: no request twice.
    pub resend_on_resume: bool,
    /// A resume starts the run again: no segment twice.
    pub retry_from_start: bool,
    /// A resume loses its first journal entry: crash equivalence.
    pub resume_skips_journal: bool,
    /// Each rail call waits out its timeout once more than ADR-0039 allows, as a client that
    /// looks up twice would: the deadline invariant (ADR-0051).
    pub wait_twice: bool,
    /// The operations team resolves against the evidence, delivering what failed and refunding
    /// what committed: agreement (ADR-0058).
    pub resolve_against_evidence: bool,
    /// Every resolution records the same evidence: evidence once.
    pub reuse_evidence: bool,
    /// Every resolution has one approver, whatever it moves: maker-checker.
    pub single_approver: bool,
    /// A refund marks the hold refunded without moving its money: conservation.
    pub refund_without_moving: bool,
    /// The operations team resolves nothing: no orphan after resolution.
    pub leave_escalations_open: bool,
    /// A resume loses the first linear value its checkpoint's `live` list names: the owned-list
    /// check after crash recovery (ADR-0060).
    pub resume_loses_live_value: bool,
    /// A resolution moves the money and closes the hold but records nothing: the owned-list
    /// check after a resolution (ADR-0060).
    pub resolve_unrecorded: bool,
    /// A process does not send the pages its crashed predecessor left in the outbox: page once
    /// (ADR-0065).
    pub pages_not_resent: bool,
}

/// A program and what it runs with: house accounts and FX rates. Tariffs are functions of the
/// IR (ADR-0052).
pub struct Program {
    /// The verified IR.
    pub module: nolos_ir::Module,
    /// Its IR hash: a retry under another one falls back to `Interrupted`.
    pub ir_hash: String,
    /// House accounts by name (`remittance::fx_dust`): their ledger id and currency.
    pub accounts: BTreeMap<String, (String, String)>,
    /// FX rates: `(from, to)` to units of `to` per unit of `from`.
    pub rates: BTreeMap<(String, String), Decimal>,
    /// Deliberate bugs, for the simulator's own tests.
    pub sabotage: Sabotage,
    /// The most instructions a whole case may execute (ADR-0049), if bounded.
    pub step_limit: Option<u64>,
    /// What one ledger operation costs the latency meter, in milliseconds (`[ledger] latency`
    /// in `nolos.toml`, ADR-0051 decision D3).
    pub ledger_ms: i128,
    /// What one `fx::quote` costs it (`[fx] quote_latency`).
    pub fx_quote_ms: i128,
    /// The adapters its rail bindings use: the built-ins and the package's own (ADR-0062).
    pub rails: nolos_rails::Rails,
}

impl Program {
    /// `module`, with no accounts or rates.
    pub fn new(module: nolos_ir::Module) -> Self {
        let ir_hash = format!("{:x}", sha2_hex(&nolos_ir::print(&module)));
        Program {
            module,
            ir_hash,
            accounts: BTreeMap::new(),
            rates: BTreeMap::new(),
            sabotage: Sabotage::default(),
            step_limit: None,
            ledger_ms: 50,
            fx_quote_ms: 1_000,
            rails: nolos_rails::Rails::builtin().unwrap_or_default(),
        }
    }

    /// The timeout of rail binding `binding`, in milliseconds: its own `timeout`, else its
    /// adapter's, else `HttpRail`'s default, 30 s (ADR-0051).
    pub fn timeout_ms(&self, binding: &str) -> i128 {
        let decl = self.module.rails.iter().find(|r| r.name == binding);
        let own = decl.and_then(|r| r.timeout_ms);
        let adapter = decl.and_then(|r| {
            let name = r.adapter.rsplit("::").next().unwrap_or(&r.adapter);
            self.rails.find(name).and_then(|b| b.adapter.timeout_ms)
        });
        i128::from(own.or(adapter).unwrap_or(30_000))
    }
}

struct Hex(Vec<u8>);

impl fmt::LowerHex for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in &self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

fn sha2_hex(text: &str) -> Hex {
    use sha2::Digest;
    Hex(sha2::Sha256::digest(text.as_bytes()).to_vec())
}
