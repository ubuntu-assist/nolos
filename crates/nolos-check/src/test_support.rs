//! Hand-built MIR bodies for unit tests.

use la_arena::{Arena, Idx, RawIdx};
use nolos_mir::*;
use nolos_span::{SourceMap, Span};
use nolos_types::{Ty, TyCtxt, TyId};

/// `_local.index`.
pub(crate) fn tuple_field(local: Local, index: u32) -> Place {
    Place::local(local).project(Projection::Tuple(index))
}

/// Builds a [`Body`] block by block. A new body has one block selected, and a `_0` result.
pub(crate) struct TestBody {
    body: Body,
    cur: BlockId,
    span: Span,
    ty: TyId,
}

impl TestBody {
    pub(crate) fn new() -> Self {
        let mut sources = SourceMap::new();
        let file = sources.add("test.nolos", "").unwrap();
        let span = Span::new(file, 0, 0);
        let ty = TyCtxt::new().intern(Ty::Int);
        let mut locals = Arena::new();
        let ret = locals.alloc(LocalData {
            name: None,
            ty,
            shadows: None,
            span,
        });
        let mut blocks = Arena::new();
        let entry = blocks.alloc(BasicBlock {
            stmts: Vec::new(),
            terminator: Terminator {
                kind: TerminatorKind::Unset,
                span,
            },
        });
        Self {
            body: Body {
                owner: Idx::from_raw(RawIdx::from(0)),
                ret,
                params: Vec::new(),
                locals,
                blocks,
                entry,
                defers: Vec::new(),
                closures: Vec::new(),
                field_tys: std::collections::HashMap::new(),
            },
            cur: entry,
            span,
            ty,
        }
    }

    pub(crate) fn local(&mut self) -> Local {
        self.body.locals.alloc(LocalData {
            name: None,
            ty: self.ty,
            shadows: None,
            span: self.span,
        })
    }

    pub(crate) fn param(&mut self) -> Local {
        let local = self.local();
        self.body.params.push(local);
        local
    }

    pub(crate) fn block(&mut self) -> BlockId {
        self.body.blocks.alloc(BasicBlock {
            stmts: Vec::new(),
            terminator: Terminator {
                kind: TerminatorKind::Unset,
                span: self.span,
            },
        })
    }

    pub(crate) fn select(&mut self, block: BlockId) {
        self.cur = block;
    }

    pub(crate) fn moved(&self, place: Place) -> Rvalue {
        Rvalue::Use(Operand::Place(place, UseMode::Move))
    }

    pub(crate) fn assign(&mut self, dest: Place, r: Rvalue) {
        let stmt = Stmt {
            kind: StmtKind::Assign(dest, r),
            span: self.span,
        };
        self.body.blocks[self.cur].stmts.push(stmt);
    }

    /// A statement with no effect on places of interest.
    pub(crate) fn nop(&mut self) {
        let ret = self.body.ret;
        self.assign(Place::local(ret), Rvalue::Tuple(Vec::new()));
    }

    pub(crate) fn terminate(&mut self, kind: TerminatorKind) {
        self.body.blocks[self.cur].terminator.kind = kind;
    }

    pub(crate) fn goto(&mut self, target: BlockId) {
        self.terminate(TerminatorKind::Goto(target));
    }

    pub(crate) fn ret(&mut self) {
        self.terminate(TerminatorKind::Return);
    }

    pub(crate) fn branch(&mut self, cond: Local, then: BlockId, otherwise: BlockId) {
        self.terminate(TerminatorKind::Branch {
            cond: Operand::Place(Place::local(cond), UseMode::Copy),
            then,
            otherwise,
        });
    }

    pub(crate) fn switch(&mut self, on: Local, arms: &[(&str, BlockId)]) {
        self.terminate(TerminatorKind::Switch {
            place: Place::local(on),
            arms: arms.iter().map(|(n, b)| ((*n).to_owned(), *b)).collect(),
            otherwise: None,
        });
    }

    pub(crate) fn defer(&mut self, outcome: Local, entry: BlockId, target: BlockId) {
        self.body.defers.push(Defer {
            probe: Operand::Place(Place::local(outcome), UseMode::Move),
            header: Vec::new(),
            captures: Vec::new(),
            outcome,
            entry,
            arms: Vec::new(),
            span: self.span,
        });
        let id = self.body.defers.len() - 1;
        self.terminate(TerminatorKind::Defer { id, target });
    }

    pub(crate) fn closure(&mut self, dest: Local, param: Local, entry: BlockId) {
        self.body.closures.push(Closure {
            param,
            captures: Vec::new(),
            entry,
        });
        let id = self.body.closures.len() - 1;
        self.assign(Place::local(dest), Rvalue::Closure(id));
    }

    pub(crate) fn finish(self) -> Body {
        self.body
    }
}
