//! The linearity check (G1, `docs/03-type-system.md` §4, ADR-0029, ADR-0030): N0101, N0102,
//! N0104, N0105 and N0106.
//!
//! A value is tracked by its **units**, the parts that can be moved on their own: a tuple or
//! record is its parts, and an enum is one unit until a `Switch` arm opens it into that
//! variant's parts. Each path has three "maybe" bits, joined by union: live (it holds a value
//! nobody has consumed), moved, and moved into a `defer`. So `Unmoved ⊔ Moved = MaybeMoved` is
//! live and moved together. Linear and affine values are tracked the same way, but only a
//! linear value must be consumed: a live affine value may be dropped.
//!
//! The solver and the reporting pass run the same transfer code, so they cannot disagree.

mod report;

use std::collections::{HashMap, HashSet};

use nolos_diagnostics::Diagnostic;
use nolos_hir::{BodyId, Package};
use nolos_mir::*;
use nolos_span::Span;
use nolos_types::{Kind, Ty, TyCtxt};

use crate::bitset::BitSet;
use crate::dataflow::{solve, Analysis, Edge, Lattice, Root};
use crate::paths::{MovePaths, PathId};
use crate::visit::{stmt_places, terminator_places, PlaceAccess};

/// The state at a point: three "maybe" bits per path, and one per switched place and variant
/// saying the place may still be that variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    live: BitSet,
    moved: BitSet,
    deferred: BitSet,
    variants: BitSet,
}

impl Lattice for State {
    fn join(&mut self, other: &Self) -> bool {
        let live = self.live.join(&other.live);
        let moved = self.moved.join(&other.moved);
        let deferred = self.deferred.join(&other.deferred);
        let variants = self.variants.join(&other.variants);
        live || moved || deferred || variants
    }
}

/// Something wrong, found by the reporting pass.
enum Finding {
    /// N0101 or, if moved into a `defer`, N0104.
    UseAfterMove {
        path: PathId,
        span: Span,
        deferred: bool,
    },
    /// N0102.
    Dropped {
        path: PathId,
        span: Span,
        block: BlockId,
        maybe: bool,
    },
    /// N0105: `local` hides `hidden`, which is still live.
    Shadowed { local: Local, hidden: Local },
    /// N0106: a value from outside a loop is moved inside it.
    MovedInLoop { path: PathId, span: Span },
}

struct Linearity<'a> {
    body: &'a Body,
    paths: MovePaths,
    /// Each path's units.
    units: Vec<Vec<PathId>>,
    /// Whether each path is linear, so must be consumed.
    linear: Vec<bool>,
    /// Non-Copy, so tracked at all.
    tracked: Vec<bool>,
    /// The blocks of each `for` loop.
    loops: Vec<HashSet<BlockId>>,
    /// The blocks that assign each local.
    defined_in: HashMap<Local, HashSet<BlockId>>,
    /// Locals that are the list of a `for` loop, for N0102's advice.
    lists: HashSet<Local>,
    /// Each switched place's bits in [`State::variants`].
    variants: Variants,
}

/// The bit of "any other variant", which no arm of any `Switch` on the place names.
const OTHER: &str = "*";

/// Each place something switches on, with a bit per variant tested and one for [`OTHER`].
#[derive(Default)]
struct Variants {
    places: HashMap<Place, Vec<(String, usize)>>,
    bits: usize,
}

impl Variants {
    fn new(body: &Body) -> Self {
        let mut out = Self::default();
        for block in body.reachable() {
            if let TerminatorKind::Switch { place, arms, .. } = &body.blocks[block].terminator.kind
            {
                let names = arms.iter().map(|(n, _)| n.as_str());
                for name in names.chain([OTHER]) {
                    let bits = out.places.entry(place.clone()).or_default();
                    if !bits.iter().any(|(n, _)| n == name) {
                        bits.push((name.to_owned(), out.bits));
                        out.bits += 1;
                    }
                }
            }
        }
        out
    }

