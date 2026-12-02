//! The abstract syntax tree (`docs/02-grammar.md` §3 and §5).
//!
//! A [`Module`] owns one arena per node kind; nodes refer to each other by typed IDs
//! ([`ItemId`], [`ExprId`], …), never by pointer. Every node has a [`Span`]. Names and literal
//! text are interned [`Symbol`]s. Literals keep their source text and are never converted to a
//! number here, so money cannot pass through a float.
//!
//! Each node family has an `Error` variant: the parser always returns a complete module, with
//! `Error` nodes where input could not be parsed, so later phases and the LSP work on broken
//! code.

use std::ops::Index;

use la_arena::{Arena, Idx};
use nolos_span::Span;

use crate::symbol::{Interner, Symbol};

/// Identifies an [`Item`] in its [`Module`].
pub type ItemId = Idx<Item>;
/// Identifies an [`Expr`] in its [`Module`].
pub type ExprId = Idx<Expr>;
/// Identifies a [`Stmt`] in its [`Module`].
pub type StmtId = Idx<Stmt>;
/// Identifies a [`Pattern`] in its [`Module`].
pub type PatId = Idx<Pattern>;
/// Identifies a [`TypeExpr`] in its [`Module`].
pub type TypeId = Idx<TypeExpr>;
/// Identifies a [`Block`] in its [`Module`].
pub type BlockId = Idx<Block>;

/// One parsed `.nolos` file: its top-level items and the arenas that own every node.
#[derive(Debug)]
pub struct Module {
    /// Top-level items in source order.
    pub items: Vec<ItemId>,
    /// The whole file.
    pub span: Span,
    /// Item nodes.
    pub item_arena: Arena<Item>,
    /// Expression nodes.
    pub expr_arena: Arena<Expr>,
    /// Statement nodes.
    pub stmt_arena: Arena<Stmt>,
    /// Pattern nodes.
    pub pat_arena: Arena<Pattern>,
    /// Type expression nodes.
    pub type_arena: Arena<TypeExpr>,
    /// Block nodes.
    pub block_arena: Arena<Block>,
    /// Text of every [`Symbol`] in this module.
    pub symbols: Interner,
}

impl Module {
    /// An empty module covering `span`.
    pub fn new(span: Span) -> Self {
        Self {
            items: Vec::new(),
            span,
            item_arena: Arena::new(),
            expr_arena: Arena::new(),
            stmt_arena: Arena::new(),
            pat_arena: Arena::new(),
            type_arena: Arena::new(),
            block_arena: Arena::new(),
            symbols: Interner::new(),
        }
    }

    /// Interns `text` and returns a [`Name`] for it.
    pub fn name(&mut self, text: &str, span: Span) -> Name {
        Name {
            symbol: self.symbols.intern(text),
            span,
        }
    }

    /// The text of `symbol`.
    pub fn text(&self, symbol: Symbol) -> &str {
        self.symbols.resolve(symbol)
    }
}

macro_rules! index_impls {
    ($($node:ty => $arena:ident),* $(,)?) => {
        $(
            impl Index<Idx<$node>> for Module {
                type Output = $node;
                fn index(&self, id: Idx<$node>) -> &$node {
                    &self.$arena[id]
                }
            }
        )*
    };
}

index_impls! {
    Item => item_arena,
    Expr => expr_arena,
    Stmt => stmt_arena,
    Pattern => pat_arena,
    TypeExpr => type_arena,
    Block => block_arena,
}

// ---------------------------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------------------------

/// An identifier occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    /// The identifier text.
    pub symbol: Symbol,
    /// Where it appears.
    pub span: Span,
}

/// `IDENT { "::" IDENT }`, e.g. `rails::gsma` or `MTN_MoMo::debit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    /// At least one segment.
    pub segments: Vec<Name>,
    /// The whole path.
    pub span: Span,
}

/// A literal that is a single token: its kind and its exact source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScalarLit {
    /// What kind of literal.
    pub kind: LitKind,
    /// The source text, e.g. `5000 XAF`, `1_000`, `30s`, `+237670000000`; a boolean is always
    /// `true` or `false`, in whatever language it was written (ADR-0056).
    pub text: Symbol,
    /// Where it appears.
    pub span: Span,
}

