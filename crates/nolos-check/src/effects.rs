//! Effects (G4, `03-type-system.md` §7.1, ADR-0051): every flow and `fn` gets an inferred
//! effect row, over its own operations and its callees'. Two rules read it:
//!
//! - **N0603:** a `defer reconcile` arm runs in reconciliation context, where `reserve`,
//!   `hold_funds` and `expect` are not allowed, directly or through a callee (ADR-0023). Session
//!   steps are the Sessions item's.
//! - **N0606:** the function given to `split_by` must be pure: no effect at all (ADR-0023).
//!
//! There is no syntax to declare an effect row, so rows are only inferred (decision D5).

use std::collections::{BTreeSet, HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, DefKind, Package, Res};
use nolos_mir::{BlockId, Body, Callee, Mir, Operand, Rvalue, StmtKind, TerminatorKind};
use nolos_span::Span;
use nolos_types::Effect;

use crate::budgets::LEDGER_METHODS;

/// The operations not allowed in reconciliation context (N0603).
const RESTRICTED: &[&str] = &["reserve", "hold_funds", "expect"];

/// What a body does: its effect row, and the first restricted operation it reaches.
#[derive(Clone, Debug, Default)]
pub struct Row {
    /// The effects (`03` §7.1).
    pub effects: BTreeSet<Effect>,
    /// The first `reserve`, `hold_funds` or `expect` it reaches, directly or through a callee.
    pub restricted: Option<String>,
}

struct Infer<'a> {
    package: &'a Package,
    bodies: HashMap<DefId, &'a Body>,
    memo: HashMap<DefId, Row>,
    visiting: HashSet<DefId>,
}

/// The blocks control reaches from `start` without entering a lambda or a `defer` arm.
fn region(body: &Body, start: BlockId) -> Vec<BlockId> {
    let mut seen = HashSet::from([start]);
    let mut todo = vec![start];
    let mut out = Vec::new();
    while let Some(b) = todo.pop() {
        out.push(b);
        for s in body.blocks[b].terminator.kind.successors() {
            if seen.insert(s) {
                todo.push(s);
            }
        }
    }
    out
}

