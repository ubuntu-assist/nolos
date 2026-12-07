//! Rule 10 (`docs/05-ir.md` §4, ADR-0039): every `rail.call` has a key, and no key provenance is
//! used twice on one path. It re-checks N0402 on the IR, with the same rules:
//! - a key's provenance is a term: `idem.from`, `idem.derive`, a constant, or an opaque value.
//!   A block parameter whose incoming values all have one term has that term, so a key passed
//!   around a loop keeps its provenance;
//! - (a) an opaque value is redefined when its instruction runs again, which forgets the used
//!   terms that mention it: a key derived from a loop's element is fresh on each iteration;
//! - (b) a `call` uses its callee's key terms over its arguments, and (e) a `defer.schedule`
//!   its arms' key terms over the captured values. There is no recursion (N0701);
//! - (d) the used set is joined over paths, so a key used on one arm and again after the join
//!   is caught.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::*;

/// The most nodes a key term may have. The compiler's keys are a few nodes deep; a larger term is
/// refused, so building, comparing and cloning terms stays bounded (fuzz regression
/// `fuzz/regressions/verifier/timeout-c3c5…`).
const MAX_TERM: usize = 256;

/// The provenance of a value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum P {
    /// Parameter `i` of the function.
    Param(usize),
    /// An opaque value.
    Root(u32),
    /// A constant, as printed.
    Const(String),
    /// `idem.from x`.
    From(Box<P>),
    /// `idem.derive k, x`.
    Derive(Box<P>, Box<P>),
}

impl P {
    fn mentions(&self, v: u32) -> bool {
        match self {
            P::Root(r) => *r == v,
            P::From(x) => x.mentions(v),
            P::Derive(a, b) => a.mentions(v) || b.mentions(v),
            P::Param(_) | P::Const(_) => false,
        }
    }

    fn over_params(&self) -> bool {
        match self {
            P::Param(_) | P::Const(_) => true,
            P::Root(_) => false,
            P::From(x) => x.over_params(),
            P::Derive(a, b) => a.over_params() && b.over_params(),
        }
    }

    /// Its number of nodes, counted up to `MAX_TERM + 1`.
    fn size(&self) -> usize {
        match self {
            P::Param(_) | P::Root(_) | P::Const(_) => 1,
            P::From(x) => (1 + x.size()).min(MAX_TERM + 1),
            P::Derive(a, b) => (1 + a.size() + b.size()).min(MAX_TERM + 1),
        }
    }

    fn substitute(&self, args: &[Option<P>]) -> Option<P> {
        Some(match self {
            P::Param(i) => args.get(*i)?.clone()?,
            P::From(x) => P::From(Box::new(x.substitute(args)?)),
            P::Derive(a, b) => {
                P::Derive(Box::new(a.substitute(args)?), Box::new(b.substitute(args)?))
            }
            other => other.clone(),
        })
    }
}

/// Rule 10 for every function of `m`.
pub(crate) fn check(m: &Module) -> Vec<String> {
    let mut cx = Cx {
        m,
        summaries: HashMap::new(),
        busy: HashSet::new(),
        errors: Vec::new(),
    };
    for f in &m.functions {
        cx.summary(&f.name);
    }
    cx.errors
}

struct Cx<'a> {
    m: &'a Module,
    summaries: HashMap<String, Vec<P>>,
    busy: HashSet<String>,
    errors: Vec<String>,
}