    fn of(&self, place: &Place) -> &[(String, usize)] {
        self.places.get(place).map_or(&[], Vec::as_slice)
    }
}

fn is_variant_part(paths: &MovePaths, path: PathId) -> bool {
    matches!(
        paths.place(path).projection.last(),
        Some(Projection::Variant(..))
    )
}

fn compute_units(paths: &MovePaths, path: PathId, tracked: &[bool], out: &mut Vec<PathId>) {
    let parts = paths.parts(path);
    if parts.is_empty() || parts.iter().any(|&p| is_variant_part(paths, p)) {
        if tracked[path.index()] {
            out.push(path);
        }
        return;
    }
    for part in parts {
        compute_units(paths, part, tracked, out);
    }
}

fn each_path(paths: &MovePaths) -> impl Iterator<Item = PathId> + '_ {
    (0..paths.len()).filter_map(|i| {
        let i = u32::try_from(i).ok()?;
        paths.nth(i)
    })
}

impl<'a> Linearity<'a> {
    fn new(body: &'a Body, package: &Package, tcx: &mut TyCtxt) -> Self {
        let paths = MovePaths::expanded(body, package, tcx);
        let kinds: Vec<Kind> = each_path(&paths).map(|p| paths.kind(p, tcx)).collect();
        let tracked: Vec<bool> = kinds.iter().map(|k| *k != Kind::Copy).collect();
        let linear: Vec<bool> = kinds.iter().map(|k| *k == Kind::Linear).collect();
        let units = each_path(&paths)
            .map(|p| {
                let mut out = Vec::new();
                compute_units(&paths, p, &tracked, &mut out);
                out
            })
            .collect();
        let mut defined_in: HashMap<Local, HashSet<BlockId>> = HashMap::new();
        let mut lists = HashSet::new();
        let mut headers = Vec::new();
        for block in body.reachable() {
            let data = &body.blocks[block];
            let mut note = |place: &Place, access: PlaceAccess| {
                if access == PlaceAccess::Define {
                    defined_in.entry(place.local).or_default().insert(block);
                }
            };
            for stmt in &data.stmts {
                stmt_places(body, stmt, &mut note);
            }
            terminator_places(body, &data.terminator, &mut note);
            if let TerminatorKind::Call {
                callee: Callee::ListNext,
                args,
                target,
                ..
            } = &data.terminator.kind
            {
                if let Some(CallArg {
                    value: Operand::Place(list, _),
                    ..
                }) = args.first()
                {
                    lists.insert(list.local);
                }
                headers.push((block, *target));
            }
        }
        let loops = headers
            .into_iter()
            .map(|(header, switch)| loop_blocks(body, header, switch))
            .collect();
        Self {
            body,
            paths,
            units,
            linear,
            tracked,
            loops,
            defined_in,
            lists,
            variants: Variants::new(body),
        }
    }

    fn empty(&self) -> State {
        let n = self.paths.len();
        let mut variants = BitSet::new(self.variants.bits);
        for bit in 0..self.variants.bits {
            variants.insert(bit);
        }
        State {
            live: BitSet::new(n),
            moved: BitSet::new(n),
            deferred: BitSet::new(n),
            variants,
        }
    }

    fn define(&self, state: &mut State, path: PathId) {
        for p in self.paths.subtree(path) {
            state.live.remove(p.index());
            state.moved.remove(p.index());
            state.deferred.remove(p.index());
        }
        for &unit in &self.units[path.index()] {
            state.live.insert(unit.index());
        }
        // A new value: what earlier tests decided about this local no longer holds.
        let local = self.paths.place(path).local;
        for (place, bits) in &self.variants.places {
            if place.local == local {
                for (_, bit) in bits {
                    state.variants.insert(*bit);
                }
            }
        }
    }

