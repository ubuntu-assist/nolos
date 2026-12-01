//! The verifier (`docs/05-ir.md` §4): it re-checks the guarantees on the IR, so that no later
//! stage can break one. A failure is an internal compiler error: `nolos-check` should have
//! rejected the program first.
//!
//! Rules 1 to 12 run here, with rule 2's instructions in [`crate::inst_types`], rule 4 in
//! [`crate::typestate`] (ADR-0042), rule 8 in [`crate::pending`] (ADR-0041) and rule 10 in
//! [`crate::idem`] (ADR-0039). Rule 9's reconciliation-context part runs since G4 (ADR-0051).
//! [`DEFERRED`] lists any rule still waiting, with the roadmap item it waits for (ADR-0033
//! decision 16); it is empty now.

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::finish::{callee, linear_only, liveness, own_effects, reached, value_list};
use crate::*;

/// A rule, or part of one, not checked yet, and the text of the roadmap item it waits for. A
/// test fails once that item is ticked while the rule is still listed here. Every rule runs
/// since rule 9's reconciliation-context part did (ADR-0051).
pub const DEFERRED: &[(u32, &str)] = &[];

/// The operations a defer arm may not reach, directly or through a callee (N0603, `03` §7.1).
const NOT_IN_RECONCILE: &[Op] = &[Op::LedgerReserve, Op::LedgerHoldFunds, Op::LedgerExpect];

pub(crate) struct V<'a> {
    pub(crate) m: &'a Module,
    pub(crate) f: &'a Function,
    pub(crate) errors: Vec<String>,
    /// The functions a failed split can stop (ADR-0048).
    pub(crate) stops: std::collections::BTreeSet<String>,
}

