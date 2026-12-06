//! The builder's state: locals, blocks, scopes and sub-CFGs.

use std::collections::{BTreeSet, HashMap};

use la_arena::{Arena, ArenaMap, Idx, RawIdx};
use nolos_hir as hir;
use nolos_hir::{BodyId, DefKind, Package};
use nolos_span::Span;
use nolos_typeck::{BodyTypes, Typeck};
use nolos_types::{Kind, Ty, TyCtxt, TyId};

use crate::*;

/// Lowers every flow and fn of a package with no errors.
pub fn build(package: &Package, types: &Typeck, tcx: &mut TyCtxt) -> Mir {
    build_some(package, types, tcx, &|_| true)
}

/// Lowers the flows and fns that `keep` selects. A package with errors elsewhere may be lowered
/// this way only for flows that, with everything they name, have none: the editor's hold states
/// (ADR-0061). The checks and the backends use [`build`] of a package with no errors.
pub fn build_some(
    package: &Package,
    types: &Typeck,
    tcx: &mut TyCtxt,
    keep: &dyn Fn(hir::DefId) -> bool,
) -> Mir {
    let mut mir = Mir::default();
    for (def, data) in package.defs.iter() {
        let (DefKind::Flow(sig) | DefKind::Fn(sig)) = &data.kind else {
            continue;
        };
        if !keep(def) {
            continue;
        }
        let Some(body_types) = types.bodies.get(sig.body) else {
            continue;
        };
        let ret = match types.items.get(&def).map(|&f| tcx.get(f).clone()) {
            Some(Ty::Fn { ret, .. }) => ret,
            _ => tcx.intern(Ty::Error),
        };
        let body = lower_body(package, sig.body, body_types, tcx, def, ret);
        mir.bodies.insert(sig.body, body);
    }
    mir
}

fn lower_body(
    package: &Package,
    id: BodyId,
    types: &BodyTypes,
    tcx: &mut TyCtxt,
    owner: hir::DefId,
    ret: TyId,
) -> Body {
    let h = &package.bodies[id];
    let span = h.blocks[h.root].span;
    let mut locals = Arena::new();
    let ret_local = locals.alloc(LocalData {
        name: None,
        ty: ret,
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
    let mut b = Builder {
        p: package,
        h,
        types,
        tcx,
        body: Body {
            owner,
            ret: ret_local,
            params: Vec::new(),
            locals,
            blocks,
            entry,
            defers: Vec::new(),
            closures: Vec::new(),
            field_tys: HashMap::new(),
        },
        cur: entry,
        map: ArenaMap::default(),
        scopes: vec![Vec::new()],
        ret_local,
        end: End::Return,
        ret_err: None,
        captured: Vec::new(),
    };
    b.ret_err = b.result_error(ret);
    for &param in &h.params {
        let local = b.bind_local(param);
        b.body.params.push(local);
    }
    let dest = Place::local(ret_local);
    b.block_into(h.root, &dest);
    b.pop_scope(span);
    b.terminate(TerminatorKind::Return, span);
    b.body
}

/// How the current sub-CFG ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Return,
    Defer,
    Closure,
}

/// A saved sub-CFG context; see [`Builder::enter`].
pub(crate) struct Saved {
    cur: BlockId,
    scopes: Vec<Vec<Local>>,
    ret_local: Local,
    end: End,
}

pub(crate) struct Builder<'a> {
    pub(crate) p: &'a Package,
    pub(crate) h: &'a hir::Body,
    pub(crate) types: &'a BodyTypes,
    pub(crate) tcx: &'a mut TyCtxt,
    pub(crate) body: Body,
    /// The block being filled. After `return` it is a fresh dead block.
    pub(crate) cur: BlockId,
    map: ArenaMap<hir::LocalId, Local>,
    scopes: Vec<Vec<Local>>,
    /// Where `return` puts its value: the result, or a temporary in a sub-CFG.
    pub(crate) ret_local: Local,
    pub(crate) end: End,
    /// The error type of the declared `Result`, if the body has one.
    pub(crate) ret_err: Option<TyId>,
    /// For each open sub-CFG: the first local of the sub-CFG, and the outer locals it used.
    captured: Vec<(u32, BTreeSet<u32>)>,
}