/// The kind of a [`ScalarLit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LitKind {
    /// `42`.
    Int,
    /// `12.50`.
    Decimal,
    /// `1.5%`.
    Percent,
    /// `30s`.
    Duration,
    /// `182 chars`.
    Size,
    /// `5000 XAF`.
    Money,
    /// `+237670000000`.
    Msisdn,
    /// `true` or `false`.
    Bool,
}

/// A literal expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lit {
    /// A single-token literal.
    Scalar(ScalarLit),
    /// A string: text and interpolations in order.
    Str(Vec<StrPart>),
}

/// A piece of a string literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrPart {
    /// Text with escapes decoded.
    Text {
        /// The decoded text.
        text: Symbol,
        /// The raw source text, escapes included.
        span: Span,
    },
    /// An `{expr}` interpolation.
    Interp(ExprId),
}

/// `@name` or `@name(args)` on an item or record field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Annotation {
    /// The annotation name, e.g. `audit`.
    pub name: Name,
    /// Arguments, if parenthesised.
    pub args: Vec<AnnoArg>,
    /// From `@` to the end.
    pub span: Span,
}

/// An annotation argument: `IDENT | STRING | INT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnoArg {
    /// `off`.
    Ident(Name),
    /// `"reason"`, `3`.
    Lit(Lit),
}

// ---------------------------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------------------------

/// A top-level declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What is declared.
    pub kind: ItemKind,
    /// Annotations before the item.
    pub annotations: Vec<Annotation>,
    /// The doc comment: from the first to the last `///` line before the item, which may be
    /// interleaved with annotations (ADR-0015).
    pub doc: Option<Span>,
    /// The whole item, annotations and doc comment included.
    pub span: Span,
}

/// The kinds of top-level declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// `import path [as alias]`.
    Import {
        /// The imported module or rail package.
        path: Path,
        /// The local name, if renamed.
        alias: Option<Name>,
    },
    /// `type Name<T> = { … }` or `type Name = A | B(…)`.
    Type {
        /// The type name.
        name: Name,
        /// Generic parameters.
        generics: Vec<Name>,
        /// Record fields or enum variants.
        body: TypeBody,
    },
    /// `rail Name : Adapter { opt = val, … }`.
    Rail {
        /// The local rail name.
        name: Name,
        /// The adapter it binds to.
        adapter: Path,
        /// Option overrides.
        options: Vec<RailOpt>,
    },
    /// `session ussd Name(180s, 182 chars) { step … }`.
    Session {
        /// The channel, e.g. `ussd`.
        channel: Name,
        /// The session name.
        name: Name,
        /// Total time budget (a duration literal).
        budget: ScalarLit,
        /// Screen size (a size literal).
        screen: ScalarLit,
        /// Steps in order.
        steps: Vec<Step>,
    },
    /// `flow name(params) [-> T] [within D] { … }`.
    Flow(Callable),
    /// `fn name(params) [-> T] { … }`; `within` is always `None`.
    Fn(Callable),
    /// `tariff name: T -> U { rows }`.
    Tariff {
        /// The tariff name.
        name: Name,
        /// Input type.
        input: TypeId,
        /// Output type.
        output: TypeId,
        /// Rows in source order.
        rows: Vec<TariffRow>,
    },
    /// `account name: Type`: a house account, mapped to a ledger id in `nolos.toml`
    /// (ADR-0026).
    Account {
        /// The account name.
        name: Name,
        /// Its type, e.g. `Account<XAF>`.
        ty: TypeId,
    },
    /// An item that could not be parsed.
    Error,
}

/// A `flow` or `fn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Callable {
    /// Its name.
    pub name: Name,
    /// Parameters.
    pub params: Vec<Param>,
    /// Return type, if declared.
    pub ret: Option<TypeId>,
    /// Worst-case time budget (`within 4s`); flows only.
    pub within: Option<ScalarLit>,
    /// The body.
    pub body: BlockId,
}

