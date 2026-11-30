//! SSA construction for one [`Job`] (`docs/05-ir.md`, ADR-0033 decision 7).
//!
//! Each MIR local maps to a [`Slot`], which says where its value is now. A local with
//! projections is taken apart only when something moves out of it, and put back together only
//! when something needs it whole, so a nested pattern test that fails can rebuild what earlier
//! tests split. A block with one predecessor inherits that map. A block with several gets a
//! parameter for each local live into it, computed by [`crate::region::live_in`].

use std::collections::{BTreeSet, HashMap, HashSet};

use nolos_mir::{
    BlockId, Body, CallArg, Callee, Local, Operand, Place, Projection, Rvalue, StmtKind, StrPiece,
    TerminatorKind, UseMode,
};
use nolos_span::Span;

use crate::lower::{Cx, Job};
use crate::slots::{Env, PartKind, Parts, Shape, Slot};
use crate::*;

pub(crate) type R<T> = Result<T, String>;

/// Lowers one job.
pub(crate) fn run<'a>(cx: &mut Cx<'a>, job: Job<'a>) -> R<Function> {
    let body = job.body;
    let order = reverse_postorder(body, job.start);
    let mut preds: HashMap<BlockId, usize> = HashMap::new();
    for &b in &order {
        for s in body.blocks[b].terminator.kind.successors() {
            *preds.entry(s).or_default() += 1;
        }
    }
    let live = live_in(body, &order);
    let ret = job.ret.clone().unwrap_or_else(Ty::unit);
    let mut me = Lower {
        cx,
        body,
        name: job.name.clone(),
        audit: job.audit,
        preds,
        live,
        ir: HashMap::new(),
        joins: HashMap::new(),
        env_in: HashMap::new(),
        skip: HashSet::new(),
        env: Env::new(),
        cur: 0,
        used: HashSet::new(),
        f: Function {
            kind: job.kind,
            name: job.name.clone(),
            params: Vec::new(),
            ret,
            deadline: job.deadline.clone(),
            wcet_ms: None,
            effects: BTreeSet::new(),
            durable: false,
            audit: job.audit,
            values: Vec::new(),
            blocks: Vec::new(),
        },
    };
    me.new_block();
    me.ir.insert(job.start, 0);
    for &l in &job.params {
        let t = me.local_ty(l)?;
        let v = me.fresh_for(l, t);
        me.f.params.push(v);
        me.f.blocks[0].params.push(v);
        me.env.insert(l, Slot::Val(v));
    }
    if let Some((outcome, variant)) = &job.arm {
        let ty = me.local_ty(*outcome)?;
        let arm = variant.to_lowercase();
        let tys = if arm == "timeout" {
            Vec::new()
        } else {
            me.cx
                .module
                .payload(&ty, &arm)
                .ok_or_else(|| format!("no payload for arm `{arm}` of `{ty}`"))?
        };
        let mut fields = Vec::new();
        for t in tys {
            let v = me.fresh("payload", t);
            me.f.params.push(v);
            me.f.blocks[0].params.push(v);
            fields.push(Some(Slot::Val(v)));
        }
        let names = (0..fields.len()).map(|i| i.to_string()).collect();
        me.env.insert(
            *outcome,
            Slot::Parts(Parts {
                ty,
                kind: PartKind::Variant(variant.clone()),
                names,
                fields,
            }),
        );
    }
    let entry_env = std::mem::take(&mut me.env);
    me.env_in.insert(job.start, entry_env);
    me.walk(&order)?;
    Ok(me.f)
}

fn reverse_postorder(body: &Body, start: BlockId) -> Vec<BlockId> {
    let mut seen = HashSet::from([start]);
    let mut stack = vec![(start, 0)];
    let mut post = Vec::new();
    while let Some(top) = stack.last_mut() {
        let (b, i) = *top;
        let succ = body.blocks[b].terminator.kind.successors();
        if let Some(&s) = succ.get(i) {
            top.1 += 1;
            if seen.insert(s) {
                stack.push((s, 0));
            }
        } else {
            post.push(b);
            stack.pop();
        }
    }
    post.reverse();
    post
}

