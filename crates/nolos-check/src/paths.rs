//! Move paths: the places a body distinguishes, as a tree (ADR-0029 decision 2).
//!
//! Destructuring moves each part of a value, and `_` moves nothing, so what matters is not
//! whether a local was moved but which of its parts were. A [`MovePaths`] gives each place the
//! body mentions a dense [`PathId`], for use as a [`crate::bitset::BitSet`] index, and knows how
//! paths nest. `_3` is the parent of `_3.0`, and `_3.Ok.0` of `_3.Ok.0.1`.

use std::collections::HashMap;

use nolos_mir::*;

use crate::visit::{stmt_places, terminator_places};

/// A move path; an index into [`MovePaths`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathId(u32);

impl PathId {
    /// The bit index of this path.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug)]
struct PathData {
    place: Place,
    parent: Option<PathId>,
    children: Vec<PathId>,
}

/// The move paths of one body.
#[derive(Debug, Default)]
pub struct MovePaths {
    paths: Vec<PathData>,
    ids: HashMap<Place, PathId>,
}

impl MovePaths {
    /// Every local of `body`, and every place its reachable blocks mention with its prefixes.
    pub fn new(body: &Body) -> Self {
        let mut out = Self::default();
        for (local, _) in body.locals.iter() {
            out.intern(&Place::local(local));
        }
        for block in body.reachable() {
            let data = &body.blocks[block];
            let mut add = |place: &Place, _| {
                out.intern(place);
            };
            for stmt in &data.stmts {
                stmt_places(body, stmt, &mut add);
            }
            terminator_places(body, &data.terminator, &mut add);
        }
        out
    }

    /// The path of `place`, creating it and its prefixes if new.
    fn intern(&mut self, place: &Place) -> PathId {
        if let Some(&id) = self.ids.get(place) {
            return id;
        }
        let parent = place.projection.split_last().map(|(_, rest)| {
            self.intern(&Place {
                local: place.local,
                projection: rest.to_vec(),
            })
        });
        let id = PathId(u32::try_from(self.paths.len()).unwrap_or(u32::MAX));
        self.paths.push(PathData {
            place: place.clone(),
            parent,
            children: Vec::new(),
        });
        self.ids.insert(place.clone(), id);
        if let Some(parent) = parent {
            self.paths[parent.index()].children.push(id);
        }
        id
    }

    /// How many paths there are: the domain of a [`crate::bitset::BitSet`] over them.
    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// Whether there are no paths.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The path of `place`, if the body mentions it.
    pub fn lookup(&self, place: &Place) -> Option<PathId> {
        self.ids.get(place).copied()
    }

    /// The place of `path`.
    pub fn place(&self, path: PathId) -> &Place {
        &self.paths[path.index()].place
    }

    /// The path that `path` is a part of.
    pub fn parent(&self, path: PathId) -> Option<PathId> {
        self.paths[path.index()].parent
    }

    /// The direct parts of `path`.
    pub fn children(&self, path: PathId) -> &[PathId] {
        &self.paths[path.index()].children
    }

    /// `path` and every part of it, at any depth. Moving a value moves all of these.
    pub fn subtree(&self, path: PathId) -> Vec<PathId> {
        let mut out = vec![path];
        let mut next = 0;
        while let Some(&p) = out.get(next) {
            next += 1;
            out.extend_from_slice(self.children(p));
        }
        out
    }

    /// The paths that contain `path`, innermost first, without `path` itself.
    pub fn ancestors(&self, path: PathId) -> Vec<PathId> {
        let mut out = Vec::new();
        let mut cur = self.parent(path);
        while let Some(p) = cur {
            out.push(p);
            cur = self.parent(p);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{tuple_field, TestBody};

    #[test]
    fn places_form_a_tree_with_their_prefixes() {
        let mut t = TestBody::new();
        let (a, b) = (t.local(), t.local());
        // `_1.0.Ok.0` is mentioned; its prefixes `_1.0` and `_1.0.Ok…` are implied.
        let deep = Place::local(a)
            .project(Projection::Tuple(0))
            .project(Projection::Variant("Ok".to_owned(), 0));
        t.assign(
            Place::local(b),
            Rvalue::Use(Operand::Place(deep.clone(), UseMode::Move)),
        );
        t.ret();
        let body = t.finish();

        let paths = MovePaths::new(&body);
        let root = paths.lookup(&Place::local(a)).unwrap();
        let mid = paths.lookup(&tuple_field(a, 0)).unwrap();
        let leaf = paths.lookup(&deep).unwrap();

        assert_eq!(paths.parent(leaf), Some(mid));
        assert_eq!(paths.parent(mid), Some(root));
        assert_eq!(paths.parent(root), None);
        assert_eq!(paths.children(root), [mid]);
        assert_eq!(paths.subtree(root), [root, mid, leaf]);
        assert_eq!(paths.subtree(leaf), [leaf]);
        assert_eq!(paths.ancestors(leaf), [mid, root]);
        assert_eq!(paths.place(leaf), &deep);
        assert!(paths.lookup(&tuple_field(a, 1)).is_none(), "not mentioned");
        assert!(
            paths.lookup(&Place::local(b)).is_some(),
            "every local has a path"
        );
    }

    #[test]
    fn siblings_are_separate_paths() {
        let mut t = TestBody::new();
        let (a, x, y) = (t.local(), t.local(), t.local());
        t.assign(Place::local(x), t.moved(tuple_field(a, 0)));
        t.assign(Place::local(y), t.moved(tuple_field(a, 1)));
        t.ret();
        let body = t.finish();

        let paths = MovePaths::new(&body);
        let (zero, one) = (
            paths.lookup(&tuple_field(a, 0)).unwrap(),
            paths.lookup(&tuple_field(a, 1)).unwrap(),
        );
        assert_ne!(zero, one);
        assert_eq!(paths.subtree(zero), [zero]);
        let root = paths.lookup(&Place::local(a)).unwrap();
        assert_eq!(paths.children(root), [zero, one]);
    }
}