/// `name: Type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    /// Parameter name.
    pub name: Name,
    /// Parameter type.
    pub ty: TypeId,
    /// The whole parameter.
    pub span: Span,
}

/// The right-hand side of a `type` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeBody {
    /// `{ a: A, b: B }`.
    Record(Vec<Field>),
    /// `A | B(T, U)`.
    Enum(Vec<Variant>),
}

/// A record field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// Annotations such as `@copy` or `@max_len(20)`.
    pub annotations: Vec<Annotation>,
    /// Field name.
    pub name: Name,
    /// Field type.
    pub ty: TypeId,
    /// The whole field.
    pub span: Span,
}

/// An enum variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    /// Variant name.
    pub name: Name,
    /// Payload types; empty for a plain variant.
    pub fields: Vec<TypeId>,
    /// The whole variant.
    pub span: Span,
}

/// `name = value` in a `rail` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailOpt {
    /// Option name, e.g. `idempotency`.
    pub name: Name,
    /// Option value.
    pub value: RailVal,
    /// The whole option.
    pub span: Span,
}

/// A rail option value: `IDENT { "|" IDENT } | DURATION | INT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailVal {
    /// `replay`, `callback | poll`.
    Idents(Vec<Name>),
    /// `3s`, `20`.
    Lit(ScalarLit),
}

/// `step name within D [screen "…"] [-> T] [{ … }]` in a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Step name.
    pub name: Name,
    /// Worst-case budget (a duration literal).
    pub within: ScalarLit,
    /// The text the step shows: a string literal (ADR-0052).
    pub screen: Option<ExprId>,
    /// The value the step collects, if any.
    pub ret: Option<TypeId>,
    /// Code run by the step, if any.
    pub body: Option<BlockId>,
    /// The whole step.
    pub span: Span,
}

/// One row of a tariff: `range => value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TariffRow {
    /// Lower bound (a money literal).
    pub lo: ScalarLit,
    /// Upper bound; `None` for an open range `lo ..`.
    pub hi: Option<ScalarLit>,
    /// `..=` (true) or `..` (false).
    pub inclusive: bool,
    /// The fee.
    pub value: TariffVal,
    /// The whole row.
    pub span: Span,
}

/// A tariff fee: a fixed amount or a rounded percentage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TariffVal {
    /// `100 XAF`.
    Money(ScalarLit),
    /// `1.5% round up`.
    Percent {
        /// The percentage literal.
        pct: ScalarLit,
        /// The rounding mode, e.g. `up`.
        round: Name,
    },
}

// ---------------------------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------------------------

/// A type as written in source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeExpr {
    /// What kind of type.
    pub kind: TypeExprKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of type expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeExprKind {
    /// `Wallet`, `Amount<XAF, 0>`, `Outcome<()>`.
    Path {
        /// The type name.
        path: Path,
        /// Generic arguments.
        args: Vec<TypeArg>,
    },
    /// `[T]`.
    List(TypeId),
    /// `(A, B, …)` with 2 or more elements, or `()` (empty) for the unit type. `(T)` is
    /// grouping and has no node (ADR-0016).
    Tuple(Vec<TypeId>),
    /// A type that could not be parsed.
    Error,
}

/// A generic argument: a type (or currency, which parses as a type path) or an integer scale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeArg {
    /// `XAF`, `Receipt`.
    Type(TypeId),
    /// `0`, `2`.
    Lit(ScalarLit),
}

// ---------------------------------------------------------------------------------------------
// Statements and blocks
// ---------------------------------------------------------------------------------------------

/// `{ stmts [tail] }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Statements in order.
    pub stmts: Vec<StmtId>,
    /// The final expression, which is the block's value.
    pub tail: Option<ExprId>,
    /// From `{` to `}`.
    pub span: Span,
}

