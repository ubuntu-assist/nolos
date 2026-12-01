//! Nolos IR: the single input of every backend and of the simulator (`docs/05-ir.md`).
//!
//! The IR is in SSA form, with block parameters instead of φ nodes. [`lower`] builds it from
//! MIR, [`verify`] re-checks the guarantees on it, and [`print`] and [`parse`] are the textual
//! `.kir` format. It owns its types ([`Ty`]) and names everything by text, so a `.kir` file
//! means the same thing without a package (ADR-0033 decision 14).

#![deny(unsafe_code)]

mod calls;
mod finish;
mod idem;
mod inst_types;
mod lower;
mod op;
mod parse;
mod pending;
mod print;
mod region;
mod slots;
mod ty;
mod typestate;
pub mod verify;

use std::collections::BTreeSet;

use nolos_span::Span;

pub use lower::lower;
pub use op::{Effect, Op};
pub use parse::parse;
pub use print::print;
pub use ty::{Kind, Ty, TyArg};

/// A compiled package, or one module of it (see [`Module::only`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Module {
    /// The module or package name.
    pub name: String,
    /// Records and enums.
    pub types: Vec<TypeDecl>,
    /// Rail bindings.
    pub rails: Vec<RailDecl>,
    /// Functions without a body here: other modules' functions.
    pub externs: Vec<Extern>,
    /// `defer reconcile` blocks.
    pub defers: Vec<Defer>,
    /// USSD sessions (ADR-0052).
    pub sessions: Vec<Session>,
    /// Flows, fns, defer arms and closures.
    pub functions: Vec<Function>,
}

/// `session Name within D chars N { step … }` (ADR-0052 S7): its steps in order. Each step's
/// screen is a pure fn returning `String`, and its body a flow with the step's `within`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// Its full name.
    pub name: String,
    /// The session budget, in milliseconds.
    pub budget_ms: u64,
    /// The screen size, in characters.
    pub chars: u32,
    /// Its steps, in order.
    pub steps: Vec<SessionStep>,
}

/// One step of a [`Session`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStep {
    /// Its name, which later steps' screens and bodies use for its input.
    pub name: String,
    /// Its budget, in milliseconds.
    pub within_ms: u64,
    /// The type of the input it waits for, if it waits for one.
    pub input: Option<Ty>,
    /// The fn that renders its screen.
    pub screen: Option<StepCall>,
    /// The flow that runs its body.
    pub body: Option<StepCall>,
}

/// A step's screen fn or body flow, and the session names it takes, in order: `customer`, `key`,
/// or an earlier step's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepCall {
    /// The function.
    pub fun: String,
    /// Its arguments.
    pub args: Vec<String>,
}

/// `type Name = …`. Generic parameters appear in field types as [`Ty::Param`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeDecl {
    /// Its name.
    pub name: String,
    /// What it is.
    pub body: TypeBody,
}

/// The body of a [`TypeDecl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeBody {
    /// Field names and types, in order.
    Record(Vec<(String, Ty)>),
    /// Variant names and payload types, in order.
    Enum(Vec<(String, Vec<Ty>)>),
}

/// `rail Name : Adapter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailDecl {
    /// The binding.
    pub name: String,
    /// Its adapter.
    pub adapter: String,
    /// The binding's own `timeout`, in milliseconds, when it tightens the adapter's
    /// (`timeout 1500ms`, ADR-0051).
    pub timeout_ms: Option<u64>,
}

/// A function with no body here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extern {
    /// Its name.
    pub name: String,
    /// Parameter types.
    pub params: Vec<Ty>,
    /// Result type.
    pub ret: Ty,
    /// Whether it is durable, so that a call to it names a frame.
    pub durable: bool,
}

