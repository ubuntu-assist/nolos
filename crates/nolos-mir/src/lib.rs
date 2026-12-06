//! MIR and the control-flow graph builder (`docs/03-type-system.md` §3, ADR-0029).
//!
//! Each flow and fn body becomes a [`Body`]: a CFG of basic blocks over explicit [`Place`]s.
//! Every use says how it uses its place ([`UseMode`]), so the checks of `nolos-check` read the
//! MIR without knowing about kinds, `@copy` fields or borrowing methods. MIR is built only for
//! a package with no errors, and it reports nothing itself.

#![deny(unsafe_code)]

mod build;
mod lower;
mod pattern;
mod print;

use std::collections::HashMap;

use la_arena::{Arena, ArenaMap, Idx};
use nolos_hir::{BodyId, DefId, Res, ScalarLit};
use nolos_span::Span;
use nolos_syntax::ast::{BinOp, UnOp};
use nolos_types::TyId;

pub use build::{build, build_some};
pub use print::print_module;

/// Identifies a [`LocalData`] in its [`Body`].
pub type Local = Idx<LocalData>;
/// Identifies a [`BasicBlock`] in its [`Body`].
pub type BlockId = Idx<BasicBlock>;

/// The MIR of a package.
#[derive(Debug, Default)]
pub struct Mir {
    /// The MIR of each flow and fn body.
    pub bodies: ArenaMap<BodyId, Body>,
}

/// One flow or fn.
#[derive(Debug)]
pub struct Body {
    /// The flow or fn.
    pub owner: DefId,
    /// The local holding the result.
    pub ret: Local,
    /// Parameter locals, in order.
    pub params: Vec<Local>,
    /// Every local: result, parameters, bindings and temporaries.
    pub locals: Arena<LocalData>,
    /// Every block, including dead ones; see [`Body::reachable`].
    pub blocks: Arena<BasicBlock>,
    /// Where the body starts.
    pub entry: BlockId,
    /// `defer reconcile` records; [`TerminatorKind::Defer`] names them by index.
    pub defers: Vec<Defer>,
    /// Lambdas; [`Rvalue::Closure`] names them by index.
    pub closures: Vec<Closure>,
    /// The type of each place with a `.name` projection. Built-in fields such as
    /// `Receipt::amount` depend on inference, so a later phase cannot work them out.
    pub field_tys: HashMap<Place, TyId>,
}

/// A local variable or temporary.
#[derive(Clone, Debug)]
pub struct LocalData {
    /// Its source name; `None` for a temporary.
    pub name: Option<String>,
    /// Its type.
    pub ty: TyId,
    /// The binding of the same name it hides, for N0105.
    pub shadows: Option<Local>,
    /// Where it is bound.
    pub span: Span,
}

/// A local and a path into it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    /// The local.
    pub local: Local,
    /// Steps into it.
    pub projection: Vec<Projection>,
}

impl Place {
    /// The whole of `local`.
    pub fn local(local: Local) -> Self {
        Self {
            local,
            projection: Vec::new(),
        }
    }

    /// This place, one step further.
    pub fn project(&self, step: Projection) -> Self {
        let mut out = self.clone();
        out.projection.push(step);
        out
    }
}

/// A step into a value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Projection {
    /// `.name` of a record, a hold or a handle.
    Field(String),
    /// `.0` of a tuple.
    Tuple(u32),
    /// `.Variant.0`: a payload, which exists only on that arm of a `Switch`.
    Variant(String, u32),
}

/// How a place is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UseMode {
    /// The value leaves the place. Every linear or affine use that consumes is a move.
    Move,
    /// The value is duplicated.
    Copy,
    /// The value stays: an `@copy` field, or a borrow.
    Read,
}

