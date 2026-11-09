//! The idempotency check (G5, `03` §8, ADR-0039): N0402, one key used for two rail calls on
//! one path.
//!
//! A key is compared by **provenance**: what it was computed from, as a term. Rail calls add
//! their key's term to the set of keys used so far on the path; a term already in the set is
//! N0402. The rules of ADR-0039:
//! - (a) Nolos has no reassignment, so a local is assigned again only when a loop runs again.
//!   Assigning a local forgets the used terms that mention its earlier value: a key derived
//!   from a `for` binding is fresh on each iteration, while a loop-invariant key is not.
//! - (b) A call to a flow or fn uses the keys its callee's rail calls use, through a summary of
//!   the callee's key terms over its parameters. Recursion is forbidden (N0701), so summaries
//!   are computed callee first.
//! - (c) `IdemKey::from(x)` is a term of `x`, `k.derive(x)` a term of `k` and `x`, a copy keeps
//!   its term, and literals compare by text.
//! - (d) The used set is a may-set: a key used on one arm and again after the join is N0402,
//!   because one path uses it twice. Different arms are different paths.
//! - (e) A `defer` arm continues the path of its `defer`: an arm's rail call with the key of the
//!   call it reconciles is N0402.

use std::collections::{BTreeMap, HashMap, HashSet};

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, Package};
use nolos_mir::{
    BlockId, Body, CallArg, Callee, Local, Mir, Operand, Place, Projection, Rvalue, StmtKind,
    StrPiece, TerminatorKind,
};
use nolos_span::Span;
use nolos_types::{Ty, TyCtxt};

/// Where a value was made: a statement, or the terminator (`usize::MAX`), of a block.
type Point = (u32, usize);

/// The provenance of a value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Val {
    /// Parameter `i` of the body being checked.
    Param(usize),
    /// An opaque value: local `l` as assigned at a point.
    Made(u32, Point),
    /// Local `l` after a join where its provenance differed.
    Join(u32, u32),
    /// A literal, by its text.
    Lit(String),
    /// A name that is not a local.
    Item(String),
    /// A part of a value.
    Field(Box<Val>, Vec<String>),
    /// A string with interpolations.
    Str(Vec<Val>),
    /// `IdemKey::from(x)`.
    From(Box<Val>),
    /// `k.derive(x)`.
    Derive(Box<Val>, Box<Val>),
}

/// Terms deeper than this are cut to an opaque value, so the analysis always terminates.
const MAX_DEPTH: usize = 16;

impl Val {
    fn depth(&self) -> usize {
        match self {
            Val::Field(v, _) | Val::From(v) => 1 + v.depth(),
            Val::Derive(a, b) => 1 + a.depth().max(b.depth()),
            Val::Str(vs) => 1 + vs.iter().map(Val::depth).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// Whether the value depends on an earlier value of local `l`.
    fn mentions(&self, l: u32) -> bool {
        match self {
            Val::Made(x, _) | Val::Join(x, _) => *x == l,
            Val::Field(v, _) | Val::From(v) => v.mentions(l),
            Val::Derive(a, b) => a.mentions(l) || b.mentions(l),
            Val::Str(vs) => vs.iter().any(|v| v.mentions(l)),
            Val::Param(_) | Val::Lit(_) | Val::Item(_) => false,
        }
    }

    /// Whether the value is made only of parameters and constants: a callee's summary term.
    fn over_params(&self) -> bool {
        match self {
            Val::Param(_) | Val::Lit(_) | Val::Item(_) => true,
            Val::Made(..) | Val::Join(..) => false,
            Val::Field(v, _) | Val::From(v) => v.over_params(),
            Val::Derive(a, b) => a.over_params() && b.over_params(),
            Val::Str(vs) => vs.iter().all(Val::over_params),
        }
    }

    /// The term with each `Param(i)` replaced by `args[i]`, or `None` if an argument is
    /// missing.
    fn substitute(&self, args: &[Option<Val>]) -> Option<Val> {
        Some(match self {
            Val::Param(i) => args.get(*i)?.clone()?,
            Val::Field(v, f) => field(v.substitute(args)?, f),
            Val::From(v) => Val::From(Box::new(v.substitute(args)?)),
            Val::Derive(a, b) => {
                Val::Derive(Box::new(a.substitute(args)?), Box::new(b.substitute(args)?))
            }
            Val::Str(vs) => Val::Str(
                vs.iter()
                    .map(|v| v.substitute(args))
                    .collect::<Option<_>>()?,
            ),
            other => other.clone(),
        })
    }
}

fn field(v: Val, more: &[String]) -> Val {
    match v {
        Val::Field(base, mut path) => {
            path.extend_from_slice(more);
            Val::Field(base, path)
        }
        _ if more.is_empty() => v,
        v => Val::Field(Box::new(v), more.to_vec()),
    }
}

/// The key terms a body's rail calls use, over its parameters, with where each is used.
type Summary = Vec<(Val, Span)>;

/// The facts at a program point.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    /// The provenance of each assigned local.
    vals: BTreeMap<u32, Val>,
    /// Keys used so far on some path to here, with the first use.
    used: BTreeMap<Val, Span>,
}

impl State {
    fn join(&mut self, other: &State, block: u32) {
        let mut vals = BTreeMap::new();
        for (l, v) in &self.vals {
            match other.vals.get(l) {
                Some(w) if w == v => {
                    vals.insert(*l, v.clone());
                }
                Some(_) => {
                    vals.insert(*l, Val::Join(*l, block));
                }
                None => {
                    vals.insert(*l, v.clone());
                }
            }
        }
        for (l, w) in &other.vals {
            vals.entry(*l).or_insert_with(|| w.clone());
        }
        self.vals = vals;
        for (k, s) in &other.used {
            self.used.entry(k.clone()).or_insert(*s);
        }
    }
}

struct Cx<'a> {
    package: &'a Package,
    tcx: &'a TyCtxt,
    bodies: HashMap<DefId, &'a Body>,
    summaries: HashMap<DefId, Summary>,
    busy: HashSet<DefId>,
    out: Vec<Diagnostic>,
}