/// A `defer reconcile`: what it captures and its three arms. An arm takes the captures, then
/// its payload (ADR-0033 decision 10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Defer {
    /// Its number in the module.
    pub id: u32,
    /// Captured types, in `defer.schedule` order.
    pub captured: Vec<Ty>,
    /// The `Committed` arm.
    pub committed: String,
    /// The `Aborted` arm.
    pub aborted: String,
    /// The `Timeout` arm.
    pub timeout: String,
}

/// What a [`Function`] came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnKind {
    /// A `flow`.
    Flow,
    /// A `fn`.
    Fn,
    /// An arm of a `defer reconcile`.
    Arm,
    /// A lambda; its captures come first in its parameters.
    Closure,
    /// A `@test` function: never durable, run on the simulator, left out of `nolos build`
    /// (ADR-0047 decision 2).
    Test,
}

impl FnKind {
    /// The keyword that starts it in `.kir`.
    pub fn as_str(self) -> &'static str {
        match self {
            FnKind::Flow => "flow",
            FnKind::Fn => "fn",
            FnKind::Arm => "arm",
            FnKind::Closure => "closure",
            FnKind::Test => "test",
        }
    }
}

/// A value of a [`Function`]: an index into [`Function::values`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueId(pub u32);

/// What is known about a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueData {
    /// Its name, unique in the function.
    pub name: String,
    /// Its type; `None` only for a name a `.kir` file uses and never defines.
    pub ty: Option<Ty>,
}

/// A function in SSA form. Block 0 is the entry, and its parameters are [`Function::params`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    /// What it came from.
    pub kind: FnKind,
    /// Its name, e.g. `payroll::pay_one`.
    pub name: String,
    /// Parameters.
    pub params: Vec<ValueId>,
    /// Result type.
    pub ret: Ty,
    /// The budget, `within 4s`.
    pub deadline: Option<String>,
    /// The checker's worst case for a flow with a deadline, in milliseconds (`wcet 3250ms`,
    /// ADR-0051): what the simulator's latency meter is held to.
    pub wcet_ms: Option<u64>,
    /// Its effects, computed (ADR-0033 decision 15).
    pub effects: BTreeSet<String>,
    /// Whether it survives a crash (ADR-0033 decision 1).
    pub durable: bool,
    /// Whether its ledger effects are journaled.
    pub audit: bool,
    /// Every value.
    pub values: Vec<ValueData>,
    /// Every block; a block's id is its index.
    pub blocks: Vec<Block>,
}

impl Function {
    /// The name of value `v`.
    pub fn value_name(&self, v: ValueId) -> &str {
        self.values.get(v.0 as usize).map_or("?", |d| &d.name)
    }

    /// The type of value `v`, if it has one.
    pub fn value_ty(&self, v: ValueId) -> Option<&Ty> {
        self.values.get(v.0 as usize).and_then(|d| d.ty.as_ref())
    }
}

/// A block: parameters, instructions and a terminator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Parameters. A switch target's first parameters are its payload (ADR-0033 decision 7).
    pub params: Vec<ValueId>,
    /// Instructions in order.
    pub insts: Vec<Inst>,
    /// How it ends.
    pub term: Term,
}

/// A source location, kept in memory and left out of `.kir`, so it never affects equality
/// (ADR-0033 decision 14).
#[derive(Clone, Copy, Debug, Default)]
pub struct SpanTag(pub Option<Span>);

impl PartialEq for SpanTag {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for SpanTag {}

/// An operand of an instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// `%name`.
    Val(ValueId),
    /// A name or constant: `down`, `120s`, `()`, `MTN::collection`.
    Word(String),
    /// `42`.
    Int(i128),
    /// `"text"`.
    Str(String),
    /// `5000 XAF@0`: minor units, currency and scale. Never a float.
    Amount {
        /// The amount in minor units.
        minor: i128,
        /// The currency.
        currency: String,
        /// The scale.
        scale: u8,
    },
    /// `[a, b]`.
    List(Vec<Item>),
    /// `@name`.
    Fun(String),
    /// `#seg_4`.
    Id(String),
    /// `Switch::transfer(%h, %to)` or `@f(%a)`.
    Call(String, Vec<Item>),
}