fn operand_local(op: &Operand, out: &mut BTreeSet<Local>) {
    if let Operand::Place(p, _) = op {
        out.insert(p.local);
    }
}

fn args_locals(args: &[CallArg], out: &mut BTreeSet<Local>) {
    for a in args {
        operand_local(&a.value, out);
    }
}

fn rvalue_locals(body: &Body, value: &Rvalue, out: &mut BTreeSet<Local>) {
    match value {
        Rvalue::Use(a) | Rvalue::Unary(_, a) => operand_local(a, out),
        Rvalue::Binary(_, a, b) => {
            operand_local(a, out);
            operand_local(b, out);
        }
        Rvalue::Tuple(ops) | Rvalue::List(ops) | Rvalue::Variant(_, ops) => {
            ops.iter().for_each(|o| operand_local(o, out));
        }
        Rvalue::Str(pieces) => {
            for p in pieces {
                if let StrPiece::Value(o) = p {
                    operand_local(o, out);
                }
            }
        }
        Rvalue::Closure(id) => {
            if let Some(c) = body.closures.get(*id) {
                out.extend(c.captures.iter().map(|c| c.local));
            }
        }
    }
}

/// The locals live into each block of `order`: read before being assigned.
fn live_in(body: &Body, order: &[BlockId]) -> HashMap<BlockId, BTreeSet<Local>> {
    let mut live: HashMap<BlockId, BTreeSet<Local>> = HashMap::new();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().rev() {
            let block = &body.blocks[b];
            let mut set = BTreeSet::new();
            for s in block.terminator.kind.successors() {
                if let Some(x) = live.get(&s) {
                    set.extend(x.iter().copied());
                }
            }
            match &block.terminator.kind {
                TerminatorKind::Call {
                    callee, args, dest, ..
                } => {
                    if dest.projection.is_empty() {
                        set.remove(&dest.local);
                    }
                    args_locals(args, &mut set);
                    if let Callee::Value(op) = callee {
                        operand_local(op, &mut set);
                    }
                }
                TerminatorKind::Branch { cond, .. } => operand_local(cond, &mut set),
                TerminatorKind::Switch { place, .. } => {
                    set.insert(place.local);
                }
                TerminatorKind::Return => {
                    set.insert(body.ret);
                }
                TerminatorKind::ClosureEnd(op) => operand_local(op, &mut set),
                TerminatorKind::Defer { id, .. } => {
                    if let Some(d) = body.defers.get(*id) {
                        operand_local(&d.probe, &mut set);
                        args_locals(&d.header, &mut set);
                        set.extend(d.captures.iter().map(|c| c.local));
                    }
                }
                _ => {}
            }
            for stmt in block.stmts.iter().rev() {
                match &stmt.kind {
                    StmtKind::Assign(place, value) => {
                        if place.projection.is_empty() {
                            set.remove(&place.local);
                        } else {
                            set.insert(place.local);
                        }
                        rvalue_locals(body, value, &mut set);
                    }
                    StmtKind::Use(place, _) => {
                        set.insert(place.local);
                    }
                    StmtKind::StorageDead(_) => {}
                }
            }
            if live.get(&b) != Some(&set) {
                live.insert(b, set);
                changed = true;
            }
        }
    }
    live
}

pub(crate) struct Lower<'c, 'a> {
    pub(crate) cx: &'c mut Cx<'a>,
    pub(crate) body: &'a Body,
    pub(crate) name: String,
    pub(crate) audit: bool,
    pub(crate) preds: HashMap<BlockId, usize>,
    pub(crate) live: HashMap<BlockId, BTreeSet<Local>>,
    /// The IR block of a MIR block, once something branches to it.
    pub(crate) ir: HashMap<BlockId, u32>,
    /// The parameters of a block with several predecessors.
    pub(crate) joins: HashMap<BlockId, Vec<(Local, Shape)>>,
    pub(crate) env_in: HashMap<BlockId, Env>,
    /// Blocks already handled by what precedes them: the `Switch` after `list.next`.
    pub(crate) skip: HashSet<BlockId>,
    pub(crate) env: Env,
    pub(crate) cur: u32,
    pub(crate) used: HashSet<String>,
    pub(crate) f: Function,
}

