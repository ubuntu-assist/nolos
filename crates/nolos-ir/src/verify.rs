//! The verifier (`docs/05-ir.md` §4): it re-checks the guarantees on the IR, so that no later
//! stage can break one. A failure is an internal compiler error: `nolos-check` should have
//! rejected the program first.
//!
//! Rules 1, 2, 3, 5, 6, 7, 11 and 12 run here. [`DEFERRED`] lists the others, each with the
//! roadmap item it waits for (ADR-0033 decision 16).

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::finish::{callee, linear_only, liveness, value_list};
use crate::*;

/// A rule not checked yet, and the text of the roadmap item it waits for. A test fails once
/// that item is ticked while the rule is still listed here.
pub const DEFERRED: &[(u32, &str)] = &[
    (4, "**Typestate (G3)**"),
    (8, "**Linearity (G1)**"),
    (9, "Effects + budgets (G4)"),
    (10, "**Idempotency (G5)**"),
];

struct V<'a> {
    m: &'a Module,
    f: &'a Function,
    errors: Vec<String>,
}

impl V<'_> {
    fn err(&mut self, rule: u32, text: String) {
        self.errors
            .push(format!("rule {rule}: @{}: {text}", self.f.name));
    }

    fn name(&self, v: ValueId) -> String {
        format!("%{}", self.f.value_name(v))
    }

    fn ty(&self, v: ValueId) -> Option<&Ty> {
        self.f.value_ty(v)
    }

    fn kind(&self, v: ValueId) -> Kind {
        self.ty(v).map_or(Kind::Copy, |t| self.m.kind(t))
    }

    /// Blocks control reaches from the entry, in discovery order.
    fn reachable(&self) -> Vec<usize> {
        let mut seen = vec![false; self.f.blocks.len()];
        let mut order = Vec::new();
        let mut stack = Vec::new();
        if !seen.is_empty() {
            stack.push(0);
            seen[0] = true;
        }
        while let Some(b) = stack.pop() {
            order.push(b);
            for t in self.f.blocks[b].term.targets() {
                let i = t.block as usize;
                if !seen[i] {
                    seen[i] = true;
                    stack.push(i);
                }
            }
        }
        order
    }

    /// Every block must exist. The other rules assume it.
    fn targets_exist(&mut self) -> bool {
        let n = self.f.blocks.len();
        let mut ok = n > 0;
        if n == 0 {
            self.err(1, "no blocks".to_owned());
        }
        for (i, b) in self.f.blocks.iter().enumerate() {
            for t in b.term.targets() {
                if t.block as usize >= n {
                    self.errors.push(format!(
                        "rule 1: @{}: bb{i} branches to missing bb{}",
                        self.f.name, t.block
                    ));
                    ok = false;
                }
            }
        }
        ok
    }

    /// For each block, the blocks that dominate it.
    fn dominators(&self, order: &[usize]) -> Vec<BTreeSet<usize>> {
        let n = self.f.blocks.len();
        let all: BTreeSet<usize> = order.iter().copied().collect();
        let mut preds = vec![Vec::new(); n];
        for &b in order {
            for t in self.f.blocks[b].term.targets() {
                preds[t.block as usize].push(b);
            }
        }
        let mut dom = vec![all; n];
        dom[0] = BTreeSet::from([0]);
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().filter(|&&b| b != 0) {
                let mut new: Option<BTreeSet<usize>> = None;
                for &p in &preds[b] {
                    new = Some(match new {
                        None => dom[p].clone(),
                        Some(x) => x.intersection(&dom[p]).copied().collect(),
                    });
                }
                let mut new = new.unwrap_or_default();
                new.insert(b);
                if new != dom[b] {
                    dom[b] = new;
                    changed = true;
                }
            }
        }
        dom
    }

    /// Rule 1: each value is defined once, and its definition dominates every use.
    fn ssa(&mut self, order: &[usize]) {
        let mut defs: HashMap<ValueId, Vec<(usize, i64)>> = HashMap::new();
        for (b, block) in self.f.blocks.iter().enumerate() {
            for &p in &block.params {
                defs.entry(p).or_default().push((b, -1));
            }
            for (i, inst) in block.insts.iter().enumerate() {
                for &r in &inst.results {
                    let at = i64::try_from(i).unwrap_or(i64::MAX);
                    defs.entry(r).or_default().push((b, at));
                }
            }
        }
        for (i, d) in self.f.values.iter().enumerate() {
            let v = ValueId(u32::try_from(i).unwrap_or(u32::MAX));
            match defs.get(&v).map_or(0, Vec::len) {
                0 => self.err(1, format!("%{} is never defined", d.name)),
                1 => {}
                _ => self.err(1, format!("%{} is defined twice", d.name)),
            }
        }
        let dom = self.dominators(order);
        for &b in order {
            let block = &self.f.blocks[b];
            let check = |at: i64, v: ValueId, errors: &mut Vec<String>| {
                let Some(&[(db, di)]) = defs.get(&v).map(Vec::as_slice) else {
                    return;
                };
                let fine = if db == b {
                    di < at
                } else {
                    dom[b].contains(&db)
                };
                if !fine {
                    errors.push(format!(
                        "rule 1: @{}: a use of %{} in bb{b} is not dominated by its definition",
                        self.f.name,
                        self.f.value_name(v)
                    ));
                }
            };
            let mut errors = Vec::new();
            for (i, inst) in block.insts.iter().enumerate() {
                let at = i64::try_from(i).unwrap_or(i64::MAX);
                inst.each_use(&mut |v| check(at, v, &mut errors));
            }
            block
                .term
                .each_use(&mut |v| check(i64::MAX, v, &mut errors));
            self.errors.extend(errors);
        }
    }

    fn arg_types(&mut self, block: usize, target: &Target, payload: &[Ty]) {
        let Some(to) = self.f.blocks.get(target.block as usize) else {
            return;
        };
        if to.params.len() != payload.len() + target.args.len() {
            self.err(
                2,
                format!(
                    "bb{block} passes {} values to bb{}, which takes {}",
                    payload.len() + target.args.len(),
                    target.block,
                    to.params.len()
                ),
            );
            return;
        }
        let args = payload
            .iter()
            .cloned()
            .map(Some)
            .chain(target.args.iter().map(|&a| self.ty(a).cloned()));
        let params: Vec<Option<Ty>> = to.params.iter().map(|&p| self.ty(p).cloned()).collect();
        let mismatches: Vec<String> = args
            .zip(params)
            .filter_map(|(a, p)| match (a, p) {
                (Some(a), Some(p)) if !a.same_shape(&p) => Some(format!("`{a}` for `{p}`")),
                _ => None,
            })
            .collect();
        for text in mismatches {
            self.err(2, format!("bb{block} passes {text} to bb{}", target.block));
        }
    }

    /// Rule 2 for terminators.
    fn term_types(&mut self, b: usize) {
        match &self.f.blocks[b].term {
            Term::Jump(t) => self.arg_types(b, t, &[]),
            Term::Br {
                cond,
                then,
                otherwise,
            } => {
                if self.ty(*cond).and_then(Ty::head) != Some("Bool") {
                    let name = self.name(*cond);
                    self.err(2, format!("bb{b} branches on {name}, which is not a Bool"));
                }
                self.arg_types(b, then, &[]);
                self.arg_types(b, otherwise, &[]);
            }
            Term::Switch {
                kind,
                value,
                arms,
                otherwise,
            } => {
                let Some(ty) = self.ty(*value).cloned() else {
                    return;
                };
                let head = ty.head();
                let right = match kind {
                    SwitchKind::Outcome => head == Some("Outcome"),
                    SwitchKind::Result => head == Some("Result"),
                    SwitchKind::Enum => {
                        head == Some("Option")
                            || head.is_some_and(|h| self.m.types.iter().any(|d| d.name == h))
                    }
                    SwitchKind::List => matches!(ty, Ty::List(_)),
                };
                if !right {
                    self.err(2, format!("{} on `{ty}`", kind.as_str()));
                    return;
                }
                for (name, t) in arms {
                    match self.m.payload(&ty, name) {
                        Some(payload) => self.arg_types(b, t, &payload),
                        None => self.err(2, format!("`{ty}` has no arm `{name}`")),
                    }
                }
                if let Some(t) = otherwise {
                    self.arg_types(b, t, std::slice::from_ref(&ty));
                }
                let all: &[&str] = match kind {
                    SwitchKind::Outcome => &["committed", "aborted", "unknown"],
                    SwitchKind::Result => &["ok", "err"],
                    SwitchKind::List => &["cons", "nil"],
                    SwitchKind::Enum => &[],
                };
                let covered = |n: &str| arms.iter().any(|(a, _)| a == n);
                if otherwise.is_none() && !all.iter().all(|n| covered(n)) {
                    self.err(5, format!("bb{b}: {} misses an arm", kind.as_str()));
                }
            }
            Term::Return(v) => {
                let found = match v {
                    Some(v) => self.ty(*v).cloned(),
                    None => Some(Ty::unit()),
                };
                if let Some(found) = found {
                    if !found.same_shape(&self.f.ret) {
                        let ret = self.f.ret.clone();
                        self.err(2, format!("bb{b} returns `{found}`, not `{ret}`"));
                    }
                }
            }
            Term::Unreachable => {}
        }
    }

    fn val(item: Option<&Item>) -> Option<ValueId> {
        match item {
            Some(Item::Val(v)) => Some(*v),
            _ => None,
        }
    }

    /// Rules 2 and 6 for instructions.
    fn inst_types(&mut self, inst: &Inst) {
        match inst.op {
            Op::Call => {
                let Some(name) = callee(inst) else {
                    self.err(2, "`call` without a callee".to_owned());
                    return;
                };
                let Some((params, ret, _)) = self.m.signature(name) else {
                    self.err(2, format!("call to unknown @{name}"));
                    return;
                };
                let args = match inst.items.first() {
                    Some(Item::Call(_, args)) => args.as_slice(),
                    _ => &[],
                };
                if args.len() != params.len() {
                    self.err(2, format!("@{name} takes {} arguments", params.len()));
                    return;
                }
                for (a, p) in args.iter().zip(&params) {
                    if let Item::Val(v) = a {
                        if let Some(t) = self.ty(*v).cloned() {
                            if !t.same_shape(p) {
                                self.err(2, format!("`{t}` passed to @{name} for `{p}`"));
                            }
                        }
                    }
                }
                let got = inst.results.first().and_then(|&r| self.ty(r).cloned());
                match got {
                    Some(t) if !t.same_shape(&ret) => {
                        self.err(2, format!("@{name} returns `{ret}`, not `{t}`"));
                    }
                    None if ret != Ty::unit() => {
                        self.err(2, format!("the result of @{name} is not bound"));
                    }
                    _ => {}
                }
            }
            Op::AddAmount | Op::SubAmount | Op::MergeMoney => {
                let a = Self::val(inst.items.first())
                    .and_then(|v| self.ty(v))
                    .cloned();
                let b = Self::val(inst.items.get(1))
                    .and_then(|v| self.ty(v))
                    .cloned();
                if let (Some(a), Some(b)) = (a, b) {
                    if a != b {
                        let op = inst.op.as_str();
                        self.err(2, format!("{op} on `{a}` and `{b}`"));
                    }
                }
            }
            Op::DeferSchedule => self.schedule_types(inst),
            Op::LedgerPost | Op::LedgerVoid | Op::Escalate => {
                let hold = Self::val(inst.items.first())
                    .and_then(|v| self.ty(v))
                    .cloned();
                let evidence = Self::val(inst.items.get(1))
                    .and_then(|v| self.ty(v))
                    .cloned();
                if let (Some(h), Some(e)) = (hold, evidence) {
                    let held = matches!(h.head(), Some("Hold" | "Collection"));
                    let proof = matches!(e.head(), Some("Receipt" | "Abort" | "Probe"));
                    if held && proof && h.hold() != e.hold() {
                        self.err(6, format!("`{e}` used with `{h}`"));
                    }
                }
            }
            _ => {}
        }
    }

    fn schedule_types(&mut self, inst: &Inst) {
        let Some(Item::Id(id)) = inst.items.first() else {
            self.err(2, "`defer.schedule` without a defer".to_owned());
            return;
        };
        let Some(defer) = self.m.defers.iter().find(|d| d.id.to_string() == *id) else {
            self.err(2, format!("no defer #{id}"));
            return;
        };
        for arm in [&defer.committed, &defer.aborted, &defer.timeout] {
            if !self.m.functions.iter().any(|f| f.name == *arm) {
                self.err(2, format!("defer #{id} has no arm @{arm}"));
            }
        }
        if !matches!(inst.get("probe"), Some(Item::Val(_))) {
            self.err(2, format!("defer #{id} has no probe"));
        }
        if inst.get("until").is_none() || inst.get("every").is_none() {
            self.err(2, format!("defer #{id} needs `every` and `until`"));
        }
        let Some(Item::List(captured)) = inst.get("captured") else {
            self.err(2, format!("defer #{id} has no `captured`"));
            return;
        };
        if captured.len() != defer.captured.len() {
            self.err(
                2,
                format!("defer #{id} captures the wrong number of values"),
            );
        }
    }

    /// Consumes `v`, or reports a value used twice.
    fn consume(&mut self, v: ValueId, owned: &mut BTreeSet<ValueId>, block: usize) {
        if self.kind(v) != Kind::Copy && !owned.remove(&v) {
            let name = self.name(v);
            self.err(3, format!("{name} in bb{block} was already consumed"));
        }
    }

    fn borrow(&mut self, v: ValueId, owned: &BTreeSet<ValueId>, block: usize) {
        if self.kind(v) != Kind::Copy && !owned.contains(&v) {
            let name = self.name(v);
            self.err(
                3,
                format!("{name} in bb{block} is used after being consumed"),
            );
        }
    }

    fn step(&mut self, inst: &Inst, owned: &mut BTreeSet<ValueId>, block: usize) {
        let borrow_first = inst.op == Op::RailCall;
        let mut values: Vec<(ValueId, bool)> = Vec::new();
        for item in &inst.items {
            match item {
                Item::Call(_, args) if borrow_first => {
                    for (j, a) in args.iter().enumerate() {
                        a.each_value(&mut |v| values.push((v, j > 0)));
                    }
                }
                other => other.each_value(&mut |v| values.push((v, true))),
            }
        }
        for (name, item) in &inst.named {
            if !matches!(name.as_str(), "live" | "owned" | "hold" | "key" | "request") {
                item.each_value(&mut |v| values.push((v, true)));
            }
        }
        for (v, consumes) in values {
            if consumes && !inst.op.borrows() {
                self.consume(v, owned, block);
            } else {
                self.borrow(v, owned, block);
            }
        }
        for &r in &inst.results {
            if self.kind(r) != Kind::Copy {
                owned.insert(r);
            }
        }
    }

    fn linear(&self, set: &BTreeSet<ValueId>) -> BTreeSet<ValueId> {
        set.iter()
            .copied()
            .filter(|&v| self.kind(v) == Kind::Linear)
            .collect()
    }

    /// Rule 3: a linear value is consumed exactly once on every path, and an affine one at most
    /// once. `unreachable` needs nothing: exhaustiveness proved it dead.
    fn linearity(&mut self) {
        let mut states: Vec<Option<BTreeSet<ValueId>>> = vec![None; self.f.blocks.len()];
        let entry: BTreeSet<ValueId> = self
            .f
            .params
            .iter()
            .copied()
            .filter(|&p| self.kind(p) != Kind::Copy)
            .collect();
        states[0] = Some(entry);
        let mut work = VecDeque::from([0usize]);
        let mut steps = 0usize;
        while let Some(b) = work.pop_front() {
            steps += 1;
            if steps > 64 * self.f.blocks.len().max(1) {
                self.err(3, "the ownership state does not settle".to_owned());
                return;
            }
            let Some(mut owned) = states[b].clone() else {
                continue;
            };
            let block = &self.f.blocks[b];
            for inst in &block.insts {
                self.step(inst, &mut owned, b);
            }
            let term = &block.term;
            match term {
                Term::Br { cond, .. } => self.borrow(*cond, &owned, b),
                Term::Switch { value, .. } => self.consume(*value, &mut owned, b),
                Term::Return(v) => {
                    if let Some(v) = v {
                        self.consume(*v, &mut owned, b);
                    }
                    let left = self.linear(&owned);
                    for v in left {
                        let name = self.name(v);
                        self.err(3, format!("{name} is not consumed by the return in bb{b}"));
                    }
                }
                _ => {}
            }
            for t in term.targets() {
                let mut out = owned.clone();
                for &a in &t.args {
                    self.consume(a, &mut out, b);
                }
                let to = t.block as usize;
                for &p in &self.f.blocks[to].params {
                    if self.kind(p) != Kind::Copy {
                        out.insert(p);
                    }
                }
                match &mut states[to] {
                    Some(old) if *old == out => {}
                    Some(old) => {
                        let (a, c) = (old.clone(), out.clone());
                        if self.linear(&a) != self.linear(&c) {
                            self.err(3, format!("paths into bb{to} own different linear values"));
                            continue;
                        }
                        let merged: BTreeSet<ValueId> = a.intersection(&c).copied().collect();
                        if merged != a {
                            states[to] = Some(merged);
                            work.push_back(to);
                        }
                    }
                    slot @ None => {
                        *slot = Some(out);
                        work.push_back(to);
                    }
                }
            }
        }
    }

    /// Rules 5 and 7: hold-bound outcomes are only switched on, and packed elements only reached
    /// through `switch.list`.
    fn outcomes_and_lists(&mut self, order: &[usize]) {
        for &b in order {
            let insts = &self.f.blocks[b].insts;
            for inst in insts {
                let mut uses = Vec::new();
                inst.each_use(&mut |v| uses.push(v));
                for v in uses {
                    let Some(ty) = self.ty(v).cloned() else {
                        continue;
                    };
                    let bound = ty.head() == Some("Outcome") && ty.hold().is_some();
                    if bound && !inst.op.borrows() {
                        let name = self.name(v);
                        let op = inst.op.as_str();
                        self.err(5, format!("{name} is used by {op}, not switched on"));
                    }
                    let packed = matches!(&ty, Ty::List(e) if matches!(**e, Ty::Exists(_)));
                    if packed && inst.op == Op::ListMap {
                        let name = self.name(v);
                        self.err(7, format!("list.map reads the packed elements of {name}"));
                    }
                }
            }
        }
    }

    /// Whether a named list holds exactly `want`.
    fn same_list(&self, inst: &Inst, name: &str, want: &Item) -> bool {
        inst.get(name) == Some(want)
    }

    /// Rule 11: every request is preceded by a checkpoint that saves what it must, and every
    /// call to a durable function names its frame.
    fn durability(&mut self, order: &[usize]) {
        let live = liveness(self.f);
        for &b in order {
            let insts = &self.f.blocks[b].insts;
            for (i, inst) in insts.iter().enumerate() {
                let request = matches!(inst.op, Op::RailCall | Op::ProbeStatus);
                if request {
                    if self.f.kind == FnKind::Closure {
                        let op = inst.op.as_str();
                        self.err(11, format!("{op} in a closure, which has no frame"));
                    }
                    if !self.f.durable {
                        self.err(11, "a request in a function not marked durable".to_owned());
                    }
                    let check = i.checked_sub(1).and_then(|p| insts.get(p));
                    match check {
                        Some(c) if c.op == Op::Checkpoint => self.checkpoint(c, inst),
                        _ => {
                            let op = inst.op.as_str();
                            self.err(11, format!("{op} in bb{b} has no checkpoint before it"));
                        }
                    }
                }
                if inst.op == Op::Checkpoint {
                    let want = value_list(live.after[b].get(i + 1).into_iter().flatten().copied());
                    if !self.same_list(inst, "live", &want) {
                        self.err(11, format!("a checkpoint in bb{b} saves the wrong values"));
                    }
                    if !matches!(inst.items.first(), Some(Item::Id(_))) {
                        self.err(11, format!("a checkpoint in bb{b} has no segment"));
                    }
                }
                if inst.op == Op::Call {
                    let durable = callee(inst)
                        .and_then(|n| self.m.signature(n))
                        .is_some_and(|(_, _, d)| d);
                    if durable {
                        let want = value_list(live.after[b][i].iter().copied());
                        if !matches!(inst.get("frame"), Some(Item::Id(_)))
                            || !self.same_list(inst, "live", &want)
                        {
                            self.err(11, format!("a durable call in bb{b} has a wrong frame"));
                        }
                        if !self.f.durable {
                            self.err(11, "a durable call from a function not durable".to_owned());
                        }
                    }
                }
                if matches!(inst.op, Op::Split | Op::LedgerSplitBy) {
                    let want = value_list(linear_only(self.m, self.f, &live.after[b][i]));
                    if !self.same_list(inst, "owned", &want) {
                        self.err(11, format!("a split in bb{b} lists the wrong owned values"));
                    }
                }
            }
        }
    }

    fn checkpoint(&mut self, c: &Inst, request: &Inst) {
        if request.op != Op::RailCall {
            return;
        }
        match (c.get("key"), request.get("key")) {
            (Some(a), Some(b)) if a == b => {}
            _ => self.err(
                11,
                "a checkpoint does not name the request's key".to_owned(),
            ),
        }
        let args = match request.items.first() {
            Some(Item::Call(_, args)) => args.clone(),
            _ => Vec::new(),
        };
        if c.get("request") != Some(&Item::List(args.clone())) {
            self.err(11, "a checkpoint does not name the request".to_owned());
        }
        let held = args
            .first()
            .and_then(|a| Self::val(Some(a)))
            .is_some_and(|v| matches!(self.ty(v).and_then(Ty::head), Some("Hold" | "Collection")));
        if held && c.get("hold") != args.first() {
            self.err(11, "a checkpoint does not name the hold".to_owned());
        }
    }

    /// Rule 12: an audited function journals every audited operation next to it, and no entry
    /// contains a `Pin`.
    fn audit(&mut self, order: &[usize]) {
        for &b in order {
            let insts = &self.f.blocks[b].insts;
            for (i, inst) in insts.iter().enumerate() {
                if inst.op == Op::JournalEmit {
                    let mut pins = Vec::new();
                    inst.each_use(&mut |v| {
                        if self.ty(v).is_some_and(|t| self.m.contains_pin(t)) {
                            pins.push(v);
                        }
                    });
                    for v in pins {
                        let name = self.name(v);
                        self.err(12, format!("{name} is a Pin, and is journaled"));
                    }
                }
                let Some(kind) = inst.op.audit_kind() else {
                    continue;
                };
                if !self.f.audit {
                    continue;
                }
                let journaled = |n: Option<usize>| {
                    n.and_then(|n| insts.get(n)).is_some_and(|j| {
                        j.op == Op::JournalEmit
                            && j.items.first() == Some(&Item::Word(kind.to_owned()))
                    })
                };
                let found = if inst.op == Op::RailCall {
                    journaled(i.checked_sub(2))
                } else if inst.op.audit_after() {
                    journaled(Some(i + 1))
                } else {
                    journaled(i.checked_sub(1))
                };
                if !found {
                    let op = inst.op.as_str();
                    self.err(12, format!("{op} in bb{b} has no journal entry"));
                }
            }
        }
    }
}

/// Checks `m`. Every problem found is in the list, each naming its rule.
pub fn verify(m: &Module) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for f in &m.functions {
        let mut v = V {
            m,
            f,
            errors: Vec::new(),
        };
        if v.targets_exist() {
            let order = v.reachable();
            v.ssa(&order);
            for &b in &order {
                v.term_types(b);
                for inst in &f.blocks[b].insts {
                    v.inst_types(inst);
                }
            }
            v.linearity();
            v.outcomes_and_lists(&order);
            v.durability(&order);
            v.audit(&order);
        }
        errors.append(&mut v.errors);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
