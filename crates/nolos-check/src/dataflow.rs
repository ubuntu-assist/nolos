//! A generic forward dataflow solver over MIR (`docs/03-type-system.md` §4, ADR-0029).
//!
//! An [`Analysis`] gives a [`Lattice`] state and the transfer functions; [`solve`] runs a
//! worklist to the least fixed point, one state per block, and [`Results::replay`] recovers the
//! state at each point inside a block, which is where diagnostics are reported. States must
//! grow monotonically under [`Lattice::join`], and the lattice must have finite height, so the
//! solver terminates.
//!
//! Three things are specific to MIR (ADR-0029):
//! - **Edges carry meaning.** [`Analysis::edge`] sees which [`Edge`] control takes: a variant
//!   part exists only on its own `Switch` arm, and a `defer` moves its captures only on the
//!   edge that continues the flow.
//! - **`defer` arms** are entered from the `Defer` terminator through [`Edge::DeferEntry`], so
//!   an arm starts from the state at the defer site.
//! - **Lambdas** are extra roots with their own [`Analysis::initial`] state. They capture only
//!   Copy values (N0317), so nothing flows into them from the enclosing body.

use std::collections::BTreeSet;

use nolos_mir::*;

/// A join-semilattice: the state at a point where control paths meet.
pub trait Lattice: Clone + PartialEq {
    /// Merges `other` into `self`; returns whether `self` changed.
    fn join(&mut self, other: &Self) -> bool;
}

/// A pair joins component-wise. Two [`crate::bitset::BitSet`]s over paths give the states of
/// `03` §4: "maybe unmoved" and "maybe moved" together are `MaybeMoved`.
impl<A: Lattice, B: Lattice> Lattice for (A, B) {
    fn join(&mut self, other: &Self) -> bool {
        let first = self.0.join(&other.0);
        let second = self.1.join(&other.1);
        first || second
    }
}

/// A way control leaves a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edge {
    /// `Goto`, or the return of a `Call`.
    Next,
    /// A `Branch`, with the condition's value.
    Branch(bool),
    /// A `Switch` arm: the switched place and the variant.
    Arm {
        /// The place switched on.
        place: Place,
        /// The arm's variant.
        variant: String,
    },
    /// A `Switch`'s `otherwise`: the place switched on, and the arms it did not match.
    Otherwise {
        /// The place switched on.
        place: Place,
        /// The variants of the `Switch`'s arms.
        arms: Vec<String>,
    },
    /// From a `Defer` into its arms: later, when the runtime has a result.
    DeferEntry(usize),
    /// From a `Defer` on through the flow.
    DeferContinue(usize),
}

/// The edges leaving a terminator, with their targets.
pub fn edges(body: &Body, term: &TerminatorKind) -> Vec<(Edge, BlockId)> {
    match term {
        TerminatorKind::Goto(target) | TerminatorKind::Call { target, .. } => {
            vec![(Edge::Next, *target)]
        }
        TerminatorKind::Branch {
            then, otherwise, ..
        } => vec![
            (Edge::Branch(true), *then),
            (Edge::Branch(false), *otherwise),
        ],
        TerminatorKind::Switch {
            place,
            arms,
            otherwise,
        } => arms
            .iter()
            .map(|(name, b)| {
                let edge = Edge::Arm {
                    place: place.clone(),
                    variant: name.clone(),
                };
                (edge, *b)
            })
            .chain(otherwise.iter().map(|b| {
                let edge = Edge::Otherwise {
                    place: place.clone(),
                    arms: arms.iter().map(|(name, _)| name.clone()).collect(),
                };
                (edge, *b)
            }))
            .collect(),
        TerminatorKind::Defer { id, target } => {
            let mut out = vec![(Edge::DeferContinue(*id), *target)];
            out.extend(
                body.defers
                    .get(*id)
                    .map(|d| (Edge::DeferEntry(*id), d.entry)),
            );
            out
        }
        TerminatorKind::Return
        | TerminatorKind::DeferEnd
        | TerminatorKind::ClosureEnd(_)
        | TerminatorKind::Unreachable
        | TerminatorKind::Unset => Vec::new(),
    }
}

/// Where the solver starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    /// The body's entry block.
    Body,
    /// A lambda, by its index in [`Body::closures`].
    Closure(usize),
}

/// A forward analysis.
pub trait Analysis {
    /// The state at each point.
    type State: Lattice;

    /// The state on entry to `root`.
    fn initial(&self, body: &Body, root: Root) -> Self::State;

    /// The effect of a statement.
    fn stmt(&self, body: &Body, state: &mut Self::State, block: BlockId, index: usize);

    /// The effect of a terminator, on every edge leaving it.
    fn terminator(&self, body: &Body, state: &mut Self::State, block: BlockId);

    /// The effect of taking one edge, after [`Analysis::terminator`].
    fn edge(&self, _body: &Body, _state: &mut Self::State, _edge: &Edge) {}

    /// Whether control can take `edge` from `state`. The solver does not follow an edge that
    /// cannot be taken, so a state must only ever make more edges feasible as it grows.
    fn feasible(&self, _body: &Body, _state: &Self::State, _edge: &Edge) -> bool {
        true
    }
}