    /// On an edge where `place` cannot be a variant `gone` accepts, that variant's payload never
    /// existed, so nothing in it is owed. Without this, a join of two paths that tested `place`
    /// differently would keep a payload alive on a path where the value is another variant.
    fn forget_payloads(&self, state: &mut State, place: &Place, gone: impl Fn(&str) -> bool) {
        let Some(path) = self.paths.lookup(place) else {
            return;
        };
        for part in self.paths.parts(path) {
            let absent = matches!(
                self.paths.place(part).projection.last(),
                Some(Projection::Variant(v, _)) if gone(v)
            );
            if absent {
                for p in self.paths.subtree(part) {
                    state.live.remove(p.index());
                }
            }
        }
    }

    fn define_local(&self, state: &mut State, local: Local) {
        if let Some(path) = self.paths.lookup(&Place::local(local)) {
            self.define(state, path);
        }
    }

    fn mark_moved(&self, state: &mut State, path: PathId, deferred: bool) {
        for p in self.paths.subtree(path) {
            state.live.remove(p.index());
            state.moved.insert(p.index());
            if deferred {
                state.deferred.insert(p.index());
            }
        }
    }

    /// N0101 or N0104 if `path`, a part of it, or a value containing it may have been moved.
    fn check_use(&self, state: &State, path: PathId, span: Span, sink: &mut dyn FnMut(Finding)) {
        let related = self
            .paths
            .subtree(path)
            .into_iter()
            .chain(self.paths.ancestors(path));
        let mut moved = false;
        let mut deferred = false;
        for p in related {
            moved |= state.moved.contains(p.index());
            deferred |= state.deferred.contains(p.index());
        }
        if moved {
            sink(Finding::UseAfterMove {
                path,
                span,
                deferred,
            });
        }
    }

    /// Whether moving `local` from `block` moves a value from outside a loop around `block`.
    fn escapes_loop(&self, block: BlockId, local: Local) -> bool {
        let defined = self.defined_in.get(&local);
        self.loops.iter().any(|body| {
            body.contains(&block)
                && !defined.is_some_and(|blocks| blocks.iter().any(|b| body.contains(b)))
        })
    }

    fn drop_paths(
        &self,
        state: &State,
        path: PathId,
        span: Span,
        block: BlockId,
        sink: &mut dyn FnMut(Finding),
    ) {
        for p in self.paths.subtree(path) {
            if state.live.contains(p.index()) && self.linear[p.index()] {
                sink(Finding::Dropped {
                    path: p,
                    span,
                    block,
                    maybe: state.moved.contains(p.index()),
                });
            }
        }
    }

    fn access(
        &self,
        state: &mut State,
        place: &Place,
        access: PlaceAccess,
        span: Span,
        block: BlockId,
        sink: &mut dyn FnMut(Finding),
    ) {
        let Some(path) = self.paths.lookup(place) else {
            return;
        };
        match access {
            PlaceAccess::Use(mode) => {
                self.check_use(state, path, span, sink);
                if mode == UseMode::Move && self.tracked[path.index()] {
                    if self.escapes_loop(block, place.local) {
                        sink(Finding::MovedInLoop { path, span });
                    }
                    self.mark_moved(state, path, false);
                }
            }
            PlaceAccess::Inspect => self.check_use(state, path, span, sink),
            PlaceAccess::Define => {
                if place.projection.is_empty() {
                    self.check_shadow(state, place.local, sink);
                }
                self.define(state, path);
            }
            PlaceAccess::Dead => {
                self.drop_paths(state, path, span, block, sink);
                for p in self.paths.subtree(path) {
                    state.live.remove(p.index());
                    state.moved.remove(p.index());
                    state.deferred.remove(p.index());
                }
            }
        }
    }

    /// N0105: `local` hides a linear binding that may still hold a value. Affine values may be
    /// dropped, so hiding one loses nothing (ADR-0030).
    fn check_shadow(&self, state: &State, local: Local, sink: &mut dyn FnMut(Finding)) {
        let Some(hidden) = self.body.locals[local].shadows else {
            return;
        };
        let Some(root) = self.paths.lookup(&Place::local(hidden)) else {
            return;
        };
        let live = self
            .paths
            .subtree(root)
            .into_iter()
            .any(|p| state.live.contains(p.index()) && self.linear[p.index()]);
        if live {
            sink(Finding::Shadowed { local, hidden });
        }
    }