/// Reports N0402 in every body of `mir`.
pub fn check(package: &Package, mir: &Mir, tcx: &TyCtxt) -> Vec<Diagnostic> {
    let bodies: HashMap<DefId, &Body> = mir.bodies.iter().map(|(_, b)| (b.owner, b)).collect();
    let mut owners: Vec<DefId> = bodies.keys().copied().collect();
    owners.sort_by_key(|d| package.defs[*d].span.start);
    let mut cx = Cx {
        package,
        tcx,
        bodies,
        summaries: HashMap::new(),
        busy: HashSet::new(),
        out: Vec::new(),
    };
    for def in owners {
        cx.summary(def);
    }
    cx.out
}

impl Cx<'_> {
    /// The summary of `def`, checking its body the first time.
    fn summary(&mut self, def: DefId) -> Summary {
        if let Some(s) = self.summaries.get(&def) {
            return s.clone();
        }
        // A cycle is N0701, reported by the recursion check; it contributes nothing here.
        let Some(body) = self.bodies.get(&def).copied() else {
            return Vec::new();
        };
        if !self.busy.insert(def) {
            return Vec::new();
        }
        let summary = self.body(body);
        self.busy.remove(&def);
        self.summaries.insert(def, summary.clone());
        summary
    }

    fn is_key(&self, body: &Body, op: &Operand) -> bool {
        let Operand::Place(place, _) = op else {
            return false;
        };
        let ty = if place.projection.is_empty() {
            Some(body.locals[place.local].ty)
        } else {
            body.field_tys.get(place).copied()
        };
        ty.is_some_and(|t| matches!(self.tcx.get(t), Ty::IdemKey))
    }

    /// Solves `body`, reports its N0402s, and returns its summary.
    fn body(&mut self, body: &Body) -> Summary {
        let mut start = State::default();
        for (i, &p) in body.params.iter().enumerate() {
            start.vals.insert(raw(p), Val::Param(i));
        }
        let mut entry: HashMap<BlockId, State> = HashMap::new();
        entry.insert(body.entry, start);
        let mut work = vec![body.entry];
        while let Some(block) = work.pop() {
            let Some(state) = entry.get(&block).cloned() else {
                continue;
            };
            let (out, next) = self.transfer(body, block, state, &mut Vec::new());
            for succ in next {
                let changed = match entry.get_mut(&succ) {
                    Some(s) => {
                        let before = s.clone();
                        s.join(&out, raw_block(succ));
                        *s != before
                    }
                    None => {
                        entry.insert(succ, out.clone());
                        true
                    }
                };
                if changed && !work.contains(&succ) {
                    work.push(succ);
                }
            }
        }
        // One reporting pass over the fixed point.
        let mut found: Vec<(Span, Span, String, Option<String>)> = Vec::new();
        let mut blocks: Vec<BlockId> = entry.keys().copied().collect();
        blocks.sort_by_key(|b| raw_block(*b));
        let mut summary: Summary = Vec::new();
        for block in blocks {
            let state = entry[&block].clone();
            let mut uses = Vec::new();
            let _ = self.transfer(body, block, state, &mut uses);
            for u in uses {
                if let Some(first) = u.again {
                    if !found.iter().any(|(s, ..)| *s == u.span) {
                        found.push((u.span, first, u.what.clone(), u.via.clone()));
                    }
                }
                if u.key.over_params() && !summary.iter().any(|(k, _)| *k == u.key) {
                    summary.push((u.key, u.span));
                }
            }
        }
        for (span, first, what, via) in found {
            let label = match &via {
                Some(f) => format!("the same key again: `{f}` sends it"),
                None => "the same key again".to_owned(),
            };
            let first_label = if first == span {
                "this call already used the same key on the loop's previous iteration".to_owned()
            } else {
                "first used here".to_owned()
            };
            let d = Diagnostic::error(
                codes::N0402,
                format!("idempotency key {what} used for two rail calls on one path"),
                Label::new(span, label),
                "a rail treats a repeated key as the same request: derive a key per call, \
                 `key.derive(\"step\")`, or per item, `key.derive(item.id)` (`01` §7)",
            );
            self.out.push(if first == span {
                d.with_note(first_label)
            } else {
                d.with_secondary(Label::new(first, first_label))
            });
        }
        summary
    }

    /// A key's provenance as source-like text, e.g. `` `batch.derive("salary")` ``.
    fn describe(&self, body: &Body, v: &Val) -> String {
        format!("`{}`", self.text(body, v))
    }

    fn text(&self, body: &Body, v: &Val) -> String {
        match v {
            Val::Param(i) => body
                .params
                .get(*i)
                .and_then(|l| body.locals[*l].name.clone())
                .unwrap_or_else(|| format!("parameter {i}")),
            Val::Made(l, _) | Val::Join(l, _) => body
                .locals
                .iter()
                .find(|(id, _)| raw(*id) == *l)
                .and_then(|(_, d)| d.name.clone())
                .unwrap_or_else(|| "…".to_owned()),
            Val::Lit(t) | Val::Item(t) => t.clone(),
            Val::Field(b, path) => format!("{}.{}", self.text(body, b), path.join(".")),
            Val::Str(parts) => {
                let inner: String = parts
                    .iter()
                    .map(|p| match p {
                        Val::Lit(t) => t.clone(),
                        other => format!("{{{}}}", self.text(body, other)),
                    })
                    .collect();
                format!("\"{inner}\"")
            }
            Val::From(x) => format!("IdemKey::from({})", self.text(body, x)),
            Val::Derive(k, x) => format!("{}.derive({})", self.text(body, k), self.text(body, x)),
        }
    }
}

