//! Budgets (G4, `03-type-system.md` §7.2, ADR-0051): the worst-case latency of every flow and
//! `fn` as the longest path on its loop-bounded CFG, N0604 when a flow's worst case exceeds its
//! `within` deadline, and N0605 when a deadline-bound flow loops over a list of unknown length.
//!
//! Costs (ADR-0051 decision D3): a rail call is twice its binding's effective timeout (the
//! request, then the one lookup that may follow it, ADR-0039); a status request one timeout; a
//! ledger instruction and `escalate` the configured ledger latency; `fx::quote` the configured
//! quote latency; `journal.emit` and `sms` nothing; a call its callee's worst case. Defer arms
//! run later and count for nothing. Only a literal list bounds a loop (decision D4).

use std::collections::{BTreeMap, HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, DefKind, Package, Res};
use nolos_mir::{
    BlockId, Body, CallArg, Callee, Local, Mir, Operand, Rvalue, StmtKind, TerminatorKind,
};
use nolos_span::Span;

/// The latencies the analysis charges, from `nolos.toml` (ADR-0051).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Latencies {
    /// `[ledger] latency`, per ledger instruction: 50 ms unless it says otherwise.
    pub ledger_ms: u64,
    /// `[fx] quote_latency`, per `fx::quote`: 1 s unless it says otherwise.
    pub fx_quote_ms: u64,
}

impl Default for Latencies {
    fn default() -> Self {
        Latencies {
            ledger_ms: 50,
            fx_quote_ms: 1_000,
        }
    }
}

/// `HttpRail`'s timeout when neither the binding nor its adapter sets one.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// The methods that lower to a ledger instruction (`nolos-ir`'s `method_op`).
pub const LEDGER_METHODS: &[&str] = &[
    "reserve",
    "credit",
    "post",
    "void",
    "capture",
    "split_by",
    "hold_funds",
    "absorb_into",
    // `customer.verify_pin`: an internal check, one ledger latency (ADR-0052 S4).
    "verify_pin",
];

/// A worst case: a number of milliseconds, or no bound because of the loop at a span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    /// At most this many milliseconds.
    Ms(u64),
    /// No bound: a loop over a list of unknown length, here.
    Unbounded(Span),
}

impl Cost {
    fn plus(self, other: Cost) -> Cost {
        match (self, other) {
            (Cost::Ms(a), Cost::Ms(b)) => Cost::Ms(a.saturating_add(b)),
            (u @ Cost::Unbounded(_), _) | (_, u @ Cost::Unbounded(_)) => u,
        }
    }

    fn max(self, other: Cost) -> Cost {
        match (self, other) {
            (Cost::Ms(a), Cost::Ms(b)) => Cost::Ms(a.max(b)),
            (u @ Cost::Unbounded(_), _) | (_, u @ Cost::Unbounded(_)) => u,
        }
    }

    /// `n` iterations of `self`, for a loop at `at`; `None` for an unknown `n`.
    fn times(self, n: Option<u64>, at: Span) -> Cost {
        match (self, n) {
            (Cost::Ms(0), _) => Cost::Ms(0),
            (Cost::Ms(c), Some(n)) => Cost::Ms(c.saturating_mul(n)),
            (Cost::Ms(_), None) => Cost::Unbounded(at),
            (u @ Cost::Unbounded(_), _) => u,
        }
    }
}

/// The effective timeout of each rail binding: its own if it sets one, else its adapter's,
/// else [`DEFAULT_TIMEOUT_MS`].
pub fn binding_timeouts(package: &Package) -> HashMap<DefId, u64> {
    let mut out = HashMap::new();
    for (def, data) in package.defs.iter() {
        if let DefKind::Rail {
            adapter,
            timeout_ms,
        } = &data.kind
        {
            let adapter_ms = match adapter {
                Res::Adapter { name, .. } => {
                    package.rails.find(name).and_then(|f| f.adapter.timeout_ms)
                }
                _ => None,
            };
            out.insert(def, timeout_ms.or(adapter_ms).unwrap_or(DEFAULT_TIMEOUT_MS));
        }
    }
    out
}