/// A value used by an rvalue, a call or a branch.
#[derive(Clone, Debug)]
pub enum Operand {
    /// A place and how it is used.
    Place(Place, UseMode),
    /// A literal.
    Lit(ScalarLit),
    /// A name that is not a local, with any unresolved path tail: an account, a currency, a
    /// rounding mode, a plain variant, `R::collection`, or a fn as a value.
    Item(Res, Vec<String>),
}

/// A piece of a string.
#[derive(Clone, Debug)]
pub enum StrPiece {
    /// Text.
    Text(String),
    /// An interpolated value.
    Value(Operand),
}

/// What an assignment computes.
#[derive(Clone, Debug)]
pub enum Rvalue {
    /// The operand itself.
    Use(Operand),
    /// A string.
    Str(Vec<StrPiece>),
    /// `a op b`.
    Binary(BinOp, Operand, Operand),
    /// `op a`.
    Unary(UnOp, Operand),
    /// `(a, b)`, or `()` when empty.
    Tuple(Vec<Operand>),
    /// `[a, b]`.
    List(Vec<Operand>),
    /// A variant with its payload, e.g. `Ok(x)`.
    Variant(String, Vec<Operand>),
    /// A lambda; the index is in [`Body::closures`].
    Closure(usize),
}

/// A statement.
#[derive(Clone, Debug)]
pub struct Stmt {
    /// What it does.
    pub kind: StmtKind,
    /// Where it comes from.
    pub span: Span,
}

/// The kinds of [`Stmt`].
#[derive(Clone, Debug)]
pub enum StmtKind {
    /// `place = rvalue`.
    Assign(Place, Rvalue),
    /// A use with no value.
    Use(Place, UseMode),
    /// The local's scope ended. Only non-Copy locals have one (ADR-0029 decision 3).
    StorageDead(Local),
}

/// What a call calls.
#[derive(Clone, Debug)]
pub enum Callee {
    /// A flow, fn or tariff.
    Def(DefId),
    /// `R::op`, including `R::expect`.
    Rail(DefId, String),
    /// `receiver.name(…)`; the receiver is the first argument.
    Method(String),
    /// `Type::name(…)`.
    Static(String, String),
    /// A prelude function.
    Prelude(String),
    /// A function of a built-in package, e.g. `fx::quote`.
    Builtin(String),
    /// `escalate(value [, evidence])`.
    Escalate,
    /// The next element of a `for` loop's list: `Some(x)`, or `None` when it is exhausted.
    ListNext,
    /// A function value.
    Value(Operand),
}

/// A call argument.
#[derive(Clone, Debug)]
pub struct CallArg {
    /// Its name, for a named argument.
    pub name: Option<String>,
    /// The value.
    pub value: Operand,
}

/// How a block ends.
#[derive(Clone, Debug)]
pub struct Terminator {
    /// What it does.
    pub kind: TerminatorKind,
    /// Where it comes from.
    pub span: Span,
}

/// The kinds of [`Terminator`].
#[derive(Clone, Debug)]
pub enum TerminatorKind {
    /// Continue at a block.
    Goto(BlockId),
    /// On a `Bool`.
    Branch {
        /// The condition.
        cond: Operand,
        /// Taken when true.
        then: BlockId,
        /// Taken when false.
        otherwise: BlockId,
    },
    /// On a variant of `place`: `Outcome`, `Result`, `Option` or an enum.
    Switch {
        /// The value switched on; it is read, and its arms move out of it.
        place: Place,
        /// Variant names and their blocks.
        arms: Vec<(String, BlockId)>,
        /// The catch-all, if any.
        otherwise: Option<BlockId>,
    },
    /// Leave the flow or fn.
    Return,
    /// Call, assign `dest`, and continue at `target`.
    Call {
        /// What is called.
        callee: Callee,
        /// Arguments in source order.
        args: Vec<CallArg>,
        /// Receives the result.
        dest: Place,
        /// Where control continues.
        target: BlockId,
    },
    /// Schedule a `defer reconcile` and continue at `target`.
    Defer {
        /// Its index in [`Body::defers`].
        id: usize,
        /// Where the flow continues.
        target: BlockId,
    },
    /// The end of a `defer` arm.
    DeferEnd,
    /// The end of a lambda, with its value.
    ClosureEnd(Operand),
    /// Cannot be reached in a program that passes the exhaustiveness check.
    Unreachable,
    /// Not terminated yet; never left in a reachable block ([`Body::verify`]).
    Unset,
}