impl Cx<'_> {
    /// Runs `block` from `state`; returns the state at its end and its successors. Every rail
    /// key use is recorded in `uses`.
    fn transfer(
        &mut self,
        body: &Body,
        block: BlockId,
        mut state: State,
        uses: &mut Vec<Use>,
    ) -> (State, Vec<BlockId>) {
        let b = raw_block(block);
        let data = &body.blocks[block];
        for (i, stmt) in data.stmts.iter().enumerate() {
            if let StmtKind::Assign(place, rv) = &stmt.kind {
                let v = self.rvalue(&state, rv);
                assign(&mut state, place, v, (b, i));
            }
        }
        let point = (b, usize::MAX);
        let term = &data.terminator;
        let mut next = term.kind.successors();
        match &term.kind {
            TerminatorKind::Call {
                callee, args, dest, ..
            } => {
                match callee {
                    Callee::Rail(..) => {
                        for a in args.iter().filter(|a| self.is_key(body, &a.value)) {
                            let key = self.operand(&state, &a.value);
                            let what = self.describe(body, &key);
                            use_key(&mut state, key, term.span, what, None, uses);
                        }
                    }
                    Callee::Def(def) => {
                        let summary = self.summary(*def);
                        if !summary.is_empty() {
                            let vals: Vec<Option<Val>> = args
                                .iter()
                                .map(|a| Some(self.operand(&state, &a.value)))
                                .collect();
                            let name = self.package.text(self.package.defs[*def].name.symbol);
                            for (term_key, _) in &summary {
                                if let Some(key) = term_key.substitute(&vals) {
                                    let what = self.describe(body, &key);
                                    let via = Some(name.to_owned());
                                    use_key(&mut state, key, term.span, what, via, uses);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let v = self.call_val(&state, callee, args);
                assign(&mut state, dest, v, point);
            }
            // (e): the arms continue the path of their `defer`.
            TerminatorKind::Defer { id, .. } => {
                if let Some(d) = body.defers.get(*id) {
                    next.push(d.entry);
                }
            }
            _ => {}
        }
        (state, next)
    }

    fn operand(&self, state: &State, op: &Operand) -> Val {
        match op {
            Operand::Place(p, _) => place_val(state, p),
            Operand::Lit(lit) => Val::Lit(self.package.text(lit.text).to_owned()),
            Operand::Item(res, tail) => Val::Item(format!(
                "{}::{}",
                nolos_hir::res_text(self.package, *res),
                tail.join("::")
            )),
        }
    }

    fn rvalue(&self, state: &State, rv: &Rvalue) -> Option<Val> {
        match rv {
            Rvalue::Use(op) => Some(self.operand(state, op)),
            Rvalue::Str(pieces) => Some(Val::Str(
                pieces
                    .iter()
                    .map(|p| match p {
                        StrPiece::Text(t) => Val::Lit(t.clone()),
                        StrPiece::Value(op) => self.operand(state, op),
                    })
                    .collect(),
            )),
            _ => None,
        }
    }

    /// The provenance of a call's result: (c) for `from` and `derive`, opaque otherwise.
    fn call_val(&self, state: &State, callee: &Callee, args: &[CallArg]) -> Option<Val> {
        let arg = |i: usize| args.get(i).map(|a| self.operand(state, &a.value));
        match callee {
            Callee::Static(ty, name) if ty == "IdemKey" && name == "from" => {
                Some(Val::From(Box::new(arg(0)?)))
            }
            Callee::Method(name) if name == "derive" => {
                Some(Val::Derive(Box::new(arg(0)?), Box::new(arg(1)?)))
            }
            _ => None,
        }
    }
}

/// One rail key use, for reporting.
struct Use {
    key: Val,
    span: Span,
    what: String,
    /// The callee that makes the rail call, for a use through a summary.
    via: Option<String>,
    /// The first use, if this key was used before on the path.
    again: Option<Span>,
}

fn use_key(
    state: &mut State,
    key: Val,
    span: Span,
    what: String,
    via: Option<String>,
    uses: &mut Vec<Use>,
) {
    // In a loop the same call site can meet its own earlier use: that is a second use too.
    let again = state.used.get(&key).copied();
    state.used.entry(key.clone()).or_insert(span);
    uses.push(Use {
        key,
        span,
        what,
        via,
        again,
    });
}

/// Assigns `place`: its local gets `v`, or an opaque value made at `at`. (a): every used key
/// that depends on the local's earlier value is forgotten, since that value is gone.
fn assign(state: &mut State, place: &Place, v: Option<Val>, at: Point) {
    let l = raw(place.local);
    if !place.projection.is_empty() {
        // A part of a value is assigned (a payload): the whole local is now opaque.
        state.used.retain(|k, _| !k.mentions(l));
        state.vals.insert(l, Val::Made(l, at));
        return;
    }
    state.used.retain(|k, _| !k.mentions(l));
    let v = match v {
        Some(v) if v.depth() <= MAX_DEPTH => v,
        _ => Val::Made(l, at),
    };
    state.vals.insert(l, v);
}

fn place_val(state: &State, p: &Place) -> Val {
    let l = raw(p.local);
    let base = state
        .vals
        .get(&l)
        .cloned()
        .unwrap_or(Val::Made(l, (u32::MAX, 0)));
    let path: Vec<String> = p
        .projection
        .iter()
        .map(|s| match s {
            Projection::Field(f) => f.clone(),
            Projection::Tuple(i) => i.to_string(),
            Projection::Variant(v, i) => format!("{v}.{i}"),
        })
        .collect();
    field(base, &path)
}

fn raw(l: Local) -> u32 {
    l.into_raw().into_u32()
}

fn raw_block(b: BlockId) -> u32 {
    b.into_raw().into_u32()
}