    fn apply_stmt(
        &self,
        state: &mut State,
        block: BlockId,
        index: usize,
        sink: &mut dyn FnMut(Finding),
    ) {
        let stmt = &self.body.blocks[block].stmts[index];
        let mut places = Vec::new();
        stmt_places(self.body, stmt, &mut |p, a| places.push((p.clone(), a)));
        for (place, access) in places {
            self.access(state, &place, access, stmt.span, block, sink);
        }
    }

    fn apply_terminator(&self, state: &mut State, block: BlockId, sink: &mut dyn FnMut(Finding)) {
        let term = &self.body.blocks[block].terminator;
        match &term.kind {
            // The probe and captures move on the edges: each edge sees them differently.
            TerminatorKind::Defer { id, .. } => {
                let Some(defer) = self.body.defers.get(*id) else {
                    return;
                };
                if let Operand::Place(place, _) = &defer.probe {
                    if let Some(path) = self.paths.lookup(place) {
                        self.check_use(state, path, term.span, sink);
                        if self.escapes_loop(block, place.local) {
                            sink(Finding::MovedInLoop {
                                path,
                                span: term.span,
                            });
                        }
                    }
                }
                for arg in &defer.header {
                    if let Operand::Place(place, mode) = &arg.value {
                        self.access(
                            state,
                            place,
                            PlaceAccess::Use(*mode),
                            term.span,
                            block,
                            sink,
                        );
                    }
                }
                for capture in &defer.captures {
                    if capture.mode == UseMode::Move && self.escapes_loop(block, capture.local) {
                        if let Some(path) = self.paths.lookup(&Place::local(capture.local)) {
                            sink(Finding::MovedInLoop {
                                path,
                                span: term.span,
                            });
                        }
                    }
                }
            }
            _ => {
                let mut places = Vec::new();
                terminator_places(self.body, term, &mut |p, a| places.push((p.clone(), a)));
                for (place, access) in places {
                    self.access(state, &place, access, term.span, block, sink);
                }
            }
        }
        // A flow, an arm or a lambda ends here, and with it everything still held. The result
        // leaves with `Return`.
        if matches!(
            term.kind,
            TerminatorKind::Return | TerminatorKind::DeferEnd | TerminatorKind::ClosureEnd(_)
        ) {
            for path in each_path(&self.paths) {
                if self.paths.place(path).local == self.body.ret {
                    continue;
                }
                if state.live.contains(path.index()) && self.linear[path.index()] {
                    sink(Finding::Dropped {
                        path,
                        span: term.span,
                        block,
                        maybe: state.moved.contains(path.index()),
                    });
                }
            }
        }
    }

    /// Moves `op`'s place into a `defer`.
    fn defer_probe(&self, state: &mut State, op: &Operand) {
        if let Operand::Place(place, _) = op {
            if let Some(path) = self.paths.lookup(place) {
                self.mark_moved(state, path, true);
            }
        }
    }
}

