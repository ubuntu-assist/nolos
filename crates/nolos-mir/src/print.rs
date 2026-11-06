//! A debug printer, for snapshots. Blocks are numbered in source order, skipping dead ones:
//!
//! ```text
//! flow p2p(_1: Wallet) -> Result<(), Insufficient> {
//!   let _5: Hold<XAF, ι3>  // hold
//!   bb0:
//!     _6 = copy _3
//!     call method reserve(copy _1, copy _6, expires = 120s) -> _7, bb1
//! }
//! ```

use std::collections::HashMap;
use std::fmt::Write;

use nolos_hir::{res_text, DefKind, ModuleInfo, Package, Res};
use nolos_syntax::quote_if_needed;
use nolos_typeck::type_text;
use nolos_types::TyCtxt;

use crate::*;

/// Prints the MIR of every flow and fn of `module`.
pub fn print_module(mir: &Mir, package: &Package, tcx: &TyCtxt, module: &ModuleInfo) -> String {
    let mut out = String::new();
    for &def in &module.items {
        let data = &package.defs[def];
        let (head, sig) = match &data.kind {
            DefKind::Flow(sig) => ("flow", sig),
            DefKind::Fn(sig) => ("fn", sig),
            _ => continue,
        };
        let Some(body) = mir.bodies.get(sig.body) else {
            continue;
        };
        let name = package.text(data.name.symbol);
        Printer::new(body, package, tcx).body(head, name, &mut out);
    }
    out
}

struct Printer<'a> {
    b: &'a Body,
    p: &'a Package,
    tcx: &'a TyCtxt,
    numbers: HashMap<BlockId, usize>,
    order: Vec<BlockId>,
}

fn local(l: Local) -> String {
    format!("_{}", l.into_raw().into_u32())
}

fn place(p: &Place) -> String {
    let mut out = local(p.local);
    for step in &p.projection {
        match step {
            Projection::Field(f) => {
                out.push('.');
                out.push_str(f);
            }
            Projection::Tuple(i) => {
                let _ = write!(out, ".{i}");
            }
            Projection::Variant(v, i) => {
                let _ = write!(out, ".{v}.{i}");
            }
        }
    }
    out
}

fn mode(m: UseMode) -> &'static str {
    match m {
        UseMode::Move => "move",
        UseMode::Copy => "copy",
        UseMode::Read => "read",
    }
}

impl<'a> Printer<'a> {
    fn new(b: &'a Body, p: &'a Package, tcx: &'a TyCtxt) -> Self {
        let mut order = b.reachable();
        order.sort_by_key(|id| id.into_raw().into_u32());
        let numbers = order.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        Self {
            b,
            p,
            tcx,
            numbers,
            order,
        }
    }

    fn block(&self, id: BlockId) -> String {
        match self.numbers.get(&id) {
            Some(n) => format!("bb{n}"),
            None => "bb?".to_owned(),
        }
    }

    fn ty(&self, l: Local) -> String {
        type_text(self.tcx, self.p, self.b.locals[l].ty)
    }

    fn operand(&self, op: &Operand) -> String {
        match op {
            Operand::Place(p, m) => format!("{} {}", mode(*m), place(p)),
            Operand::Lit(lit) => quote_if_needed(self.p.text(lit.text)),
            Operand::Item(res, tail) => {
                let mut out = res_text(self.p, *res);
                for t in tail {
                    out.push_str("::");
                    out.push_str(t);
                }
                out
            }
        }
    }

    fn operands(&self, ops: &[Operand]) -> String {
        let all: Vec<String> = ops.iter().map(|o| self.operand(o)).collect();
        all.join(", ")
    }

    fn args(&self, args: &[CallArg]) -> String {
        let all: Vec<String> = args
            .iter()
            .map(|a| match &a.name {
                Some(n) => format!("{n} = {}", self.operand(&a.value)),
                None => self.operand(&a.value),
            })
            .collect();
        all.join(", ")
    }

    fn rvalue(&self, r: &Rvalue) -> String {
        match r {
            Rvalue::Use(op) => self.operand(op),
            Rvalue::Str(pieces) => {
                let all: Vec<String> = pieces
                    .iter()
                    .map(|p| match p {
                        StrPiece::Text(t) => format!("{t:?}"),
                        StrPiece::Value(op) => format!("{{{}}}", self.operand(op)),
                    })
                    .collect();
                format!("str[{}]", all.join(", "))
            }
            Rvalue::Binary(op, a, b) => {
                format!("{} {} {}", self.operand(a), op.as_str(), self.operand(b))
            }
            Rvalue::Unary(op, a) => format!("{}{}", op.as_str(), self.operand(a)),
            Rvalue::Tuple(ops) => format!("({})", self.operands(ops)),
            Rvalue::List(ops) => format!("[{}]", self.operands(ops)),
            Rvalue::Variant(name, ops) if ops.is_empty() => name.clone(),
            Rvalue::Variant(name, ops) => format!("{name}({})", self.operands(ops)),
            Rvalue::Closure(id) => format!("closure#{id}"),
        }
    }