/// Milliseconds of a duration literal: `500ms`, `4s`, `2m`, `1h`, `1d`.
pub fn duration_ms(text: &str) -> Option<u64> {
    let i = text.find(|c: char| !c.is_ascii_digit() && c != '_')?;
    let (num, unit) = text.split_at(i);
    let n: u64 = num.replace('_', "").parse().ok()?;
    let unit_ms = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    n.checked_mul(unit_ms)
}

struct Analysis<'a> {
    package: &'a Package,
    bodies: HashMap<DefId, &'a Body>,
    timeouts: HashMap<DefId, u64>,
    max_timeout: u64,
    lat: Latencies,
    memo: HashMap<DefId, Cost>,
    visiting: HashSet<DefId>,
}

impl Analysis<'_> {
    /// The worst case of `def`'s body; a tariff or anything without a body costs nothing.
    fn wcet(&mut self, def: DefId) -> Cost {
        if let Some(c) = self.memo.get(&def) {
            return *c;
        }
        let Some(body) = self.bodies.get(&def).copied() else {
            return Cost::Ms(0);
        };
        // Recursion is N0701; never loop here if it slips through.
        if !self.visiting.insert(def) {
            return Cost::Ms(0);
        }
        let mut memo = HashMap::new();
        let c = self.path(body, body.entry, None, &mut memo);
        self.visiting.remove(&def);
        self.memo.insert(def, c);
        c
    }

    /// The longest path from `b` to the end of the body, or, inside the loop with header
    /// `header`, to the back edge to it.
    fn path(
        &mut self,
        body: &Body,
        b: BlockId,
        header: Option<BlockId>,
        memo: &mut HashMap<(BlockId, Option<BlockId>), Cost>,
    ) -> Cost {
        if let Some(c) = memo.get(&(b, header)) {
            return *c;
        }
        // Guard against an unexpected cycle while this block is open.
        memo.insert((b, header), Cost::Ms(0));
        let term = &body.blocks[b].terminator;
        let follow = |me: &mut Self, t: BlockId, memo: &mut HashMap<_, _>| {
            if Some(t) == header {
                Cost::Ms(0)
            } else {
                me.path(body, t, header, memo)
            }
        };
        let c = match &term.kind {
            TerminatorKind::Goto(t) | TerminatorKind::Defer { target: t, .. } => {
                follow(self, *t, memo)
            }
            TerminatorKind::Branch {
                then, otherwise, ..
            } => {
                let a = follow(self, *then, memo);
                a.max(follow(self, *otherwise, memo))
            }
            TerminatorKind::Switch {
                arms, otherwise, ..
            } => {
                let mut c = Cost::Ms(0);
                for t in arms.iter().map(|(_, t)| *t).chain(*otherwise) {
                    c = c.max(follow(self, t, memo));
                }
                c
            }
            TerminatorKind::Call {
                callee: Callee::ListNext,
                args,
                target,
                ..
            } => {
                // A `for` header: the switch at `target` goes to the body (`Some`) or out.
                let bound = args.first().and_then(|a| self.list_bound(body, &a.value));
                let (body_start, exit) = match &body.blocks[*target].terminator.kind {
                    TerminatorKind::Switch { arms, .. } => (
                        arms.iter().find(|(v, _)| v == "Some").map(|(_, t)| *t),
                        arms.iter().find(|(v, _)| v == "None").map(|(_, t)| *t),
                    ),
                    _ => (None, None),
                };
                let iteration = match body_start {
                    Some(s) => self.path(body, s, Some(b), memo),
                    None => Cost::Ms(0),
                };
                let out = match exit {
                    Some(e) => follow(self, e, memo),
                    None => Cost::Ms(0),
                };
                iteration.times(bound, term.span).plus(out)
            }
            TerminatorKind::Call {
                callee,
                args,
                target,
                ..
            } => {
                let here = self.call(body, callee, args, term.span);
                here.plus(follow(self, *target, memo))
            }
            TerminatorKind::Return
            | TerminatorKind::DeferEnd
            | TerminatorKind::ClosureEnd(_)
            | TerminatorKind::Unreachable
            | TerminatorKind::Unset => Cost::Ms(0),
        };
        memo.insert((b, header), c);
        c
    }

    /// What one call costs (ADR-0051 decision D3).
    fn call(&mut self, body: &Body, callee: &Callee, args: &[CallArg], at: Span) -> Cost {
        let l = self.lat.ledger_ms;
        let timeout = |d: &DefId| self.timeouts.get(d).copied().unwrap_or(DEFAULT_TIMEOUT_MS);
        match callee {
            Callee::Rail(_, op) if op == "expect" => Cost::Ms(l),
            Callee::Rail(d, op) if op == "status" => Cost::Ms(timeout(d)),
            // The request, then at most one lookup under the same key (ADR-0039).
            Callee::Rail(d, _) => Cost::Ms(timeout(d).saturating_mul(2)),
            // A probe's binding is known only at run time: the slowest one bounds it.
            Callee::Method(m) if m == "status" => Cost::Ms(self.max_timeout),
            Callee::Method(m) if LEDGER_METHODS.contains(&m.as_str()) => Cost::Ms(l),
            Callee::Method(m) if m == "map" => {
                // `list.map(f)`: `f` once per element.
                let each = args
                    .get(1)
                    .map_or(Cost::Ms(0), |f| self.function_value(body, &f.value));
                let n = args.first().and_then(|a| self.list_bound(body, &a.value));
                each.times(n, at)
            }
            Callee::Prelude(f) if f == "convert" => Cost::Ms(l),
            // `Merchant::find`: an internal lookup, one ledger latency (ADR-0052 S3).
            Callee::Static(t, f) if t == "Merchant" && f == "find" => Cost::Ms(l),
            Callee::Builtin(f) if f == "fx::quote" => Cost::Ms(self.lat.fx_quote_ms),
            Callee::Escalate => Cost::Ms(l),
            Callee::Def(d) => self.def_cost(*d),
            Callee::Value(Operand::Item(Res::Def(d), tail)) if tail.is_empty() => self.def_cost(*d),
            Callee::Value(f) => self.function_value(body, f),
            _ => Cost::Ms(0),
        }
    }

    fn def_cost(&mut self, d: DefId) -> Cost {
        match self.package.defs[d].kind {
            DefKind::Flow(_) | DefKind::Fn(_) => self.wcet(d),
            _ => Cost::Ms(0),
        }
    }

    /// The cost of calling a function value: a lambda of this body, or a named flow or fn.
    fn function_value(&mut self, body: &Body, f: &Operand) -> Cost {
        match f {
            Operand::Item(Res::Def(d), tail) if tail.is_empty() => self.def_cost(*d),
            Operand::Place(p, _) if p.projection.is_empty() => match assigned(body, p.local) {
                Some(Rvalue::Closure(i)) => match body.closures.get(*i) {
                    Some(c) => {
                        let mut memo = HashMap::new();
                        self.path(body, c.entry, None, &mut memo)
                    }
                    None => Cost::Ms(0),
                },
                Some(Rvalue::Use(o)) => self.function_value(body, o),
                _ => Cost::Ms(0),
            },
            _ => Cost::Ms(0),
        }
    }

    /// The length of a list, when it is a literal (decision D4); `None` otherwise.
    fn list_bound(&self, body: &Body, list: &Operand) -> Option<u64> {
        let mut op = list;
        for _ in 0..16 {
            let Operand::Place(p, _) = op else {
                return None;
            };
            if !p.projection.is_empty() {
                return None;
            }
            match assigned(body, p.local)? {
                Rvalue::List(items) => return u64::try_from(items.len()).ok(),
                Rvalue::Use(o) => op = o,
                _ => return None,
            }
        }
        None
    }
}