impl Analysis for Linearity<'_> {
    type State = State;

    fn initial(&self, body: &Body, root: Root) -> State {
        let mut state = self.empty();
        match root {
            Root::Body => {
                for &param in &body.params {
                    self.define_local(&mut state, param);
                }
            }
            Root::Closure(id) => {
                if let Some(closure) = body.closures.get(id) {
                    self.define_local(&mut state, closure.param);
                }
            }
        }
        state
    }

    fn stmt(&self, _body: &Body, state: &mut State, block: BlockId, index: usize) {
        self.apply_stmt(state, block, index, &mut |_| {});
    }

    fn terminator(&self, _body: &Body, state: &mut State, block: BlockId) {
        self.apply_terminator(state, block, &mut |_| {});
    }

    /// An arm is impossible if an earlier test decided the place is another variant, and
    /// `otherwise` if it decided the place is one of the arms.
    fn feasible(&self, _body: &Body, state: &State, edge: &Edge) -> bool {
        match edge {
            Edge::Arm { place, variant } => self
                .variants
                .of(place)
                .iter()
                .all(|(name, bit)| name != variant || state.variants.contains(*bit)),
            Edge::Otherwise { place, arms } => self
                .variants
                .of(place)
                .iter()
                .any(|(name, bit)| !arms.contains(name) && state.variants.contains(*bit)),
            _ => true,
        }
    }

    fn edge(&self, body: &Body, state: &mut State, edge: &Edge) {
        match edge {
            // The switched value becomes this variant's parts; the others never existed.
            Edge::Arm { place, variant } => {
                for (name, bit) in self.variants.of(place) {
                    if name != variant {
                        state.variants.remove(*bit);
                    }
                }
                self.forget_payloads(state, place, |v| v != variant);
                let Some(path) = self.paths.lookup(place) else {
                    return;
                };
                if !state.live.remove(path.index()) {
                    return;
                }
                for part in self.paths.parts(path) {
                    let same = matches!(
                        self.paths.place(part).projection.last(),
                        Some(Projection::Variant(v, _)) if v == variant
                    );
                    if same {
                        for &unit in &self.units[part.index()] {
                            state.live.insert(unit.index());
                        }
                    }
                }
            }
            Edge::DeferContinue(id) => {
                if let Some(defer) = body.defers.get(*id) {
                    self.defer_probe(state, &defer.probe);
                    for capture in &defer.captures {
                        if capture.mode == UseMode::Move {
                            if let Some(path) = self.paths.lookup(&Place::local(capture.local)) {
                                self.mark_moved(state, path, true);
                            }
                        }
                    }
                }
            }
            // An arm owns its captures and its outcome, and nothing else of the flow.
            Edge::DeferEntry(id) => {
                let Some(defer) = body.defers.get(*id) else {
                    return;
                };
                let mut arm = self.empty();
                for capture in &defer.captures {
                    let Some(path) = self.paths.lookup(&Place::local(capture.local)) else {
                        continue;
                    };
                    for p in self.paths.subtree(path) {
                        if state.live.contains(p.index()) {
                            arm.live.insert(p.index());
                        }
                        if state.moved.contains(p.index()) {
                            arm.moved.insert(p.index());
                        }
                        if state.deferred.contains(p.index()) {
                            arm.deferred.insert(p.index());
                        }
                    }
                }
                self.defer_probe(&mut arm, &defer.probe);
                self.define_local(&mut arm, defer.outcome);
                *state = arm;
            }
            Edge::Otherwise { place, arms } => {
                for (name, bit) in self.variants.of(place) {
                    if arms.contains(name) {
                        state.variants.remove(*bit);
                    }
                }
                self.forget_payloads(state, place, |v| arms.iter().any(|a| a == v));
            }
            Edge::Next | Edge::Branch(_) => {}
        }
    }
}

/// The blocks of a `for` loop: its header, its `Switch`, and all that the `Some` arm reaches
/// without coming back to the header.
fn loop_blocks(body: &Body, header: BlockId, switch: BlockId) -> HashSet<BlockId> {
    let mut out = HashSet::from([header, switch]);
    let mut stack = Vec::new();
    if let TerminatorKind::Switch { arms, .. } = &body.blocks[switch].terminator.kind {
        stack.extend(arms.iter().filter(|(n, _)| n == "Some").map(|(_, b)| *b));
    }
    while let Some(block) = stack.pop() {
        if out.insert(block) {
            stack.extend(body.blocks[block].terminator.kind.successors());
        }
    }
    out
}

fn root(check: &Linearity<'_>, finding: &Finding) -> Option<Local> {
    match finding {
        Finding::UseAfterMove { path, .. }
        | Finding::Dropped { path, .. }
        | Finding::MovedInLoop { path, .. } => Some(check.paths.place(*path).local),
        Finding::Shadowed { .. } => None,
    }
}