/// A point inside a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Point {
    /// Before the statement at this index.
    Stmt(usize),
    /// Before the terminator.
    Terminator,
}

/// The solution: the state on entry to each block.
#[derive(Debug)]
pub struct Results<S> {
    entries: Vec<Option<S>>,
}

fn index(block: BlockId) -> usize {
    block.into_raw().into_u32() as usize
}

impl<S> Results<S> {
    /// The state on entry to `block`, or `None` if control never reaches it.
    pub fn entry(&self, block: BlockId) -> Option<&S> {
        self.entries.get(index(block)).and_then(Option::as_ref)
    }
}

impl<S: Lattice> Results<S> {
    /// Calls `visit` with the state before each point of `block`, in order.
    pub fn replay<A: Analysis<State = S>>(
        &self,
        body: &Body,
        analysis: &A,
        block: BlockId,
        mut visit: impl FnMut(Point, &S),
    ) {
        let Some(entry) = self.entry(block) else {
            return;
        };
        let mut state = entry.clone();
        for i in 0..body.blocks[block].stmts.len() {
            visit(Point::Stmt(i), &state);
            analysis.stmt(body, &mut state, block, i);
        }
        visit(Point::Terminator, &state);
    }

    /// The state after `block`'s terminator, before any edge.
    pub fn exit<A: Analysis<State = S>>(
        &self,
        body: &Body,
        analysis: &A,
        block: BlockId,
    ) -> Option<S> {
        let mut state = self.entry(block)?.clone();
        transfer(body, analysis, &mut state, block);
        Some(state)
    }
}

fn transfer<A: Analysis>(body: &Body, analysis: &A, state: &mut A::State, block: BlockId) {
    for i in 0..body.blocks[block].stmts.len() {
        analysis.stmt(body, state, block, i);
    }
    analysis.terminator(body, state, block);
}

/// Numbers the blocks in reverse postorder of the CFG with its `defer` edges, so the worklist
/// visits a block after its predecessors where it can, which keeps iteration counts low.
fn reverse_postorder(body: &Body, roots: &[BlockId]) -> Vec<usize> {
    let mut order = vec![usize::MAX; body.blocks.len()];
    let mut seen = vec![false; body.blocks.len()];
    let mut postorder = Vec::new();
    for &root in roots {
        if seen[index(root)] {
            continue;
        }
        seen[index(root)] = true;
        // An explicit stack, because a long flow must not overflow the compiler's own.
        let mut stack = vec![(root, edges(body, &body.blocks[root].terminator.kind), 0)];
        while let Some((block, out, next)) = stack.last_mut() {
            if let Some((_, target)) = out.get(*next).cloned() {
                *next += 1;
                if !seen[index(target)] {
                    seen[index(target)] = true;
                    let out = edges(body, &body.blocks[target].terminator.kind);
                    stack.push((target, out, 0));
                }
            } else {
                postorder.push(*block);
                stack.pop();
            }
        }
    }
    for (rank, block) in postorder.into_iter().rev().enumerate() {
        order[index(block)] = rank;
    }
    order
}

