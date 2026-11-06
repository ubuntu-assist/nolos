//! Reaching definitions: which assignments may have produced the value of a place. It is the
//! framework's test analysis, using every part of it: bitset state, move paths, edges.
//!
//! An assignment to a path replaces that path and everything inside it, so it kills their
//! definitions. It does not kill a definition of a containing path: assigning `_1.0` leaves
//! `_1.1` as `_1`'s definition made it.

use std::collections::HashMap;

use nolos_mir::*;

use crate::bitset::BitSet;
use crate::dataflow::{Analysis, Point, Root};
use crate::paths::{MovePaths, PathId};
use crate::visit::{stmt_places, terminator_places, PlaceAccess};

/// One definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Definition {
    /// What it defines.
    pub path: PathId,
    /// Where: a block and a point, or `None` for a parameter on entry.
    pub at: Option<(BlockId, Point)>,
}

/// The analysis; a state is the set of indices into [`ReachingDefs::definitions`].
#[derive(Debug)]
pub struct ReachingDefs {
    /// The body's move paths.
    pub paths: MovePaths,
    /// Every definition.
    pub definitions: Vec<Definition>,
    by_point: HashMap<(BlockId, Point), Vec<usize>>,
    by_path: HashMap<PathId, Vec<usize>>,
    params: Vec<usize>,
}

impl ReachingDefs {
    /// Collects the definitions of `body`.
    pub fn new(body: &Body) -> Self {
        let paths = MovePaths::new(body);
        let mut out = Self {
            paths,
            definitions: Vec::new(),
            by_point: HashMap::new(),
            by_path: HashMap::new(),
            params: Vec::new(),
        };
        for &param in &body.params {
            if let Some(path) = out.paths.lookup(&Place::local(param)) {
                let id = out.add(path, None);
                out.params.push(id);
            }
        }
        for block in body.reachable() {
            let data = &body.blocks[block];
            for (i, stmt) in data.stmts.iter().enumerate() {
                let mut found = Vec::new();
                stmt_places(body, stmt, &mut |place, access| {
                    if access == PlaceAccess::Define {
                        found.push(place.clone());
                    }
                });
                out.add_all(found, block, Point::Stmt(i));
            }
            let mut found = Vec::new();
            terminator_places(body, &data.terminator, &mut |place, access| {
                if access == PlaceAccess::Define {
                    found.push(place.clone());
                }
            });
            out.add_all(found, block, Point::Terminator);
        }
        out
    }

    fn add(&mut self, path: PathId, at: Option<(BlockId, Point)>) -> usize {
        let id = self.definitions.len();
        self.definitions.push(Definition { path, at });
        self.by_path.entry(path).or_default().push(id);
        id
    }

    fn add_all(&mut self, places: Vec<Place>, block: BlockId, point: Point) {
        for place in places {
            if let Some(path) = self.paths.lookup(&place) {
                let id = self.add(path, Some((block, point)));
                self.by_point.entry((block, point)).or_default().push(id);
            }
        }
    }

    /// The definitions in `state` of exactly `place`.
    pub fn of(&self, state: &BitSet, place: &Place) -> Vec<Definition> {
        let Some(path) = self.paths.lookup(place) else {
            return Vec::new();
        };
        state
            .iter()
            .map(|i| self.definitions[i])
            .filter(|d| d.path == path)
            .collect()
    }

    fn apply(&self, state: &mut BitSet, block: BlockId, point: Point) {
        for &id in self.by_point.get(&(block, point)).into_iter().flatten() {
            for part in self.paths.subtree(self.definitions[id].path) {
                for &killed in self.by_path.get(&part).into_iter().flatten() {
                    state.remove(killed);
                }
            }
            state.insert(id);
        }
    }
}

impl Analysis for ReachingDefs {
    type State = BitSet;

    fn initial(&self, _body: &Body, root: Root) -> BitSet {
        let mut state = BitSet::new(self.definitions.len());
        if root == Root::Body {
            for &id in &self.params {
                state.insert(id);
            }
        }
        state
    }

    fn stmt(&self, _body: &Body, state: &mut BitSet, block: BlockId, index: usize) {
        self.apply(state, block, Point::Stmt(index));
    }

    fn terminator(&self, _body: &Body, state: &mut BitSet, block: BlockId) {
        self.apply(state, block, Point::Terminator);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataflow::solve;
    use crate::test_support::{tuple_field, TestBody};

    #[test]
    fn an_assignment_kills_its_path_and_its_parts_but_not_its_container() {
        let mut t = TestBody::new();
        let a = t.local();
        let whole = Place::local(a);
        let part = tuple_field(a, 0);
        t.assign(whole.clone(), Rvalue::Tuple(Vec::new())); // stmt 0: `_1 = …`
        t.assign(part.clone(), Rvalue::Tuple(Vec::new())); // stmt 1: `_1.0 = …`
        t.assign(whole.clone(), Rvalue::Tuple(Vec::new())); // stmt 2: `_1 = …`
        t.ret();
        let body = t.finish();
        let entry = body.entry;

        let analysis = ReachingDefs::new(&body);
        let results = solve(&body, &analysis);
        let mut seen = Vec::new();
        results.replay(&body, &analysis, entry, |point, state| {
            let at = |ds: Vec<Definition>| ds.iter().filter_map(|d| d.at).map(|(_, p)| p).collect();
            let (w, p): (Vec<Point>, Vec<Point>) = (
                at(analysis.of(state, &whole)),
                at(analysis.of(state, &part)),
            );
            seen.push((point, w, p));
        });
        assert_eq!(
            seen,
            [
                (Point::Stmt(0), vec![], vec![]),
                (Point::Stmt(1), vec![Point::Stmt(0)], vec![]),
                // `_1.0 = …` leaves `_1`'s definition in place.
                (Point::Stmt(2), vec![Point::Stmt(0)], vec![Point::Stmt(1)]),
                // `_1 = …` replaces both.
                (Point::Terminator, vec![Point::Stmt(2)], vec![]),
            ]
        );
    }

    #[test]
    fn parameters_are_defined_on_entry_and_both_sides_of_a_branch_reach_the_join() {
        let mut t = TestBody::new();
        let c = t.param();
        let x = t.local();
        let (left, right, join) = (t.block(), t.block(), t.block());
        t.branch(c, left, right);
        t.select(left);
        t.assign(Place::local(x), Rvalue::Tuple(Vec::new()));
        t.goto(join);
        t.select(right);
        t.assign(Place::local(x), Rvalue::Tuple(Vec::new()));
        t.goto(join);
        t.select(join);
        t.ret();
        let body = t.finish();
        let entry = body.entry;

        let analysis = ReachingDefs::new(&body);
        let results = solve(&body, &analysis);
        let at_entry = results.entry(entry).unwrap();
        assert_eq!(analysis.of(at_entry, &Place::local(c))[0].at, None);
        let at_join = results.entry(join).unwrap();
        assert_eq!(analysis.of(at_join, &Place::local(x)).len(), 2);
        assert_eq!(analysis.of(at_join, &Place::local(c)).len(), 1);
    }
}
