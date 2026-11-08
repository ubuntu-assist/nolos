//! N0607: a request needs a durable frame to resume from, and a lambda has none (ADR-0033).
//!
//! A flow, and a `fn` that reaches a rail call, a status request or an FX quote, is durable: a
//! checkpoint can save its place in the call stack. `list.map` and `split_by` call their
//! function from the runtime, with no frame in between. So a lambda must not reach a durable
//! function, and a durable function must not become a value at all.

use std::collections::{HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, DefKind, Package, Res};
use nolos_mir::*;
use nolos_span::Span;

use crate::recursion::{operand_item, rvalue_items};

/// What `callee` asks of the outside world, if anything.
fn request(callee: &Callee) -> Option<&'static str> {
    match callee {
        Callee::Rail(_, op) if op == "expect" => None,
        Callee::Rail(_, op) if op == "status" => Some("a status request"),
        Callee::Rail(..) => Some("a rail call"),
        Callee::Method(m) if m == "status" => Some("a status request"),
        Callee::Builtin(f) if f == "fx::quote" => Some("an FX quote"),
        _ => None,
    }
}

/// The function `callee` calls directly.
fn direct(callee: &Callee) -> Option<DefId> {
    match callee {
        Callee::Def(d) => Some(*d),
        Callee::Value(Operand::Item(Res::Def(d), tail)) if tail.is_empty() => Some(*d),
        _ => None,
    }
}

/// The blocks control reaches from `start`, without entering a lambda or a `defer` arm.
fn region(body: &Body, start: BlockId) -> Vec<BlockId> {
    let mut seen = HashSet::from([start]);
    let mut stack = vec![start];
    let mut out = Vec::new();
    while let Some(b) = stack.pop() {
        out.push(b);
        for s in body.blocks[b].terminator.kind.successors() {
            if seen.insert(s) {
                stack.push(s);
            }
        }
    }
    out
}

fn calls(body: &Body, blocks: &[BlockId]) -> Vec<(Callee, Span)> {
    blocks
        .iter()
        .filter_map(|&b| {
            let term = &body.blocks[b].terminator;
            match &term.kind {
                TerminatorKind::Call { callee, .. } => Some((callee.clone(), term.span)),
                _ => None,
            }
        })
        .collect()
}

/// Every durable function. The call graph may have cycles here, because N0701 is only a
/// diagnostic, so this is a fixed point rather than a walk.
fn durable(package: &Package, mir: &Mir) -> HashSet<DefId> {
    let mut out = HashSet::new();
    let mut edges: HashMap<DefId, Vec<DefId>> = HashMap::new();
    for (_, body) in mir.bodies.iter() {
        let main = calls(body, &region(body, body.entry));
        let flow = matches!(package.defs[body.owner].kind, DefKind::Flow(_));
        if flow || main.iter().any(|(c, _)| request(c).is_some()) {
            out.insert(body.owner);
        }
        let called = main.iter().filter_map(|(c, _)| direct(c)).collect();
        edges.insert(body.owner, called);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (def, called) in &edges {
            if !out.contains(def) && called.iter().any(|c| out.contains(c)) {
                out.insert(*def);
                changed = true;
            }
        }
    }
    out
}

fn in_lambda(what: &str, span: Span) -> Diagnostic {
    Diagnostic::error(
        codes::N0607,
        format!("{what} cannot run inside a lambda"),
        Label::new(span, "a lambda has no durable frame"),
        "a lambda cannot resume after a crash, so this request could be lost or repeated: move it \
         into a `for` loop (ADR-0033)"
            .to_owned(),
    )
}

/// The functions `body` uses as values, with where.
fn values(body: &Body) -> Vec<(DefId, Span)> {
    let mut out = Vec::new();
    for b in body.reachable() {
        let block = &body.blocks[b];
        for stmt in &block.stmts {
            if let StmtKind::Assign(_, value) = &stmt.kind {
                rvalue_items(value, &mut |d| out.push((d, stmt.span)));
            }
        }
        let span = block.terminator.span;
        match &block.terminator.kind {
            TerminatorKind::Call { args, .. } => {
                for arg in args {
                    operand_item(&arg.value, &mut |d| out.push((d, span)));
                }
            }
            TerminatorKind::ClosureEnd(op) => operand_item(op, &mut |d| out.push((d, span))),
            _ => {}
        }
    }
    out
}

/// Reports each request a lambda reaches, and each durable function used as a value.
pub fn check(package: &Package, mir: &Mir) -> Vec<Diagnostic> {
    let durable = durable(package, mir);
    let name = |d: DefId| package.text(package.defs[d].name.symbol);
    let mut out = Vec::new();
    for (_, body) in mir.bodies.iter() {
        for closure in &body.closures {
            for (callee, span) in calls(body, &region(body, closure.entry)) {
                if let Some(what) = request(&callee) {
                    out.push(in_lambda(what, span));
                } else if let Some(d) = direct(&callee).filter(|d| durable.contains(d)) {
                    let what = format!("`{}`, which needs a durable frame,", name(d));
                    out.push(in_lambda(&what, span));
                }
            }
        }
        for (d, span) in values(body) {
            if durable.contains(&d) {
                out.push(Diagnostic::error(
                    codes::N0607,
                    format!(
                        "`{}` needs a durable frame, so it cannot be used as a value",
                        name(d)
                    ),
                    Label::new(span, "used as a value here"),
                    "what calls a function value has no durable frame to resume after a crash: \
                     call it by name, in a `for` loop (ADR-0033)"
                        .to_owned(),
                ));
            }
        }
    }
    out.sort_by_key(|d| (d.primary.span.file, d.primary.span.start));
    out
}