/// A statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    /// What kind of statement.
    pub kind: StmtKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// `let pat [: T] = init`.
    Let {
        /// What is bound.
        pat: PatId,
        /// Declared type, if any.
        ty: Option<TypeId>,
        /// The value.
        init: ExprId,
    },
    /// `for pat in iter { body }`.
    For {
        /// The loop variable(s).
        pat: PatId,
        /// The list iterated over.
        iter: ExprId,
        /// The loop body.
        body: BlockId,
    },
    /// `return [value]`.
    Return(Option<ExprId>),
    /// An expression used as a statement.
    Expr(ExprId),
    /// A statement that could not be parsed.
    Error,
}

// ---------------------------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------------------------

/// An expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    /// What kind of expression.
    pub kind: ExprKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    /// `5000 XAF`, `"Paid {amt}"`, `true`.
    Lit(Lit),
    /// `hold`, `MTN_MoMo::debit`.
    Path(Path),
    /// `callee(args)`, e.g. `MTN_MoMo::debit(hold, c.msisdn, key)`.
    Call {
        /// The function or path being called.
        callee: ExprId,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// `receiver.method(args)`, e.g. `from.reserve(amt, expires = 120s)`.
    Method {
        /// The value the method is called on.
        receiver: ExprId,
        /// Method name.
        method: Name,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// `base.field`, e.g. `hold.expiry`.
    Field {
        /// The value whose field is read.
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
    /// `(a, b, …)` with 2 or more elements, or `()` (empty) for the unit value. `(x)` is
    /// grouping and has no node (ADR-0016).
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
        /// The `else` branch: a block or another `if`.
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
        param: Name,
        /// The body.
        body: ExprId,
    },
    /// `escalate(value)` or `escalate(hold, evidence)` (ADR-0021).
    Escalate {
        /// The hold (or probe) routed to the human queue.
        value: ExprId,
        /// Rail evidence for the same hold, stored in the escalation record.
        evidence: Option<ExprId>,
    },
    /// `defer reconcile(probe, every = D, until = T) { arms }`: an expression of type `()`,
    /// usable as a statement or a match-arm body (ADR-0015).
    Defer {
        /// The probe being reconciled.
        probe: ExprId,
        /// Named arguments (`every`, `until`).
        args: Vec<Arg>,
        /// `Committed`, `Aborted` and `Timeout` arms.
        arms: Vec<Arm>,
    },
    /// An expression that could not be parsed.
    Error,
}

/// A call argument: positional `value` or named `name = value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arg {
    /// The name, for a named argument.
    pub name: Option<Name>,
    /// The value.
    pub value: ExprId,
    /// The whole argument.
    pub span: Span,
}

/// `pattern => body` in a `match` or `defer reconcile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arm {
    /// What the arm matches.
    pub pat: PatId,
    /// The arm's value.
    pub body: ExprId,
    /// The whole arm.
    pub span: Span,
}

/// A binary operator, in `docs/02-grammar.md` §3.1 precedence order (tightest first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    /// `*`.
    Mul,
    /// `/`.
    Div,
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `<`.
    Lt,
    /// `>`.
    Gt,
    /// `<=`.
    Le,
    /// `>=`.
    Ge,
    /// `&&`.
    And,
    /// `||`.
    Or,
}

impl BinOp {
    /// The source spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}

/// A unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    /// `!`.
    Not,
    /// `-`.
    Neg,
}

impl UnOp {
    /// The source spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            UnOp::Not => "!",
            UnOp::Neg => "-",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Patterns
// ---------------------------------------------------------------------------------------------

/// A pattern in `let`, `for` or a match arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// What kind of pattern.
    pub kind: PatternKind,
    /// Where it appears.
    pub span: Span,
}

/// The kinds of pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// `hold`: binds a name.
    Bind(Name),
    /// `_`.
    Wild,
    /// `(a, b, …)` with 2 or more elements, or `()` (empty) for the unit pattern. `(p)` is
    /// grouping and has no node (ADR-0017).
    Tuple(Vec<PatId>),
    /// `Committed(r)`, `Timeout`, `Status::Done(x)`.
    Variant {
        /// The variant name.
        path: Path,
        /// Sub-patterns; `None` when written without parentheses.
        fields: Option<Vec<PatId>>,
    },
    /// A pattern that could not be parsed.
    Error,
}