impl<'a> Lower<'_, 'a> {
    pub(crate) fn new_block(&mut self) -> u32 {
        let id = u32::try_from(self.f.blocks.len()).unwrap_or(u32::MAX);
        self.f.blocks.push(Block {
            params: Vec::new(),
            insts: Vec::new(),
            term: Term::Unreachable,
        });
        id
    }

    pub(crate) fn block_mut(&mut self, id: u32) -> R<&mut Block> {
        self.f
            .blocks
            .get_mut(id as usize)
            .ok_or_else(|| format!("no block {id}"))
    }

    pub(crate) fn fresh(&mut self, hint: &str, ty: Ty) -> ValueId {
        let mut name = hint.to_owned();
        let mut n = 0;
        while !self.used.insert(name.clone()) {
            n += 1;
            name = format!("{hint}.{n}");
        }
        let id = ValueId(u32::try_from(self.f.values.len()).unwrap_or(u32::MAX));
        self.f.values.push(ValueData { name, ty: Some(ty) });
        id
    }

    pub(crate) fn fresh_for(&mut self, l: Local, ty: Ty) -> ValueId {
        let hint = self.hint(l);
        self.fresh(&hint, ty)
    }

    pub(crate) fn hint(&self, l: Local) -> String {
        match &self.body.locals[l].name {
            Some(n) => n.clone(),
            None => format!("t{}", l.into_raw().into_u32()),
        }
    }

    pub(crate) fn local_ty(&mut self, l: Local) -> R<Ty> {
        self.cx.ty(self.body.locals[l].ty)
    }

    pub(crate) fn value_ty(&self, v: ValueId) -> R<Ty> {
        self.f
            .value_ty(v)
            .cloned()
            .ok_or_else(|| "a value has no type".to_owned())
    }

    pub(crate) fn emit(
        &mut self,
        op: Op,
        items: Vec<Item>,
        named: Vec<(String, Item)>,
        span: Span,
    ) -> R<()> {
        self.emit_into(Vec::new(), op, items, named, span)
    }

    pub(crate) fn emit_into(
        &mut self,
        results: Vec<ValueId>,
        op: Op,
        items: Vec<Item>,
        named: Vec<(String, Item)>,
        span: Span,
    ) -> R<()> {
        let cur = self.cur;
        self.block_mut(cur)?.insts.push(Inst {
            results,
            op,
            items,
            named,
            span: SpanTag(Some(span)),
        });
        Ok(())
    }

    pub(crate) fn emit_value(
        &mut self,
        hint: &str,
        ty: Ty,
        op: Op,
        items: Vec<Item>,
        span: Span,
    ) -> R<ValueId> {
        let v = self.fresh(hint, ty);
        self.emit_into(vec![v], op, items, Vec::new(), span)?;
        Ok(v)
    }

    /// The target for an edge to `to`, from the current block with the current map.
    pub(crate) fn edge(&mut self, to: BlockId, span: Span) -> R<Target> {
        if self.preds.get(&to).copied().unwrap_or(0) <= 1 {
            let block = self.new_block();
            self.ir.insert(to, block);
            self.env_in.insert(to, self.env.clone());
            return Ok(Target {
                block,
                args: Vec::new(),
            });
        }
        if !self.ir.contains_key(&to) {
            let block = self.new_block();
            self.ir.insert(to, block);
            let locals: Vec<Local> = self
                .live
                .get(&to)
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            let mut params = Vec::new();
            let mut env = Env::new();
            for l in locals {
                let slot = self
                    .env
                    .get(&l)
                    .cloned()
                    .ok_or_else(|| format!("local {l:?} is live into a join with no value"))?;
                let shape = Self::shape_of(&slot);
                let rebuilt = self.rebuild(block, l, &slot, &shape)?;
                env.insert(l, rebuilt);
                params.push((l, shape));
            }
            self.env_in.insert(to, env);
            self.joins.insert(to, params);
        }
        let block = self.ir.get(&to).copied().ok_or("no join block")?;
        let params = self.joins.get(&to).cloned().ok_or("no join parameters")?;
        let mut args = Vec::new();
        for (l, shape) in &params {
            let slot = self
                .env
                .get(l)
                .cloned()
                .ok_or_else(|| format!("local {l:?} has no value at a join"))?;
            let mut mine = Vec::new();
            self.pass(&slot, shape, &mut mine, span)?;
            if let ([v], Shape::Whole) = (mine.as_slice(), shape) {
                self.env.insert(*l, Slot::Val(*v));
            }
            args.extend(mine);
        }
        Ok(Target { block, args })
    }

    /// A branch that binds `params` first. With one predecessor the target is `to` itself;
    /// otherwise a landing block binds them and jumps.
    pub(crate) fn arm_edge(
        &mut self,
        to: BlockId,
        params: Vec<ValueId>,
        bind: impl FnOnce(&mut Self) -> R<()>,
        span: Span,
    ) -> R<Target> {
        let block = self.new_block();
        self.block_mut(block)?.params = params;
        bind(self)?;
        if self.preds.get(&to).copied().unwrap_or(0) <= 1 {
            self.ir.insert(to, block);
            self.env_in.insert(to, self.env.clone());
        } else {
            let from = std::mem::replace(&mut self.cur, block);
            let t = self.edge(to, span)?;
            self.block_mut(block)?.term = Term::Jump(t);
            self.cur = from;
        }
        Ok(Target {
            block,
            args: Vec::new(),
        })
    }

    /// The name a payload is bound to in `to`, for readable output.
    pub(crate) fn payload_hint(&self, to: BlockId, place: &Place, name: &str, i: u32) -> String {
        let wanted = place.project(Projection::Variant(name.to_owned(), i));
        for stmt in &self.body.blocks[to].stmts {
            if let StmtKind::Assign(dest, Rvalue::Use(Operand::Place(p, _))) = &stmt.kind {
                if *p == wanted {
                    return self.hint(dest.local);
                }
            }
        }
        "payload".to_owned()
    }

    pub(crate) fn switch(
        &mut self,
        place: &Place,
        arms: &[(String, BlockId)],
        otherwise: Option<BlockId>,
        span: Span,
    ) -> R<Option<BlockId>> {
        if let Some(name) = self.known_variant(place) {
            let found = arms.iter().find(|(n, _)| *n == name).map(|(_, b)| *b);
            let to = found
                .or(otherwise)
                .ok_or_else(|| format!("no arm for `{name}`"))?;
            return self.goto(to, span);
        }
        let slot = self.use_place(place, UseMode::Move, span)?;
        let value = self.whole(&slot, span)?;
        let ty = self.value_ty(value)?;
        let kind = match ty.head() {
            Some("Outcome") => SwitchKind::Outcome,
            Some("Result") => SwitchKind::Result,
            _ => SwitchKind::Enum,
        };
        let base = self.env.clone();
        let mut out = Vec::new();
        for (name, to) in arms {
            self.env = base.clone();
            let arm = match kind {
                SwitchKind::Enum | SwitchKind::List => name.clone(),
                _ => name.to_lowercase(),
            };
            let tys = self
                .cx
                .module
                .payload(&ty, &arm)
                .ok_or_else(|| format!("no arm `{arm}` on `{ty}`"))?;
            let mut params = Vec::new();
            for (i, t) in tys.iter().enumerate() {
                let index = u32::try_from(i).unwrap_or(u32::MAX);
                let hint = self.payload_hint(*to, place, name, index);
                params.push(self.fresh(&hint, t.clone()));
            }
            let parts = Slot::Parts(Parts {
                ty: ty.clone(),
                kind: PartKind::Variant(name.clone()),
                names: (0..params.len()).map(|i| i.to_string()).collect(),
                fields: params.iter().map(|&p| Some(Slot::Val(p))).collect(),
            });
            let target = self.arm_edge(*to, params, |me| me.put(place, parts), span)?;
            out.push((arm, target));
        }
        let otherwise = match otherwise {
            Some(to) => {
                self.env = base.clone();
                let whole = self.fresh("whole", ty.clone());
                let bind = |me: &mut Self| me.put(place, Slot::Val(whole));
                Some(self.arm_edge(to, vec![whole], bind, span)?)
            }
            None => None,
        };
        self.env = base;
        let cur = self.cur;
        self.block_mut(cur)?.term = Term::Switch {
            kind,
            value,
            arms: out,
            otherwise,
        };
        Ok(None)
    }

    /// `list.next` and the `Switch` after it are one `switch.list` (ADR-0033 decision 8).
    pub(crate) fn list_next(
        &mut self,
        list: &Place,
        dest: &Place,
        target: BlockId,
        span: Span,
    ) -> R<Option<BlockId>> {
        let TerminatorKind::Switch { arms, .. } = &self.body.blocks[target].terminator.kind else {
            return Err("`list.next` is not followed by a switch".to_owned());
        };
        let (mut some, mut none) = (None, None);
        for (name, block) in arms {
            match name.as_str() {
                "Some" => some = Some(*block),
                "None" => none = Some(*block),
                _ => {}
            }
        }
        let (some, none) = some.zip(none).ok_or("`list.next` needs both arms")?;
        self.skip.insert(target);
        let slot = self.use_place(list, UseMode::Move, span)?;
        let value = self.whole(&slot, span)?;
        let list_ty = self.value_ty(value)?;
        let option = self.local_ty(dest.local)?;
        let elem = self
            .cx
            .module
            .payload(&option, "Some")
            .and_then(|mut v| v.pop())
            .ok_or("`list.next` result is not an Option")?;
        let base = self.env.clone();

        let item = self.fresh("item", elem);
        let rest = self.fresh("rest", list_ty);
        let opt = |fields: Vec<Option<Slot>>, name: &str| {
            Slot::Parts(Parts {
                ty: option.clone(),
                kind: PartKind::Variant(name.to_owned()),
                names: (0..fields.len()).map(|i| i.to_string()).collect(),
                fields,
            })
        };
        let (list_local, dest_place) = (list.local, dest.clone());
        let found = opt(vec![Some(Slot::Val(item))], "Some");
        let cons = self.arm_edge(
            some,
            vec![item, rest],
            |me| {
                me.env.insert(list_local, Slot::Val(rest));
                me.put(&dest_place, found)
            },
            span,
        )?;
        self.env = base.clone();
        let empty = opt(Vec::new(), "None");
        let dest_place = dest.clone();
        let nil = self.arm_edge(none, Vec::new(), |me| me.put(&dest_place, empty), span)?;
        self.env = base;
        let cur = self.cur;
        self.block_mut(cur)?.term = Term::Switch {
            kind: SwitchKind::List,
            value,
            arms: vec![("cons".to_owned(), cons), ("nil".to_owned(), nil)],
            otherwise: None,
        };
        Ok(None)
    }

    /// Continues at `to`: in this block if it has no other predecessor.
    pub(crate) fn goto(&mut self, to: BlockId, span: Span) -> R<Option<BlockId>> {
        if self.preds.get(&to).copied().unwrap_or(0) <= 1 {
            return Ok(Some(to));
        }
        let t = self.edge(to, span)?;
        let cur = self.cur;
        self.block_mut(cur)?.term = Term::Jump(t);
        Ok(None)
    }

    pub(crate) fn terminate(&mut self, b: BlockId) -> R<Option<BlockId>> {
        let body: &'a Body = self.body;
        let term = &body.blocks[b].terminator;
        let span = term.span;
        match &term.kind {
            TerminatorKind::Goto(to) => self.goto(*to, span),
            TerminatorKind::Branch {
                cond,
                then,
                otherwise,
            } => {
                let cond = match self.operand(cond, span)? {
                    Item::Val(v) => v,
                    _ => return Err("a branch on a constant".to_owned()),
                };
                let then = self.edge(*then, span)?;
                let otherwise = self.edge(*otherwise, span)?;
                let cur = self.cur;
                self.block_mut(cur)?.term = Term::Br {
                    cond,
                    then,
                    otherwise,
                };
                Ok(None)
            }
            TerminatorKind::Switch {
                place,
                arms,
                otherwise,
            } => self.switch(place, arms, *otherwise, span),
            TerminatorKind::Return => {
                let slot = self
                    .env
                    .remove(&body.ret)
                    .ok_or("the result has no value")?;
                self.finish_with(&slot, span)
            }
            TerminatorKind::ClosureEnd(op) => {
                let slot = match self.operand(op, span)? {
                    Item::Val(v) => Slot::Val(v),
                    _ => Slot::Unit,
                };
                self.f.ret = self.slot_ty(&slot)?;
                self.finish_with(&slot, span)
            }
            TerminatorKind::DeferEnd => self.finish_with(&Slot::Unit, span),
            TerminatorKind::Call {
                callee: Callee::ListNext,
                args,
                dest,
                target,
            } => match args.first().map(|a| &a.value) {
                Some(Operand::Place(list, _)) => self.list_next(list, dest, *target, span),
                _ => Err("`list.next` takes a list".to_owned()),
            },
            TerminatorKind::Call {
                callee,
                args,
                dest,
                target,
            } => {
                self.call(callee, args, dest, span)?;
                self.goto(*target, span)
            }
            TerminatorKind::Defer { id, target } => {
                let defer = body.defers.get(*id).ok_or("no such defer")?;
                self.schedule(defer)?;
                self.goto(*target, span)
            }
            TerminatorKind::Unreachable => Ok(None),
            TerminatorKind::Unset => Err("a block has no terminator".to_owned()),
        }
    }

    pub(crate) fn finish_with(&mut self, slot: &Slot, span: Span) -> R<Option<BlockId>> {
        let term = match slot {
            Slot::Unit => Term::Return(None),
            other => Term::Return(Some(self.whole(other, span)?)),
        };
        let cur = self.cur;
        self.block_mut(cur)?.term = term;
        Ok(None)
    }

    pub(crate) fn stmts(&mut self, b: BlockId) -> R<()> {
        let body: &'a Body = self.body;
        for stmt in &body.blocks[b].stmts {
            match &stmt.kind {
                StmtKind::Assign(dest, value) => self.assign(dest, value, stmt.span)?,
                // A `Move` ends a value whose last use the IR has already made: the list a
                // `switch.list` consumed. Nothing is emitted.
                StmtKind::Use(place, UseMode::Move) if place.projection.is_empty() => {
                    self.env.remove(&place.local);
                }
                StmtKind::Use(..) | StmtKind::StorageDead(_) => {}
            }
        }
        Ok(())
    }

    pub(crate) fn walk(&mut self, order: &[BlockId]) -> R<()> {
        let mut done = HashSet::new();
        for &start in order {
            if done.contains(&start) || self.skip.contains(&start) {
                continue;
            }
            self.cur = self
                .ir
                .get(&start)
                .copied()
                .ok_or_else(|| format!("{start:?} has no IR block"))?;
            self.env = self
                .env_in
                .remove(&start)
                .ok_or_else(|| format!("{start:?} has no values"))?;
            let mut b = start;
            loop {
                done.insert(b);
                self.stmts(b)?;
                match self.terminate(b)? {
                    Some(next) => b = next,
                    None => break,
                }
            }
        }
        Ok(())
    }
}