impl Item {
    /// Calls `f` on each value in this item.
    pub fn each_value(&self, f: &mut dyn FnMut(ValueId)) {
        match self {
            Item::Val(v) => f(*v),
            Item::List(items) | Item::Call(_, items) => {
                for item in items {
                    item.each_value(f);
                }
            }
            _ => {}
        }
    }
}

/// An instruction: `%r: T = op item, item, name=item`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inst {
    /// What it defines.
    pub results: Vec<ValueId>,
    /// What it does.
    pub op: Op,
    /// Positional operands.
    pub items: Vec<Item>,
    /// Named operands, in order.
    pub named: Vec<(String, Item)>,
    /// Where it comes from.
    pub span: SpanTag,
}

impl Inst {
    /// The named operand `name`.
    pub fn get(&self, name: &str) -> Option<&Item> {
        self.named.iter().find(|(n, _)| n == name).map(|(_, i)| i)
    }

    /// Sets the named operand `name`, in place if it exists.
    pub fn set(&mut self, name: &str, item: Item) {
        match self.named.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = item,
            None => self.named.push((name.to_owned(), item)),
        }
    }

    /// Calls `f` on each value this instruction uses. `live` and `owned` are derived from the
    /// code around it, so they are not uses.
    pub fn each_use(&self, f: &mut dyn FnMut(ValueId)) {
        for item in &self.items {
            item.each_value(f);
        }
        for (name, item) in &self.named {
            if name != "live" && name != "owned" {
                item.each_value(f);
            }
        }
    }
}

/// A branch to a block. A switch's payload comes before `args` in the target's parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The block.
    pub block: u32,
    /// Arguments.
    pub args: Vec<ValueId>,
}

/// What a switch tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchKind {
    /// `switch.outcome`: arms `committed`, `aborted`, `unknown`.
    Outcome,
    /// `switch.result`: arms `ok`, `err`.
    Result,
    /// `switch.enum`: an `Option` or a user enum, with variant names as arms.
    Enum,
    /// `switch.list`: arms `cons`, with the element and the rest, and `nil`.
    List,
}

impl SwitchKind {
    /// Its opcode.
    pub fn as_str(self) -> &'static str {
        match self {
            SwitchKind::Outcome => "switch.outcome",
            SwitchKind::Result => "switch.result",
            SwitchKind::Enum => "switch.enum",
            SwitchKind::List => "switch.list",
        }
    }
}

/// How a block ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// `jump bb(args)`.
    Jump(Target),
    /// `br %cond, bb_then, bb_else`.
    Br {
        /// A `Bool`.
        cond: ValueId,
        /// Taken when true.
        then: Target,
        /// Taken when false.
        otherwise: Target,
    },
    /// A switch. It consumes `value`.
    Switch {
        /// What it tests.
        kind: SwitchKind,
        /// The value.
        value: ValueId,
        /// Arm names and targets.
        arms: Vec<(String, Target)>,
        /// Takes `value` whole, as its first parameter.
        otherwise: Option<Target>,
    },
    /// `return %v`, or `return ()` when `None`.
    Return(Option<ValueId>),
    /// Exhaustiveness proved this block dead.
    Unreachable,
}

impl Term {
    /// Every target.
    pub fn targets(&self) -> Vec<&Target> {
        match self {
            Term::Jump(t) => vec![t],
            Term::Br {
                then, otherwise, ..
            } => vec![then, otherwise],
            Term::Switch {
                arms, otherwise, ..
            } => arms.iter().map(|(_, t)| t).chain(otherwise).collect(),
            Term::Return(_) | Term::Unreachable => Vec::new(),
        }
    }