/// The value `local` is assigned, if it is assigned exactly once, as a whole.
fn assigned(body: &Body, local: Local) -> Option<&Rvalue> {
    let mut found = None;
    for (_, block) in body.blocks.iter() {
        for stmt in &block.stmts {
            if let StmtKind::Assign(place, rv) = &stmt.kind {
                if place.local == local {
                    if found.is_some() || !place.projection.is_empty() {
                        return None;
                    }
                    found = Some(rv);
                }
            }
        }
    }
    found
}

/// What the budget check found.
#[derive(Debug, Default)]
pub struct Report {
    /// N0604 and N0605.
    pub diagnostics: Vec<Diagnostic>,
    /// The worst case of each flow with a deadline that has one, in milliseconds.
    pub wcet: BTreeMap<DefId, u64>,
}

/// N0604 and N0605 for every flow with a `within` deadline (ADR-0051).
pub fn check(package: &Package, mir: &Mir, lat: Latencies) -> Report {
    let timeouts = binding_timeouts(package);
    let max_timeout = timeouts
        .values()
        .copied()
        .max()
        .unwrap_or(DEFAULT_TIMEOUT_MS);
    let mut a = Analysis {
        package,
        bodies: mir.bodies.iter().map(|(_, b)| (b.owner, b)).collect(),
        timeouts,
        max_timeout,
        lat,
        memo: HashMap::new(),
        visiting: HashSet::new(),
    };
    let mut report = Report::default();
    let mut flows: Vec<(DefId, &nolos_hir::ScalarLit)> = package
        .defs
        .iter()
        .filter_map(|(d, data)| match &data.kind {
            DefKind::Flow(sig) => sig.within.as_ref().map(|w| (d, w)),
            _ => None,
        })
        .collect();
    flows.sort_by_key(|(d, _)| *d);
    for (def, within) in flows {
        // A step body's synthetic flow is named after its step (ADR-0052 S1).
        let name = match &package.defs[def].kind {
            DefKind::Flow(nolos_hir::Signature {
                origin: Some(o), ..
            }) => match &package.defs[o.session].kind {
                DefKind::Session { steps, .. } => format!(
                    "step `{}` of session `{}`",
                    steps
                        .get(o.step)
                        .map_or("?", |s| package.text(s.name.symbol)),
                    package.text(package.defs[o.session].name.symbol)
                ),
                _ => String::new(),
            },
            _ => format!("flow `{}`", package.text(package.defs[def].name.symbol)),
        };
        let text = package.text(within.text).to_owned();
        let Some(deadline) = duration_ms(&text) else {
            continue;
        };
        match a.wcet(def) {
            Cost::Ms(w) => {
                report.wcet.insert(def, w);
                if w > deadline {
                    report.diagnostics.push(Diagnostic::error(
                        codes::N0604,
                        format!("{name} worst case {w}ms exceeds deadline {text}"),
                        Label::new(within.span, format!("the worst case is {w}ms")),
                        "a rail call costs twice its binding's timeout (the request and its one \
                         lookup), a status request one timeout, each ledger instruction the \
                         ledger latency; tighten a binding's `timeout`, move work into a \
                         `defer`, or raise the deadline (ADR-0051)"
                            .to_owned(),
                    ));
                }
            }
            Cost::Unbounded(at) => {
                report.diagnostics.push(Diagnostic::error(
                    codes::N0605,
                    format!("loop over a list of unknown length in deadline-bound {name} ({text})"),
                    Label::new(at, "each iteration costs time, and the list has no bound"),
                    "only a literal list has a known length; move the loop into a `defer`, \
                     loop in a flow without a deadline, or make the loop body cost nothing \
                     (ADR-0051)"
                        .to_owned(),
                ));
            }
        }
    }
    report
}