/// A statement list and how it ends.
#[derive(Clone, Debug)]
pub struct BasicBlock {
    /// Statements in order.
    pub stmts: Vec<Stmt>,
    /// How it ends.
    pub terminator: Terminator,
}

/// A captured local and how it is captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    /// The local of the enclosing body.
    pub local: Local,
    /// `Move` for a non-Copy value, `Copy` otherwise.
    pub mode: UseMode,
}

/// A `defer reconcile`. Control enters at `entry` later, when the runtime has a result.
#[derive(Clone, Debug)]
pub struct Defer {
    /// The probe, moved in.
    pub probe: Operand,
    /// Header arguments (`every`, `until`), evaluated before anything is captured.
    pub header: Vec<CallArg>,
    /// Values moved into or copied for the arms.
    pub captures: Vec<Capture>,
    /// The result the arms `Switch` on.
    pub outcome: Local,
    /// The block that `Switch`es on `outcome`.
    pub entry: BlockId,
    /// Each arm's variant and pattern, for diagnostics.
    pub arms: Vec<(String, Span)>,
    /// The whole expression.
    pub span: Span,
}

/// A lambda.
#[derive(Clone, Debug)]
pub struct Closure {
    /// Its parameter.
    pub param: Local,
    /// Values it captures.
    pub captures: Vec<Capture>,
    /// Its first block.
    pub entry: BlockId,
}

impl TerminatorKind {
    /// The blocks control can go to.
    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            TerminatorKind::Goto(b) => vec![*b],
            TerminatorKind::Branch {
                then, otherwise, ..
            } => vec![*then, *otherwise],
            TerminatorKind::Switch {
                arms, otherwise, ..
            } => arms.iter().map(|(_, b)| *b).chain(*otherwise).collect(),
            TerminatorKind::Call { target, .. } | TerminatorKind::Defer { target, .. } => {
                vec![*target]
            }
            TerminatorKind::Return
            | TerminatorKind::DeferEnd
            | TerminatorKind::ClosureEnd(_)
            | TerminatorKind::Unreachable
            | TerminatorKind::Unset => Vec::new(),
        }
    }
}

impl Body {
    /// Every block control can reach, in discovery order: from the entry, and from each
    /// `defer` and lambda that is itself reachable.
    pub fn reachable(&self) -> Vec<BlockId> {
        let mut seen = vec![self.entry];
        let mut next = 0;
        while let Some(&block) = seen.get(next) {
            next += 1;
            let kind = &self.blocks[block].terminator.kind;
            let mut targets = kind.successors();
            if let TerminatorKind::Defer { id, .. } = kind {
                targets.extend(self.defers.get(*id).map(|d| d.entry));
            }
            for stmt in &self.blocks[block].stmts {
                if let StmtKind::Assign(_, Rvalue::Closure(id)) = stmt.kind {
                    targets.extend(self.closures.get(id).map(|c| c.entry));
                }
            }
            for t in targets {
                if !seen.contains(&t) {
                    seen.push(t);
                }
            }
        }
        seen
    }

    /// Checks that every reachable block was terminated. A failure is a compiler bug.
    pub fn verify(&self) -> Result<(), String> {
        for block in self.reachable() {
            if matches!(self.blocks[block].terminator.kind, TerminatorKind::Unset) {
                return Err(format!(
                    "bb{} has no terminator",
                    block.into_raw().into_u32()
                ));
            }
        }
        Ok(())
    }
}