    /// Calls `f` on each value this terminator uses.
    pub fn each_use(&self, f: &mut dyn FnMut(ValueId)) {
        match self {
            Term::Br { cond, .. } => f(*cond),
            Term::Switch { value, .. } => f(*value),
            Term::Return(Some(v)) => f(*v),
            _ => {}
        }
        for t in self.targets() {
            for &a in &t.args {
                f(a);
            }
        }
    }
}

impl Module {
    /// The signature of the function or extern `name`: parameters, result and durability.
    pub fn signature(&self, name: &str) -> Option<(Vec<Ty>, Ty, bool)> {
        if let Some(f) = self.functions.iter().find(|f| f.name == name) {
            let params = f
                .params
                .iter()
                .map(|&p| f.value_ty(p).cloned())
                .collect::<Option<Vec<Ty>>>()?;
            return Some((params, f.ret.clone(), f.durable));
        }
        self.externs
            .iter()
            .find(|e| e.name == name)
            .map(|e| (e.params.clone(), e.ret.clone(), e.durable))
    }

    /// The part of this package in module `path`: its functions, what they refer to, and the
    /// functions of other modules as externs.
    pub fn only(&self, path: &str) -> Module {
        let prefix = format!("{path}::");
        let mine = |name: &str| name.starts_with(&prefix);
        let functions: Vec<Function> = self
            .functions
            .iter()
            .filter(|f| mine(&f.name))
            .cloned()
            .collect();

        let mut called = BTreeSet::new();
        let mut names = BTreeSet::new();
        for f in &functions {
            for d in f.values.iter().filter_map(|d| d.ty.as_ref()) {
                d.names(&mut |n| {
                    names.insert(n.to_owned());
                });
            }
            names.extend(f.effects.iter().filter_map(|e| {
                e.strip_prefix("rail(")
                    .and_then(|r| r.strip_suffix(')'))
                    .map(str::to_owned)
            }));
            for inst in f.blocks.iter().flat_map(|b| &b.insts) {
                for item in &inst.items {
                    match item {
                        Item::Call(head, _) => {
                            if let Some(rail) = head.rsplit_once("::") {
                                names.insert(rail.0.to_owned());
                            }
                            if let Some(fun) = head.strip_prefix('@') {
                                called.insert(fun.to_owned());
                            }
                        }
                        Item::Fun(fun) => {
                            called.insert(fun.clone());
                        }
                        Item::Word(word) => {
                            names.insert(word.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut types: Vec<TypeDecl> = Vec::new();
        let mut pending: Vec<String> = names.iter().cloned().collect();
        while let Some(name) = pending.pop() {
            let found = self.types.iter().find(|t| t.name == name);
            if let Some(decl) = found.filter(|d| !types.iter().any(|t| t.name == d.name)) {
                types.push(decl.clone());
                let mut more = |t: &Ty| {
                    t.names(&mut |n| pending.push(n.to_owned()));
                };
                match &decl.body {
                    TypeBody::Record(fields) => fields.iter().for_each(|(_, t)| more(t)),
                    TypeBody::Enum(variants) => {
                        variants.iter().flat_map(|(_, ts)| ts).for_each(&mut more);
                    }
                }
            }
        }
        types.sort_by(|a, b| a.name.cmp(&b.name));

        let mut externs: Vec<Extern> = Vec::new();
        for name in &called {
            if functions.iter().any(|f| f.name == *name) {
                continue;
            }
            if let Some((params, ret, durable)) = self.signature(name) {
                externs.push(Extern {
                    name: name.clone(),
                    params,
                    ret,
                    durable,
                });
            }
        }
        Module {
            name: path.to_owned(),
            types,
            rails: self
                .rails
                .iter()
                .filter(|r| names.contains(&r.name) || mine(&r.name))
                .cloned()
                .collect(),
            externs,
            defers: self
                .defers
                .iter()
                .filter(|d| mine(&d.committed))
                .cloned()
                .collect(),
            sessions: self
                .sessions
                .iter()
                .filter(|s| mine(&s.name))
                .cloned()
                .collect(),
            functions,
        }
    }
}