impl Infer<'_> {
    /// The row of `def` (a flow or fn); anything else has none.
    fn row(&mut self, def: DefId) -> Row {
        if let Some(r) = self.memo.get(&def) {
            return r.clone();
        }
        let Some(body) = self.bodies.get(&def).copied() else {
            return Row::default();
        };
        if !self.visiting.insert(def) {
            return Row::default();
        }
        let r = self.region_row(body, body.entry);
        self.visiting.remove(&def);
        self.memo.insert(def, r.clone());
        r
    }

    /// The row of the code reachable from `start` in `body`, with the defer arms it schedules
    /// (a defer's arms belong to the function that schedules them, `03` §7.1).
    fn region_row(&mut self, body: &Body, start: BlockId) -> Row {
        let mut row = Row::default();
        for b in region(body, start) {
            let term = &body.blocks[b].terminator;
            match &term.kind {
                TerminatorKind::Call { callee, args, .. } => {
                    self.call(body, callee, args.first().map(|a| &a.value), &mut row);
                }
                TerminatorKind::Defer { id, .. } => {
                    row.effects.insert(Effect::Reconcile);
                    if let Some(d) = body.defers.get(*id) {
                        let arms = self.region_row(body, d.entry);
                        row.effects.extend(arms.effects);
                    }
                }
                _ => {}
            }
        }
        row
    }

    fn call(&mut self, body: &Body, callee: &Callee, _first: Option<&Operand>, row: &mut Row) {
        let restrict = |row: &mut Row, what: &str| {
            if row.restricted.is_none() {
                row.restricted = Some(what.to_owned());
            }
        };
        match callee {
            Callee::Rail(d, op) => {
                if op == "expect" {
                    row.effects.insert(Effect::Ledger);
                    restrict(row, "expect");
                } else {
                    row.effects.insert(Effect::Rail(*d));
                }
            }
            Callee::Method(m) if m == "status" => {
                row.effects.insert(Effect::Reconcile);
            }
            Callee::Method(m) if LEDGER_METHODS.contains(&m.as_str()) => {
                row.effects.insert(Effect::Ledger);
                if RESTRICTED.contains(&m.as_str()) {
                    restrict(row, m);
                }
            }
            Callee::Prelude(f) if f == "convert" => {
                row.effects.insert(Effect::Ledger);
            }
            Callee::Static(t, f) if t == "Merchant" && f == "find" => {
                row.effects.insert(Effect::Ledger);
            }
            Callee::Prelude(f) if f == "sms" => {
                row.effects.insert(Effect::Notify);
            }
            Callee::Builtin(f) if f == "fx::quote" => {
                row.effects.insert(Effect::Time);
            }
            Callee::Escalate => {
                row.effects.insert(Effect::Ledger);
            }
            Callee::Def(d) => self.def(*d, row),
            Callee::Value(Operand::Item(Res::Def(d), tail)) if tail.is_empty() => {
                self.def(*d, row);
            }
            Callee::Value(f) => {
                let inner = self.function_value(body, f);
                row.effects.extend(inner.effects);
                if let Some(w) = inner.restricted {
                    restrict(row, &w);
                }
            }
            _ => {}
        }
    }

    fn def(&mut self, d: DefId, row: &mut Row) {
        if matches!(self.package.defs[d].kind, DefKind::Flow(_) | DefKind::Fn(_)) {
            let inner = self.row(d);
            row.effects.extend(inner.effects);
            if row.restricted.is_none() {
                row.restricted = inner.restricted;
            }
        }
    }

    /// The row of a function value: a lambda of `body`, or a named flow or fn.
    fn function_value(&mut self, body: &Body, f: &Operand) -> Row {
        match f {
            Operand::Item(Res::Def(d), tail) if tail.is_empty() => {
                let mut row = Row::default();
                self.def(*d, &mut row);
                row
            }
            Operand::Place(p, _) if p.projection.is_empty() => {
                for (_, block) in body.blocks.iter() {
                    for stmt in &block.stmts {
                        if let StmtKind::Assign(place, rv) = &stmt.kind {
                            if place.local == p.local && place.projection.is_empty() {
                                match rv {
                                    Rvalue::Closure(i) => {
                                        if let Some(c) = body.closures.get(*i) {
                                            return self.region_row(body, c.entry);
                                        }
                                    }
                                    Rvalue::Use(o) => return self.function_value(body, o),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Row::default()
            }
            _ => Row::default(),
        }
    }
}

/// Every effect row of the package, by flow or fn.
pub fn rows(package: &Package, mir: &Mir) -> HashMap<DefId, Row> {
    let mut infer = new(package, mir);
    let defs: Vec<DefId> = infer.bodies.keys().copied().collect();
    defs.into_iter().map(|d| (d, infer.row(d))).collect()
}

fn new<'a>(package: &'a Package, mir: &'a Mir) -> Infer<'a> {
    Infer {
        package,
        bodies: mir.bodies.iter().map(|(_, b)| (b.owner, b)).collect(),
        memo: HashMap::new(),
        visiting: HashSet::new(),
    }
}

/// N0603 and N0606 in every body of `mir`.
pub fn check(package: &Package, mir: &Mir) -> Vec<Diagnostic> {
    let mut infer = new(package, mir);
    let mut out = Vec::new();
    let mut bodies: Vec<&Body> = mir.bodies.iter().map(|(_, b)| b).collect();
    bodies.sort_by_key(|b| b.owner);
    for body in bodies {
        // N0603: each operation in a defer arm, and each call that reaches one.
        for d in &body.defers {
            for b in region(body, d.entry) {
                let term = &body.blocks[b].terminator;
                let TerminatorKind::Call { callee, .. } = &term.kind else {
                    continue;
                };
                let found = match callee {
                    Callee::Rail(_, op) if op == "expect" => Some(("`expect`".to_owned(), None)),
                    Callee::Method(m) if RESTRICTED.contains(&m.as_str()) => {
                        Some((format!("`{m}`"), None))
                    }
                    Callee::Def(f) => {
                        let row = infer.row(*f);
                        row.restricted.map(|w| {
                            let name = package.text(package.defs[*f].name.symbol).to_owned();
                            (format!("`{w}`"), Some(name))
                        })
                    }
                    _ => None,
                };
                if let Some((what, via)) = found {
                    out.push(n0603(term.span, &what, via.as_deref(), d.span));
                }
            }
        }
        // N0606: the function argument of every `split_by`.
        for b in region_all(body) {
            let term = &body.blocks[b].terminator;
            let TerminatorKind::Call {
                callee: Callee::Method(m),
                args,
                ..
            } = &term.kind
            else {
                continue;
            };
            if m != "split_by" {
                continue;
            }
            // The receiver, the list, then the function.
            let Some(f) = args.get(2) else {
                continue;
            };
            let row = infer.function_value(body, &f.value);
            if let Some(effect) = row.effects.iter().next() {
                out.push(Diagnostic::error(
                    codes::N0606,
                    "the function passed to `split_by` must be pure".to_owned(),
                    Label::new(
                        term.span,
                        format!("its function has an effect ({})", show(*effect)),
                    ),
                    "compute each part's amount from the element alone, e.g. `e -> e.salary`; \
                     do ledger work, rail calls and messages outside `split_by` (ADR-0023)"
                        .to_owned(),
                ));
            }
        }
    }
    out
}

/// Every reachable block of `body`, lambdas and defer arms included.
fn region_all(body: &Body) -> Vec<BlockId> {
    let mut starts = vec![body.entry];
    starts.extend(body.defers.iter().map(|d| d.entry));
    starts.extend(body.closures.iter().map(|c| c.entry));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in starts {
        for b in region(body, s) {
            if seen.insert(b) {
                out.push(b);
            }
        }
    }
    out
}

fn n0603(at: Span, what: &str, via: Option<&str>, defer: Span) -> Diagnostic {
    let message = match via {
        Some(f) => format!("effect {what} not allowed inside reconcile: `{f}` calls it"),
        None => format!("effect {what} not allowed inside reconcile"),
    };
    Diagnostic::error(
        codes::N0603,
        message,
        Label::new(at, "inside a `defer reconcile` arm"),
        "an arm settles what the flow already holds: post, void or escalate it. Reserve, hold \
         or expect new funds in a flow, not in reconciliation (ADR-0023)"
            .to_owned(),
    )
    .with_secondary(Label::new(
        defer,
        "the `defer reconcile` this arm belongs to",
    ))
}

fn show(e: Effect) -> &'static str {
    match e {
        Effect::Rail(_) => "a rail call",
        Effect::Ledger => "ledger work",
        Effect::Session(_) => "a session step",
        Effect::Notify => "a notification",
        Effect::Journal => "a journal entry",
        Effect::Time => "an FX quote",
        Effect::Reconcile => "reconciliation",
    }
}