fn check_body(body: &Body, package: &Package, tcx: &mut TyCtxt) -> Vec<Diagnostic> {
    let check = Linearity::new(body, package, tcx);
    let results = solve(body, &check);
    let mut findings = Vec::new();
    for block in body.reachable() {
        let Some(entry) = results.entry(block) else {
            continue;
        };
        let mut state = entry.clone();
        let mut sink = |f: Finding| findings.push(f);
        for i in 0..body.blocks[block].stmts.len() {
            check.apply_stmt(&mut state, block, i, &mut sink);
        }
        check.apply_terminator(&mut state, block, &mut sink);
    }

    // One report per cause: the loop or the shadowing explains what follows from it.
    let in_loop: HashSet<Local> = findings
        .iter()
        .filter(|f| matches!(f, Finding::MovedInLoop { .. }))
        .filter_map(|f| root(&check, f))
        .collect();
    let hidden: HashSet<Local> = findings
        .iter()
        .filter_map(|f| match f {
            Finding::Shadowed { hidden, .. } => Some(*hidden),
            _ => None,
        })
        .collect();
    // ADR-0042: a hold used after a terminal transition is the typestate check's N0103, not
    // N0101, so one mistake gets one code.
    let typestate = crate::typestate::findings(body, tcx);
    let terminal: HashSet<Span> = typestate
        .iter()
        .filter(|f| f.terminal)
        .map(|f| f.diagnostic.primary.span)
        .collect();
    let mut seen = HashSet::new();
    findings.retain(|f| {
        if let Finding::UseAfterMove { span, path, .. } = f {
            let local = check.paths.place(*path).local;
            let held = matches!(
                tcx.get(body.locals[local].ty),
                Ty::Hold(..) | Ty::Collection(..)
            );
            if held && terminal.contains(span) {
                return false;
            }
        }
        let local = root(&check, f);
        let key = match f {
            Finding::UseAfterMove { path, .. } => {
                if local.is_some_and(|l| in_loop.contains(&l)) {
                    return false;
                }
                (0, path.index())
            }
            Finding::Dropped { path, .. } => {
                if local.is_some_and(|l| hidden.contains(&l) || in_loop.contains(&l)) {
                    return false;
                }
                (1, path.index())
            }
            Finding::MovedInLoop { path, .. } => (2, path.index()),
            Finding::Shadowed { local, .. } => (3, local.into_raw().into_u32() as usize),
        };
        seen.insert(key)
    });

    // The other way round: a hold that is linearity's mistake (moved inside a loop, or used after
    // a move that is not a transition) gets no N0103 for the same cause.
    let moved_at: HashSet<(Span, Local)> = findings
        .iter()
        .filter_map(|f| match f {
            Finding::UseAfterMove { span, path, .. } => {
                Some((*span, check.paths.place(*path).local))
            }
            _ => None,
        })
        .collect();
    let typestate: Vec<Diagnostic> = typestate
        .into_iter()
        .filter(|f| match f.local {
            Some(l) => !in_loop.contains(&l) && !moved_at.contains(&(f.diagnostic.primary.span, l)),
            None => true,
        })
        .map(|f| f.diagnostic)
        .collect();

    let holds = crate::typestate::analyze(body, tcx);
    let report = report::Report::new(&check, &results, package, tcx, &holds);
    let mut out: Vec<Diagnostic> = findings.iter().map(|f| report.diagnostic(f)).collect();
    out.extend(typestate);
    out.sort_by_key(|d| (d.primary.span.start, d.code));
    out
}

/// Checks every body of `mir`.
pub fn check(
    package: &Package,
    mir: &Mir,
    tcx: &mut TyCtxt,
    skip: &HashSet<BodyId>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (id, body) in mir.bodies.iter() {
        if !skip.contains(&id) {
            out.extend(check_body(body, package, tcx));
        }
    }
    out
}