impl V<'_> {
    pub(crate) fn err(&mut self, rule: u32, text: String) {
        self.errors
            .push(format!("rule {rule}: @{}: {text}", self.f.name));
    }

    fn name(&self, v: ValueId) -> String {
        format!("%{}", self.f.value_name(v))
    }

    pub(crate) fn ty(&self, v: ValueId) -> Option<&Ty> {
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
                // A rate the adapter declares local is no wait (ADR-0033 decision 18).
                let local = inst.get("rate") == Some(&Item::Word("local".to_owned()));
                let request = matches!(inst.op, Op::RailCall | Op::ProbeStatus)
                    || (inst.op == Op::FxQuote && !local);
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
                    // Rule 13: a test is the host, and invokes a durable function: no frame.
                    if durable && self.f.kind == FnKind::Test {
                        if inst.get("frame").is_some() {
                            self.err(13, format!("a test's call in bb{b} names a frame"));
                        }
                    } else if durable {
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
                // A split, and a frameless call to a function a split can stop (ADR-0048), list
                // exactly the linear values live after them.
                // A test invokes as the host does: a stop is its result, not its loss.
                let stopping_call = inst.op == Op::Call
                    && self.f.kind != FnKind::Test
                    && inst.get("frame").is_none()
                    && callee(inst).is_some_and(|c| self.stops.contains(c));
                if matches!(inst.op, Op::Split | Op::LedgerSplitBy) || stopping_call {
                    let want = value_list(linear_only(self.m, self.f, &live.after[b][i]));
                    if !self.same_list(inst, "owned", &want) {
                        self.err(11, format!("a split or a call that can stop in bb{b} lists the wrong owned values"));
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
            .and_then(|a| match a {
                Item::Val(v) => Some(*v),
                _ => None,
            })
            .is_some_and(|v| matches!(self.ty(v).and_then(Ty::head), Some("Hold" | "Collection")));
        if held && c.get("hold") != args.first() {
            self.err(11, "a checkpoint does not name the hold".to_owned());
        }
    }

    /// Rule 9: a function's effects include those of its instructions, its callees and its
    /// defer arms, every defer has a finite `until`, and a defer arm reaches no `reserve`,
    /// `hold_funds` or `expect`, through any callee (N0603, ADR-0051).
    fn effects(&mut self, order: &[usize]) {
        if self.f.kind == FnKind::Arm {
            if let Some((op, via)) = self.restricted() {
                let text = match via {
                    Some(g) => format!("a defer arm reaches `{}` through @{g}", op.as_str()),
                    None => format!("a defer arm uses `{}`", op.as_str()),
                };
                self.err(9, text);
            }
        }
        let mut needed = own_effects(self.f);
        for name in reached(self.m, self.f) {
            if let Some(g) = self.m.functions.iter().find(|g| g.name == name) {
                needed.extend(g.effects.iter().cloned());
            }
        }
        let missing: Vec<String> = needed.difference(&self.f.effects).cloned().collect();
        for e in missing {
            self.err(
                9,
                format!("uses the effect `{e}`, which it does not declare"),
            );
        }
        for &b in order {
            let unbounded = self.f.blocks[b]
                .insts
                .iter()
                .filter(|i| i.op == Op::DeferSchedule && i.get("until").is_none())
                .count();
            for _ in 0..unbounded {
                self.err(9, format!("a defer in bb{b} has no `until`"));
            }
        }
    }

    /// The first operation of [`NOT_IN_RECONCILE`] this function reaches, and the callee it
    /// is in when not this function.
    fn restricted(&self) -> Option<(Op, Option<String>)> {
        let mut seen = BTreeSet::from([self.f.name.clone()]);
        let mut todo = VecDeque::from([(self.f, None::<String>)]);
        while let Some((g, via)) = todo.pop_front() {
            for inst in g.blocks.iter().flat_map(|b| &b.insts) {
                if NOT_IN_RECONCILE.contains(&inst.op) {
                    return Some((inst.op, via));
                }
            }
            for name in reached(self.m, g) {
                if seen.insert(name.clone()) {
                    if let Some(h) = self.m.functions.iter().find(|h| h.name == name) {
                        todo.push_back((h, Some(via.clone().unwrap_or(name))));
                    }
                }
            }
        }
        None
    }

    /// Rule 13 (ADR-0047): the test prelude's externs, `test::…`, are called only from a `test`
    /// function, and a `test` function is never durable.
    fn tests(&mut self, order: &[usize]) {
        let test = self.f.kind == FnKind::Test;
        if test && self.f.durable {
            self.err(13, "a test function marked durable".to_owned());
        }
        for &b in order {
            for inst in &self.f.blocks[b].insts {
                if inst.op == Op::Call
                    && !test
                    && callee(inst).is_some_and(|c| c.starts_with("test::"))
                {
                    self.err(13, format!("a test-prelude call in bb{b} outside a test"));
                }
            }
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
    let stops = crate::finish::stoppers(m);
    for f in &m.functions {
        let mut v = V {
            m,
            f,
            errors: Vec::new(),
            stops: stops.clone(),
        };
        if v.targets_exist() {
            let order = v.reachable();
            v.ssa(&order);
            for &b in &order {
                v.term_types(b);
                for inst in &f.blocks[b].insts {
                    v.inst_types(inst);
                    v.hold_identity(inst);
                }
            }
            v.linearity();
            v.outcomes_and_lists(&order);
            v.effects(&order);
            v.durability(&order);
            v.audit(&order);
            v.tests(&order);
        }
        errors.append(&mut v.errors);
    }
    // Rule 10 follows keys across functions and defer arms, so it runs on the whole module.
    errors.extend(crate::idem::check(m));
    errors.extend(crate::pending::check(m));
    errors.extend(crate::typestate::check(m));
    errors.extend(sessions(m));
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Rule 14 (ADR-0052): a session step's screen is a `fn` returning `String`, its body a `flow`
/// whose deadline is the step's budget, and each takes, one per parameter, `customer`, `key` or
/// the name of an earlier step that waits for an input.
fn sessions(m: &Module) -> Vec<String> {
    let mut errors = Vec::new();
    for s in &m.sessions {
        let mut known = vec!["customer".to_owned(), "key".to_owned()];
        for st in &s.steps {
            let mut err = |e: String| {
                errors.push(format!("rule 14: @{}: step {}: {e}", s.name, st.name));
            };
            for (screen, call) in [(true, &st.screen), (false, &st.body)] {
                let Some(c) = call else { continue };
                let Some(f) = m.functions.iter().find(|f| f.name == c.fun) else {
                    err(format!("no function @{}", c.fun));
                    continue;
                };
                if screen {
                    let string = Ty::Con("String".to_owned(), Vec::new());
                    if f.kind != FnKind::Fn || f.ret != string || !f.effects.is_empty() {
                        err(format!("@{} is not a pure fn returning String", c.fun));
                    }
                } else {
                    let within = format!("{}ms", st.within_ms);
                    let deadline_ms = f.deadline.as_deref().and_then(|d| {
                        let i = d.find(|ch: char| !ch.is_ascii_digit())?;
                        let n: u64 = d[..i].parse().ok()?;
                        Some(match &d[i..] {
                            "ms" => n,
                            "s" => n * 1_000,
                            "m" => n * 60_000,
                            "h" => n * 3_600_000,
                            _ => return None,
                        })
                    });
                    if f.kind != FnKind::Flow || deadline_ms != Some(st.within_ms) {
                        err(format!("@{} is not a flow within {within}", c.fun));
                    }
                }
                if f.params.len() != c.args.len() {
                    err(format!(
                        "@{} takes {} values, given {}",
                        c.fun,
                        f.params.len(),
                        c.args.len()
                    ));
                }
                for a in &c.args {
                    if !known.contains(a) {
                        err(format!("`{a}` is not a name of the session here"));
                    }
                }
            }
            if st.input.is_some() {
                known.push(st.name.clone());
            }
        }
    }
    errors
}