impl Cx<'_> {
    fn summary(&mut self, name: &str) -> Vec<P> {
        if let Some(s) = self.summaries.get(name) {
            return s.clone();
        }
        let Some(f) = self.m.functions.iter().find(|f| f.name == name) else {
            return Vec::new();
        };
        if !self.busy.insert(name.to_owned()) {
            return Vec::new();
        }
        let s = self.function(f);
        self.busy.remove(name);
        self.summaries.insert(name.to_owned(), s.clone());
        s
    }

    fn err(&mut self, f: &Function, text: String) {
        self.errors.push(format!("rule 10: @{}: {text}", f.name));
    }

    /// The provenance of every value of `f`, and why it could not be found exactly, if it could
    /// not. Each value's term mentions only other values, never itself, and has at most
    /// `MAX_TERM` nodes: a term that would break either is the value's own opaque term, and an
    /// error. The fixpoint runs at most `values + 2` rounds. So the cost is bounded by
    /// O((values + 2) × (instructions + edges) × MAX_TERM).
    fn terms(f: &Function) -> (Vec<P>, Vec<String>) {
        let mut errors = Vec::new();
        let mut t: Vec<P> = (0..f.values.len() as u32).map(P::Root).collect();
        for (i, p) in f.params.iter().enumerate() {
            t[p.0 as usize] = P::Param(i);
        }
        let item = |t: &[P], it: &Item| -> P {
            match it {
                Item::Val(v) => t[v.0 as usize].clone(),
                Item::Word(w) => P::Const(w.clone()),
                Item::Str(s) => P::Const(format!("{s:?}")),
                Item::Int(n) => P::Const(n.to_string()),
                other => P::Const(format!("{other:?}")),
            }
        };
        // Instructions, then block parameters, until nothing changes: a parameter takes the term
        // all its incoming values share, ignoring itself.
        for _ in 0..f.values.len() + 2 {
            let before = t.clone();
            for b in &f.blocks {
                for inst in &b.insts {
                    let Some(&r) = inst.results.first() else {
                        continue;
                    };
                    let p = match (inst.op, inst.items.as_slice()) {
                        (Op::IdemFrom, [x]) => P::From(Box::new(item(&t, x))),
                        (Op::IdemDerive, [k, x]) => {
                            P::Derive(Box::new(item(&t, k)), Box::new(item(&t, x)))
                        }
                        _ => continue,
                    };
                    // A key made from itself (an instruction that reads its own result, directly
                    // or around a cycle) would grow on every round: the IR is not in SSA form.
                    let p = if p.mentions(r.0) {
                        errors.push(format!("%{} is a key made from itself", r.0));
                        P::Root(r.0)
                    } else if p.size() > MAX_TERM {
                        errors.push(format!("%{}'s key term has over {MAX_TERM} nodes", r.0));
                        P::Root(r.0)
                    } else {
                        p
                    };
                    t[r.0 as usize] = p;
                }
            }
            let mut incoming: BTreeMap<u32, Vec<P>> = BTreeMap::new();
            for b in &f.blocks {
                for target in b.term.targets() {
                    let Some(dest) = f.blocks.get(target.block as usize) else {
                        continue;
                    };
                    for (p, a) in dest.params.iter().zip(&target.args) {
                        if p != a {
                            incoming
                                .entry(p.0)
                                .or_default()
                                .push(t[a.0 as usize].clone());
                        }
                    }
                }
            }
            for (p, ins) in incoming {
                let own = P::Root(p);
                let shared = ins.iter().filter(|x| **x != own).collect::<Vec<_>>();
                t[p as usize] = match shared.first() {
                    Some(first) if shared.iter().all(|x| x == first) && !first.mentions(p) => {
                        (*first).clone()
                    }
                    _ => own,
                };
            }
            if t == before {
                errors.sort();
                errors.dedup();
                return (t, errors);
            }
        }
        errors.sort();
        errors.dedup();
        errors.push("key terms did not settle".to_owned());
        (t, errors)
    }

    /// Checks `f` and returns its key terms over its parameters.
    fn function(&mut self, f: &Function) -> Vec<P> {
        if f.blocks.is_empty() {
            return Vec::new();
        }
        let (t, errors) = Self::terms(f);
        if !errors.is_empty() {
            for e in errors {
                self.err(f, e);
            }
            return Vec::new();
        }
        let mut entry: HashMap<usize, BTreeMap<P, String>> = HashMap::new();
        entry.insert(0, BTreeMap::new());
        let mut work = vec![0usize];
        while let Some(b) = work.pop() {
            let state = entry[&b].clone();
            let out = self.block(f, &t, b, state, &mut Vec::new());
            for target in f.blocks[b].term.targets() {
                let s = target.block as usize;
                if s >= f.blocks.len() {
                    continue;
                }
                let existed = entry.contains_key(&s);
                let e = entry.entry(s).or_default();
                let before = e.len();
                for (k, w) in &out {
                    e.entry(k.clone()).or_insert_with(|| w.clone());
                }
                if (!existed || e.len() != before) && !work.contains(&s) {
                    work.push(s);
                }
            }
        }
        let mut blocks: Vec<usize> = entry.keys().copied().collect();
        blocks.sort_unstable();
        let mut summary: Vec<P> = Vec::new();
        let mut reported = HashSet::new();
        for b in blocks {
            let mut uses = Vec::new();
            let _ = self.block(f, &t, b, entry[&b].clone(), &mut uses);
            for (key, at, again) in uses {
                if let Some(first) = again {
                    if reported.insert(at.clone()) {
                        self.err(
                            f,
                            format!("{at} uses a key {first} already used on this path"),
                        );
                    }
                }
                if key.over_params() && !summary.contains(&key) {
                    summary.push(key);
                }
            }
        }
        summary
    }

    /// Runs block `b`; every key use goes to `uses` as (term, where, earlier use).
    fn block(
        &mut self,
        f: &Function,
        t: &[P],
        b: usize,
        mut used: BTreeMap<P, String>,
        uses: &mut Vec<(P, String, Option<String>)>,
    ) -> BTreeMap<P, String> {
        let block = &f.blocks[b];
        // Entering the block redefines its opaque parameters.
        for p in &block.params {
            if t[p.0 as usize] == P::Root(p.0) {
                used.retain(|k, _| !k.mentions(p.0));
            }
        }
        let mut use_key = |used: &mut BTreeMap<P, String>, key: P, at: String| {
            let again = used.get(&key).cloned();
            used.entry(key.clone()).or_insert_with(|| at.clone());
            uses.push((key, at, again));
        };
        for (i, inst) in block.insts.iter().enumerate() {
            let at = format!("{} in bb{b}#{i}", inst.op.as_str());
            match inst.op {
                Op::RailCall => match inst.get("key") {
                    Some(Item::Val(k)) => use_key(&mut used, t[k.0 as usize].clone(), at),
                    _ => self.err(f, format!("{at} has no key")),
                },
                Op::Call => {
                    if let Some(Item::Call(name, args)) = inst.items.first() {
                        let name = name.trim_start_matches('@').to_owned();
                        let args: Vec<Option<P>> = args
                            .iter()
                            .map(|a| match a {
                                Item::Val(v) => Some(t[v.0 as usize].clone()),
                                _ => None,
                            })
                            .collect();
                        for key in self.summary(&name) {
                            if let Some(k) = key.substitute(&args) {
                                use_key(&mut used, k, format!("{at} (@{name})"));
                            }
                        }
                    }
                }
                Op::DeferSchedule => {
                    let defer = match inst.items.first() {
                        Some(Item::Id(id)) => {
                            self.m.defers.iter().find(|d| d.id.to_string() == *id)
                        }
                        _ => None,
                    };
                    let captured: Vec<Option<P>> = match inst.get("captured") {
                        Some(Item::List(items)) => items
                            .iter()
                            .map(|a| match a {
                                Item::Val(v) => Some(t[v.0 as usize].clone()),
                                _ => None,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    if let Some(d) = defer {
                        let arms = [d.committed.clone(), d.aborted.clone(), d.timeout.clone()];
                        for arm in arms {
                            for key in self.summary(&arm) {
                                if let Some(k) = key.substitute(&captured) {
                                    use_key(&mut used, k, format!("{at} (@{arm})"));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            // Its results are new values: uses that mention their earlier values are gone.
            for r in &inst.results {
                if t[r.0 as usize] == P::Root(r.0) {
                    used.retain(|k, _| !k.mentions(r.0));
                }
            }
        }
        used
    }
}