impl Builder<'_> {
    fn result_error(&self, ret: TyId) -> Option<TyId> {
        match self.tcx.get(ret) {
            Ty::Result(_, err) => Some(*err),
            _ => None,
        }
    }

    pub(crate) fn is_copy(&mut self, ty: TyId) -> bool {
        self.tcx.kind(ty) == Kind::Copy
    }

    /// `Copy` for a Copy type, `Move` otherwise.
    pub(crate) fn mode(&mut self, ty: TyId) -> UseMode {
        if self.is_copy(ty) {
            UseMode::Copy
        } else {
            UseMode::Move
        }
    }

    pub(crate) fn expr_ty(&mut self, e: hir::ExprId) -> TyId {
        match self.types.exprs.get(e) {
            Some(&t) => t,
            None => self.tcx.intern(Ty::Error),
        }
    }

    pub(crate) fn pat_ty(&mut self, p: hir::PatId) -> TyId {
        match self.types.pats.get(p) {
            Some(&t) => t,
            None => self.tcx.intern(Ty::Error),
        }
    }

    pub(crate) fn unit(&mut self) -> TyId {
        self.tcx.unit()
    }

    fn alloc_local(&mut self, data: LocalData) -> Local {
        let local = self.body.locals.alloc(data);
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(local);
        }
        local
    }

    /// A new temporary, dead at the end of the current scope.
    pub(crate) fn temp(&mut self, ty: TyId, span: Span) -> Local {
        self.alloc_local(LocalData {
            name: None,
            ty,
            shadows: None,
            span,
        })
    }

    /// A temporary with no scope: the caller ends it (`for`'s element, only on `Some`).
    pub(crate) fn unscoped_temp(&mut self, ty: TyId, span: Span) -> Local {
        self.body.locals.alloc(LocalData {
            name: None,
            ty,
            shadows: None,
            span,
        })
    }

    /// Puts `local` in the current scope.
    pub(crate) fn scope_local(&mut self, local: Local) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(local);
        }
    }

    /// The MIR local of a HIR binding, in the current scope.
    pub(crate) fn bind_local(&mut self, id: hir::LocalId) -> Local {
        let data = &self.h.locals[id];
        let ty = match self.types.locals.get(id) {
            Some(&t) => t,
            None => self.tcx.intern(Ty::Error),
        };
        let shadows = data.shadows.and_then(|s| self.map.get(s).copied());
        let local = self.alloc_local(LocalData {
            name: Some(self.p.text(data.name.symbol).to_owned()),
            ty,
            shadows,
            span: data.name.span,
        });
        self.map.insert(id, local);
        local
    }

    /// The MIR local of a use of a HIR binding, noted as captured by open sub-CFGs.
    pub(crate) fn use_local(&mut self, id: hir::LocalId) -> Option<Local> {
        let local = self.map.get(id).copied()?;
        let raw = local.into_raw().into_u32();
        for (first, used) in &mut self.captured {
            if raw < *first {
                used.insert(raw);
            }
        }
        Some(local)
    }

    /// Enters a sub-CFG (a `defer` or a lambda) at a new block.
    pub(crate) fn enter(&mut self, end: End, span: Span) -> (Saved, BlockId) {
        let entry = self.new_block(span);
        let ret_local = self.unscoped_temp_for_sub(span);
        let saved = Saved {
            cur: self.cur,
            scopes: std::mem::replace(&mut self.scopes, vec![Vec::new()]),
            ret_local: self.ret_local,
            end: self.end,
        };
        self.cur = entry;
        self.ret_local = ret_local;
        self.end = end;
        let first = u32::try_from(self.body.locals.len()).unwrap_or(u32::MAX);
        self.captured.push((first, BTreeSet::new()));
        (saved, entry)
    }

    fn unscoped_temp_for_sub(&mut self, span: Span) -> Local {
        let unit = self.unit();
        self.unscoped_temp(unit, span)
    }

    /// Leaves a sub-CFG, returning its captures in local order.
    pub(crate) fn leave(&mut self, saved: Saved) -> Vec<Capture> {
        let used = self
            .captured
            .pop()
            .map(|(_, used)| used)
            .unwrap_or_default();
        self.cur = saved.cur;
        self.scopes = saved.scopes;
        self.ret_local = saved.ret_local;
        self.end = saved.end;
        let mut captures = Vec::new();
        for raw in used {
            let local: Local = Idx::from_raw(RawIdx::from(raw));
            let ty = self.body.locals[local].ty;
            let mode = self.mode(ty);
            captures.push(Capture { local, mode });
        }
        captures
    }

    pub(crate) fn new_block(&mut self, span: Span) -> BlockId {
        self.body.blocks.alloc(BasicBlock {
            stmts: Vec::new(),
            terminator: Terminator {
                kind: TerminatorKind::Unset,
                span,
            },
        })
    }

    pub(crate) fn unreachable_block(&mut self, span: Span) -> BlockId {
        let block = self.new_block(span);
        self.body.blocks[block].terminator.kind = TerminatorKind::Unreachable;
        block
    }

    pub(crate) fn push(&mut self, kind: StmtKind, span: Span) {
        self.body.blocks[self.cur].stmts.push(Stmt { kind, span });
    }

    pub(crate) fn assign(&mut self, dest: &Place, rvalue: Rvalue, span: Span) {
        self.push(StmtKind::Assign(dest.clone(), rvalue), span);
    }

    /// Ends the current block. Control continues in whichever block the caller selects next.
    pub(crate) fn terminate(&mut self, kind: TerminatorKind, span: Span) {
        self.body.blocks[self.cur].terminator = Terminator { kind, span };
    }

    pub(crate) fn goto(&mut self, target: BlockId, span: Span) {
        self.terminate(TerminatorKind::Goto(target), span);
    }

    pub(crate) fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    /// Ends the innermost scope: `StorageDead` for its non-Copy locals, last bound first.
    pub(crate) fn pop_scope(&mut self, span: Span) {
        let locals = self.scopes.pop().unwrap_or_default();
        for local in locals.into_iter().rev() {
            let ty = self.body.locals[local].ty;
            if !self.is_copy(ty) {
                self.push(StmtKind::StorageDead(local), span);
            }
        }
    }

    /// Ends the current sub-CFG here (`return`), then continues in a dead block.
    pub(crate) fn leave_early(&mut self, span: Span) {
        let kind = match self.end {
            End::Return => TerminatorKind::Return,
            End::Defer => TerminatorKind::DeferEnd,
            End::Closure => TerminatorKind::ClosureEnd(Operand::Place(
                Place::local(self.ret_local),
                UseMode::Move,
            )),
        };
        self.terminate(kind, span);
        self.cur = self.new_block(span);
    }
}
