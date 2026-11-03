//! Bodies of flows and fns: locals, statements, expressions and patterns.

use la_arena::{Arena, Idx};
use nolos_span::Span;
use nolos_syntax::ast::{BinOp, LitKind, UnOp};
use nolos_syntax::Symbol;

use crate::{DefId, Name, Res, TyId};

/// Identifies a [`Local`] in its [`Body`].
pub type LocalId = Idx<Local>;
/// Identifies an [`Expr`] in its [`Body`].
pub type ExprId = Idx<Expr>;
/// Identifies a [`Stmt`] in its [`Body`].
pub type StmtId = Idx<Stmt>;
/// Identifies a [`Pat`] in its [`Body`].
pub type PatId = Idx<Pat>;
/// Identifies a [`Block`] in its [`Body`].
pub type BlockId = Idx<Block>;

/// The body of a flow or fn, with arenas for its nodes.
#[derive(Debug)]
pub struct Body {
    /// The flow or fn it belongs to.
    pub owner: DefId,
    /// Parameter locals, in order.
    pub params: Vec<LocalId>,
    /// The outermost block.
    pub root: BlockId,
    /// Every local: parameters, `let`, `for`, arm and lambda bindings.
    pub locals: Arena<Local>,
    /// Expression nodes.
    pub exprs: Arena<Expr>,
    /// Statement nodes.
    pub stmts: Arena<Stmt>,
    /// Pattern nodes.
    pub pats: Arena<Pat>,
    /// Block nodes.
    pub blocks: Arena<Block>,
}

/// A local binding.
#[derive(Clone, Debug)]
pub struct Local {
    /// Its name and binding site.
    pub name: Name,
    /// The local of the same name it hides, if any: the linearity check reports N0105 when
    /// that one is linear and still live (ADR-0026 decision 10).
    pub shadows: Option<LocalId>,
}

/// `{ stmts [tail] }`.
#[derive(Clone, Debug)]
pub struct Block {
    /// Statements in order.
    pub stmts: Vec<StmtId>,
    /// The final expression.
    pub tail: Option<ExprId>,
    /// From `{` to `}`.
    pub span: Span,
}

/// A statement.
#[derive(Clone, Debug)]
pub struct Stmt {
    /// What kind of statement.
    pub kind: StmtKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of [`Stmt`].
#[derive(Clone, Debug)]
pub enum StmtKind {
    /// `let pat [: T] = init`.
    Let {
        /// What is bound.
        pat: PatId,
        /// Declared type.
        ty: Option<TyId>,
        /// The value, resolved before `pat` binds.
        init: ExprId,
    },
    /// `for pat in iter { body }`.
    For {
        /// The loop variables.
        pat: PatId,
        /// The list.
        iter: ExprId,
        /// The body.
        body: BlockId,
    },
    /// `return [value]`.
    Return(Option<ExprId>),
    /// An expression statement.
    Expr(ExprId),
    /// A statement that could not be parsed.
    Error,
}

/// A literal that is a single token; `text` belongs to the package interner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScalarLit {
    /// What kind of literal.
    pub kind: LitKind,
    /// The source text.
    pub text: Symbol,
    /// Where it appears.
    pub span: Span,
}

/// A piece of a string literal.
#[derive(Clone, Debug)]
pub enum StrPart {
    /// Decoded text.
    Text(Symbol),
    /// An `{expr}` interpolation.
    Interp(ExprId),
}

/// An expression.
#[derive(Clone, Debug)]
pub struct Expr {
    /// What kind of expression.
    pub kind: ExprKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of [`Expr`].
#[derive(Clone, Debug)]
pub enum ExprKind {
    /// A single-token literal.
    Lit(ScalarLit),
    /// A string literal.
    Str(Vec<StrPart>),
    /// A path: its resolved head and the segments after it, which typeck resolves
    /// (`Switch::transfer` is `Def(Switch)` + `[transfer]`).
    Path {
        /// What the head (and any module segments) resolved to.
        res: Res,
        /// The remaining segments.
        tail: Vec<Name>,
    },
    /// `callee(args)`.
    Call {
        /// The callee.
        callee: ExprId,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// `receiver.method(args)`; the method name is resolved by typeck.
    Method {
        /// The receiver.
        receiver: ExprId,
        /// Method name.
        method: Name,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// `base.field`; the field name is resolved by typeck.
    Field {
        /// The value read.
        base: ExprId,
        /// Field name.
        field: Name,
    },
    /// `lhs op rhs`.
    Binary {
        /// The operator.
        op: BinOp,
        /// Left operand.
        lhs: ExprId,
        /// Right operand.
        rhs: ExprId,
    },
    /// `op operand`.
    Unary {
        /// The operator.
        op: UnOp,
        /// The operand.
        operand: ExprId,
    },
    /// `expr?`.
    Try(ExprId),
    /// `(a, b, …)`, or `()` when empty.
    Tuple(Vec<ExprId>),
    /// `[a, b]`.
    List(Vec<ExprId>),
    /// `{ … }`.
    Block(BlockId),
    /// `if cond { … } [else …]`.
    If {
        /// The condition.
        cond: ExprId,
        /// The `then` block.
        then: BlockId,
        /// The `else` branch.
        otherwise: Option<ExprId>,
    },
    /// `match scrutinee { arms }`.
    Match {
        /// The value matched on.
        scrutinee: ExprId,
        /// Arms in order.
        arms: Vec<Arm>,
    },
    /// `param -> body`.
    Lambda {
        /// The parameter.
        param: LocalId,
        /// The body.
        body: ExprId,
    },
    /// `escalate(value [, evidence])`.
    Escalate {
        /// The hold or probe.
        value: ExprId,
        /// Evidence for the same hold.
        evidence: Option<ExprId>,
    },
    /// `defer reconcile(probe, …) { arms }`.
    Defer {
        /// The probe.
        probe: ExprId,
        /// Header arguments (`every`, `until`), resolved outside the arms.
        args: Vec<Arg>,
        /// The arms.
        arms: Vec<Arm>,
    },
    /// An expression that could not be parsed.
    Error,
}

/// A call argument.
#[derive(Clone, Debug)]
pub struct Arg {
    /// The name of a named argument; matched against the callee by typeck.
    pub name: Option<Name>,
    /// The value.
    pub value: ExprId,
}

/// `pattern => body`.
#[derive(Clone, Debug)]
pub struct Arm {
    /// The pattern.
    pub pat: PatId,
    /// The body.
    pub body: ExprId,
}

/// A pattern.
#[derive(Clone, Debug)]
pub struct Pat {
    /// What kind of pattern.
    pub kind: PatKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of [`Pat`].
#[derive(Clone, Debug)]
pub enum PatKind {
    /// Binds a new local.
    Bind(LocalId),
    /// `_`.
    Wild,
    /// `(a, b, …)`, or `()` when empty.
    Tuple(Vec<PatId>),
    /// A variant: `Committed(r)`, `Timeout`, `Status::Done(x)`.
    Variant {
        /// The variant, or `Res::Err`.
        res: Res,
        /// Sub-patterns; `None` when written without parentheses.
        fields: Option<Vec<PatId>>,
    },
    /// A pattern that could not be parsed.
    Error,
}