/// Runs `analysis` on `body` to its least fixed point.
pub fn solve<A: Analysis>(body: &Body, analysis: &A) -> Results<A::State> {
    let mut roots = vec![(body.entry, Root::Body)];
    let reachable = body.reachable();
    for (id, closure) in body.closures.iter().enumerate() {
        if reachable.contains(&closure.entry) {
            roots.push((closure.entry, Root::Closure(id)));
        }
    }
    let starts: Vec<BlockId> = roots.iter().map(|(b, _)| *b).collect();
    let rank = reverse_postorder(body, &starts);
    let by_rank: std::collections::HashMap<usize, BlockId> =
        reachable.iter().map(|&b| (rank[index(b)], b)).collect();

    let mut entries: Vec<Option<A::State>> = vec![None; body.blocks.len()];
    let mut worklist = BTreeSet::new();
    for (block, root) in roots {
        entries[index(block)] = Some(analysis.initial(body, root));
        worklist.insert(rank[index(block)]);
    }

    while let Some(next) = worklist.pop_first() {
        let Some(&block) = by_rank.get(&next) else {
            continue;
        };
        let Some(mut state) = entries[index(block)].clone() else {
            continue;
        };
        transfer(body, analysis, &mut state, block);
        for (edge, target) in edges(body, &body.blocks[block].terminator.kind) {
            if !analysis.feasible(body, &state, &edge) {
                continue;
            }
            let mut out = state.clone();
            analysis.edge(body, &mut out, &edge);
            let changed = match &mut entries[index(target)] {
                Some(entry) => entry.join(&out),
                slot @ None => {
                    *slot = Some(out);
                    true
                }
            };
            if changed {
                worklist.insert(rank[index(target)]);
            }
        }
    }
    Results { entries }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitset::BitSet;
    use crate::test_support::TestBody;

    /// Counts visits to check that a block is processed only while its state changes.
    struct Seen {
        bits: usize,
    }

    impl Analysis for Seen {
        type State = BitSet;

        fn initial(&self, _: &Body, _: Root) -> BitSet {
            BitSet::new(self.bits)
        }

        fn stmt(&self, _: &Body, state: &mut BitSet, block: BlockId, index: usize) {
            state.insert(block.into_raw().into_u32() as usize * 4 + index);
        }

        fn terminator(&self, _: &Body, _: &mut BitSet, _: BlockId) {}

        fn edge(&self, _: &Body, state: &mut BitSet, edge: &Edge) {
            if matches!(edge, Edge::Arm { variant, .. } if variant == "A") {
                state.insert(self.bits - 1);
            }
        }
    }

    #[test]
    fn pairs_join_component_wise_like_the_moved_states() {
        let mut unmoved = BitSet::new(1);
        unmoved.insert(0);
        let moved = BitSet::new(1);
        // One path moved it and the other did not: `MaybeMoved` is both bits.
        let mut a = (unmoved.clone(), moved.clone());
        let b = (moved, unmoved);
        assert!(a.join(&b));
        assert!(a.0.contains(0) && a.1.contains(0));
        assert!(!a.join(&b), "joining again changes nothing");
    }

    #[test]
    fn a_diamond_joins_both_sides_and_dead_blocks_stay_unreached() {
        let mut t = TestBody::new();
        let c = t.local();
        let (left, right, join, dead) = (t.block(), t.block(), t.block(), t.block());
        t.branch(c, left, right);
        t.select(left);
        t.nop();
        t.goto(join);
        t.select(right);
        t.nop();
        t.goto(join);
        t.select(join);
        t.ret();
        t.select(dead);
        t.ret();
        let body = t.finish();

        let results = solve(&body, &Seen { bits: 64 });
        let at_join = results.entry(join).unwrap();
        assert!(at_join.contains(index(left) * 4) && at_join.contains(index(right) * 4));
        assert!(results.entry(dead).is_none());
    }

    #[test]
    fn a_loop_reaches_a_fixed_point() {
        let mut t = TestBody::new();
        let c = t.local();
        let (head, body_bb, exit) = (t.block(), t.block(), t.block());
        t.goto(head);
        t.select(head);
        t.branch(c, body_bb, exit);
        t.select(body_bb);
        t.nop();
        t.goto(head);
        t.select(exit);
        t.ret();
        let body = t.finish();

        let results = solve(&body, &Seen { bits: 64 });
        assert!(
            results.entry(head).unwrap().contains(index(body_bb) * 4),
            "the back edge carries the loop body's effect to the header"
        );
    }

    #[test]
    fn edge_effects_apply_to_their_edge_only() {
        let mut t = TestBody::new();
        let s = t.local();
        let (a, b) = (t.block(), t.block());
        t.switch(s, &[("A", a), ("B", b)]);
        t.select(a);
        t.ret();
        t.select(b);
        t.ret();
        let body = t.finish();

        let results = solve(&body, &Seen { bits: 64 });
        assert!(results.entry(a).unwrap().contains(63));
        assert!(!results.entry(b).unwrap().contains(63));
    }

    #[test]
    fn defer_arms_start_from_the_defer_site() {
        let mut t = TestBody::new();
        let (outcome, arm, after) = (t.local(), t.block(), t.block());
        t.nop();
        t.defer(outcome, arm, after);
        t.select(arm);
        t.terminate(TerminatorKind::DeferEnd);
        t.select(after);
        t.ret();
        let body = t.finish();
        let entry = body.entry;

        let results = solve(&body, &Seen { bits: 64 });
        assert!(results.entry(arm).unwrap().contains(index(entry) * 4));
        assert!(results.entry(after).unwrap().contains(index(entry) * 4));
    }

    #[test]
    fn lambdas_are_roots_with_their_own_initial_state() {
        let mut t = TestBody::new();
        let (f, param, entry) = (t.local(), t.local(), t.block());
        t.closure(f, param, entry);
        t.ret();
        t.select(entry);
        t.nop();
        t.terminate(TerminatorKind::ClosureEnd(Operand::Place(
            Place::local(param),
            UseMode::Copy,
        )));
        let body = t.finish();
        let start = body.entry;

        let results = solve(&body, &Seen { bits: 64 });
        let at_entry = results.entry(entry).unwrap();
        assert!(!at_entry.contains(index(start) * 4), "nothing flows in");
    }

    #[test]
    fn replay_shows_the_state_before_each_point() {
        let mut t = TestBody::new();
        t.nop();
        t.nop();
        t.ret();
        let body = t.finish();
        let entry = body.entry;
        let analysis = Seen { bits: 64 };

        let results = solve(&body, &analysis);
        let mut counts = Vec::new();
        results.replay(&body, &analysis, entry, |point, state| {
            counts.push((point, state.count()));
        });
        assert_eq!(
            counts,
            [
                (Point::Stmt(0), 0),
                (Point::Stmt(1), 1),
                (Point::Terminator, 2)
            ]
        );
        assert_eq!(results.exit(&body, &analysis, entry).unwrap().count(), 2);
    }
}
