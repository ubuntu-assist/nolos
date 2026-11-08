//! N0701: the call graph has no cycles (ADR-0006, ADR-0033). Budgets and durable frames both
//! rely on it: a call stack has a static bound.
//!
//! The graph comes from MIR. A call is an edge, and so is a function used as a value, because
//! that function may then be called. Lambdas and `defer` arms belong to the body that contains
//! them.

use std::collections::{HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, DefKind, Package, Res};
use nolos_mir::*;
use nolos_span::Span;

/// The functions a body uses, in order of first use, with where.
fn uses(body: &Body, package: &Package) -> Vec<(DefId, Span)> {
    let mut out: Vec<(DefId, Span)> = Vec::new();
    let mut add = |d: DefId, span: Span| {
        let callable = matches!(package.defs[d].kind, DefKind::Flow(_) | DefKind::Fn(_));
        if callable && !out.iter().any(|(seen, _)| *seen == d) {
            out.push((d, span));
        }
    };
    for id in body.reachable() {
        let block = &body.blocks[id];
        for stmt in &block.stmts {
            if let StmtKind::Assign(_, value) = &stmt.kind {
                rvalue_items(value, &mut |d| add(d, stmt.span));
            }
        }
        let span = block.terminator.span;
        match &block.terminator.kind {
            TerminatorKind::Call { callee, args, .. } => {
                match callee {
                    Callee::Def(d) => add(*d, span),
                    Callee::Value(op) => operand_item(op, &mut |d| add(d, span)),
                    _ => {}
                }
                for arg in args {
                    operand_item(&arg.value, &mut |d| add(d, span));
                }
            }
            TerminatorKind::ClosureEnd(op) => operand_item(op, &mut |d| add(d, span)),
            _ => {}
        }
    }
    out
}

pub(crate) fn operand_item(op: &Operand, f: &mut dyn FnMut(DefId)) {
    if let Operand::Item(Res::Def(d), tail) = op {
        if tail.is_empty() {
            f(*d);
        }
    }
}

pub(crate) fn rvalue_items(value: &Rvalue, f: &mut dyn FnMut(DefId)) {
    match value {
        Rvalue::Use(a) | Rvalue::Unary(_, a) => operand_item(a, f),
        Rvalue::Binary(_, a, b) => {
            operand_item(a, f);
            operand_item(b, f);
        }
        Rvalue::Tuple(ops) | Rvalue::List(ops) | Rvalue::Variant(_, ops) => {
            for op in ops {
                operand_item(op, f);
            }
        }
        Rvalue::Str(pieces) => {
            for piece in pieces {
                if let StrPiece::Value(op) = piece {
                    operand_item(op, f);
                }
            }
        }
        Rvalue::Closure(_) => {}
    }
}

/// The depth-first search: `path` is the stack of functions being visited.
struct Search<'a> {
    graph: &'a HashMap<DefId, Vec<(DefId, Span)>>,
    package: &'a Package,
    done: HashSet<DefId>,
    path: Vec<DefId>,
    out: Vec<Diagnostic>,
}

impl Search<'_> {
    fn name(&self, d: DefId) -> &str {
        self.package.text(self.package.defs[d].name.symbol)
    }

    fn visit(&mut self, def: DefId) {
        self.path.push(def);
        let edges = self.graph.get(&def).cloned().unwrap_or_default();
        for (callee, span) in edges {
            if let Some(start) = self.path.iter().position(|&d| d == callee) {
                let mut names: Vec<String> = self.path[start..]
                    .iter()
                    .map(|&d| format!("`{}`", self.name(d)))
                    .collect();
                names.push(format!("`{}`", self.name(callee)));
                self.out.push(Diagnostic::error(
                    codes::N0701,
                    "recursion is not allowed in Nolos".to_owned(),
                    Label::new(span, "this call closes a cycle"),
                    format!(
                        "the cycle is {}: every call stack must have a static bound, so use \
                         `for` over a finite list (ADR-0006)",
                        names.join(" -> ")
                    ),
                ));
            } else if !self.done.contains(&callee) {
                self.visit(callee);
            }
        }
        self.path.pop();
        self.done.insert(def);
    }
}

/// Reports each cycle of the call graph once, at the call that closes it.
pub fn check(package: &Package, mir: &Mir) -> Vec<Diagnostic> {
    let mut graph = HashMap::new();
    let mut order = Vec::new();
    for (_, body) in mir.bodies.iter() {
        graph.insert(body.owner, uses(body, package));
        order.push(body.owner);
    }
    let mut search = Search {
        graph: &graph,
        package,
        done: HashSet::new(),
        path: Vec::new(),
        out: Vec::new(),
    };
    for def in order {
        if !search.done.contains(&def) {
            search.visit(def);
        }
    }
    search.out
}