    fn callee(&self, c: &Callee) -> String {
        match c {
            Callee::Def(d) => res_text(self.p, Res::Def(*d)),
            Callee::Rail(d, op) => format!("rail {}::{op}", res_text(self.p, Res::Def(*d))),
            Callee::Method(name) => format!("method {name}"),
            Callee::Static(ty, name) => format!("static {ty}::{name}"),
            Callee::Prelude(name) => format!("prelude {name}"),
            Callee::Builtin(path) => format!("builtin {path}"),
            Callee::Escalate => "escalate".to_owned(),
            Callee::ListNext => "list.next".to_owned(),
            Callee::Value(op) => self.operand(op),
        }
    }

    fn terminator(&self, t: &TerminatorKind) -> String {
        match t {
            TerminatorKind::Goto(b) => format!("goto {}", self.block(*b)),
            TerminatorKind::Branch {
                cond,
                then,
                otherwise,
            } => format!(
                "branch {} [true: {}, false: {}]",
                self.operand(cond),
                self.block(*then),
                self.block(*otherwise)
            ),
            TerminatorKind::Switch {
                place: p,
                arms,
                otherwise,
            } => {
                let mut all: Vec<String> = arms
                    .iter()
                    .map(|(name, b)| format!("{name}: {}", self.block(*b)))
                    .collect();
                if let Some(b) = otherwise {
                    all.push(format!("otherwise: {}", self.block(*b)));
                }
                format!("switch {} [{}]", place(p), all.join(", "))
            }
            TerminatorKind::Return => "return".to_owned(),
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
            } => format!(
                "call {}({}) -> {}, {}",
                self.callee(callee),
                self.args(args),
                place(dest),
                self.block(*target)
            ),
            TerminatorKind::Defer { id, target } => {
                format!("defer#{id} -> {}", self.block(*target))
            }
            TerminatorKind::DeferEnd => "defer_end".to_owned(),
            TerminatorKind::ClosureEnd(op) => format!("closure_end {}", self.operand(op)),
            TerminatorKind::Unreachable => "unreachable".to_owned(),
            TerminatorKind::Unset => "<unset>".to_owned(),
        }
    }

    fn captures(&self, captures: &[Capture]) -> String {
        let all: Vec<String> = captures
            .iter()
            .map(|c| format!("{} {}", mode(c.mode), local(c.local)))
            .collect();
        all.join(", ")
    }

    fn body(&self, head: &str, name: &str, out: &mut String) {
        let params: Vec<String> = self
            .b
            .params
            .iter()
            .map(|&l| format!("{}: {}", local(l), self.ty(l)))
            .collect();
        let _ = writeln!(
            out,
            "{head} {name}({}) -> {} {{",
            params.join(", "),
            self.ty(self.b.ret)
        );
        for (l, data) in self.b.locals.iter() {
            if self.b.params.contains(&l) {
                continue;
            }
            let _ = write!(out, "  let {}: {}", local(l), self.ty(l));
            if let Some(name) = &data.name {
                let _ = write!(out, "  // {name}");
                if let Some(hidden) = data.shadows {
                    let _ = write!(out, ", shadows {}", local(hidden));
                }
            }
            out.push('\n');
        }
        for (id, d) in self.b.defers.iter().enumerate() {
            let _ = writeln!(
                out,
                "  defer#{id}: probe {}, header [{}], captures [{}], outcome {}, entry {}",
                self.operand(&d.probe),
                self.args(&d.header),
                self.captures(&d.captures),
                local(d.outcome),
                self.block(d.entry)
            );
        }
        for (id, c) in self.b.closures.iter().enumerate() {
            let _ = writeln!(
                out,
                "  closure#{id}: param {}, captures [{}], entry {}",
                local(c.param),
                self.captures(&c.captures),
                self.block(c.entry)
            );
        }
        for &id in &self.order {
            let block = &self.b.blocks[id];
            let _ = writeln!(out, "  {}:", self.block(id));
            for stmt in &block.stmts {
                let text = match &stmt.kind {
                    StmtKind::Assign(p, r) => format!("{} = {}", place(p), self.rvalue(r)),
                    StmtKind::Use(p, m) => format!("use {} {}", mode(*m), place(p)),
                    StmtKind::StorageDead(l) => format!("dead {}", local(*l)),
                };
                let _ = writeln!(out, "    {text}");
            }
            let _ = writeln!(out, "    {}", self.terminator(&block.terminator.kind));
        }
        out.push_str("}\n\n");
    }
}
