//! Lowering MIR to Nolos IR (`docs/05-ir.md`, ADR-0033): the module level. Each flow, fn, defer
//! arm and lambda is a [`Job`] that [`crate::region`] turns into a [`Function`].

use std::collections::{HashMap, VecDeque};

use nolos_currency::CurrencyTable;
use nolos_hir::{Audit, DefId, DefKind, Package, Res};
use nolos_mir::{BlockId, Body, Local, Mir};
use nolos_typeck::type_text;
use nolos_types::{AdtDef, TyCtxt, TyId};

use crate::parse::parse_ty;
use crate::region::run;
use crate::*;

/// A function to lower.
pub(crate) struct Job<'a> {
    /// The MIR body it is part of.
    pub body: &'a Body,
    /// What it is.
    pub kind: FnKind,
    /// Its name.
    pub name: String,
    /// Its first block.
    pub start: BlockId,
    /// Locals that are parameters.
    pub params: Vec<Local>,
    /// For an arm: the outcome local and the arm's variant, in `Switch` spelling.
    pub arm: Option<(Local, String)>,
    /// The result type; a closure's comes from what it returns.
    pub ret: Option<Ty>,
    /// `within D`.
    pub deadline: Option<String>,
    /// Whether ledger effects are journaled.
    pub audit: bool,
}

/// What every function shares.
pub(crate) struct Cx<'a> {
    pub p: &'a Package,
    pub tcx: &'a TyCtxt,
    pub currencies: &'a CurrencyTable,
    pub module: Module,
    pub queue: VecDeque<Job<'a>>,
    tys: HashMap<TyId, Ty>,
}

impl Cx<'_> {
    /// The IR type of `ty`. A type inference left unsolved has no IR.
    pub fn ty(&mut self, ty: TyId) -> Result<Ty, String> {
        if let Some(t) = self.tys.get(&ty) {
            return Ok(t.clone());
        }
        let text = type_text(self.tcx, self.p, ty);
        let out = parse_ty(&text).map_err(|e| format!("type `{text}`: {e}"))?;
        let mut solved = true;
        out.names(&mut |n| solved &= n != "_");
        if !solved {
            return Err(format!("the type `{text}` was never solved"));
        }
        self.tys.insert(ty, out.clone());
        Ok(out)
    }

    /// The IR type of a field of a declaration, whose generic parameters print as `T0`.
    fn decl_ty(&mut self, ty: TyId) -> Result<Ty, String> {
        Ok(generic_params(self.ty(ty)?))
    }

    /// The full name of a definition: `module::name`.
    pub fn def_name(&self, def: DefId) -> String {
        let d = &self.p.defs[def];
        let module = self.p.modules.get(d.module.index()).map_or("", |m| &m.path);
        format!("{module}::{}", self.p.text(d.name.symbol))
    }

    /// A built-in extern of the test prelude, `test::<name>` (ADR-0047 decision 2).
    pub fn declare_test_extern(&mut self, name: &str, params: Vec<Ty>, ret: Ty) {
        if !self.module.externs.iter().any(|e| e.name == name) {
            self.module.externs.push(Extern {
                name: name.to_owned(),
                params,
                ret,
                durable: false,
            });
        }
    }

    fn type_decls(&mut self) -> Result<(), String> {
        for (def, data) in self.p.defs.iter() {
            let name = self.p.text(data.name.symbol).to_owned();
            let body = match (&data.kind, self.tcx.adt(def)) {
                (DefKind::Record { fields, .. }, Some(AdtDef::Record(tys))) => {
                    let mut out = Vec::new();
                    for (f, &t) in fields.iter().zip(tys) {
                        out.push((self.p.text(f.name.symbol).to_owned(), self.decl_ty(t)?));
                    }
                    TypeBody::Record(out)
                }
                (DefKind::Enum { variants, .. }, Some(AdtDef::Enum(payloads))) => {
                    let mut out = Vec::new();
                    for (&v, tys) in variants.iter().zip(payloads) {
                        let mut payload = Vec::new();
                        for &t in tys {
                            payload.push(self.decl_ty(t)?);
                        }
                        let variant = self.p.defs[v].name.symbol;
                        out.push((self.p.text(variant).to_owned(), payload));
                    }
                    TypeBody::Enum(out)
                }
                _ => continue,
            };
            self.module.types.push(TypeDecl { name, body });
        }
        Ok(())
    }

    fn rails(&mut self) {
        for (def, data) in self.p.defs.iter() {
            if let DefKind::Rail {
                adapter,
                timeout_ms,
            } = &data.kind
            {
                let adapter = word(self.p, *adapter, &[]);
                self.module.rails.push(RailDecl {
                    name: self.def_name(def),
                    adapter,
                    timeout_ms: *timeout_ms,
                });
            }
        }
    }
}

/// `ty` with each `T0` as [`Ty::Param`].
fn generic_params(ty: Ty) -> Ty {
    let go = generic_params;
    match ty {
        Ty::Con(name, args) => {
            if args.is_empty() {
                if let Some(i) = name.strip_prefix('T').and_then(|n| n.parse().ok()) {
                    return Ty::Param(i);
                }
            }
            let args = args
                .into_iter()
                .map(|a| match a {
                    TyArg::Ty(t) => TyArg::Ty(go(t)),
                    other => other,
                })
                .collect();
            Ty::Con(name, args)
        }
        Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(go).collect()),
        Ty::List(t) => Ty::List(Box::new(go(*t))),
        Ty::Exists(t) => Ty::Exists(Box::new(go(*t))),
        Ty::Fn(ps, r) => Ty::Fn(ps.into_iter().map(go).collect(), Box::new(go(*r))),
        Ty::Param(i) => Ty::Param(i),
    }
}

/// A name in `.kir` spelling: `cur:USD` is `USD`.
pub(crate) fn word(p: &Package, res: Res, tail: &[String]) -> String {
    let mut text = nolos_hir::res_text(p, res);
    if let Some((_, rest)) = text.split_once(':') {
        if !rest.starts_with(':') {
            text = rest.to_owned();
        }
    }
    for t in tail {
        text.push_str("::");
        text.push_str(t);
    }
    text
}

/// Lowers every flow and fn of a checked package, `@test` functions as `test` (ADR-0047), and
/// its sessions, whose steps' screens and bodies are synthetic fns and flows (ADR-0052);
/// `steps` holds each input step's type. An `Err` is a compiler bug.
pub fn lower(
    package: &Package,
    mir: &Mir,
    tcx: &TyCtxt,
    steps: &HashMap<(nolos_hir::DefId, usize), nolos_types::TyId>,
    currencies: &CurrencyTable,
    name: &str,
) -> Result<Module, String> {
    let mut cx = Cx {
        p: package,
        tcx,
        currencies,
        module: Module {
            name: name.to_owned(),
            ..Module::default()
        },
        queue: VecDeque::new(),
        tys: HashMap::new(),
    };
    cx.type_decls()?;
    cx.rails();
    for (_, body) in mir.bodies.iter() {
        let def = &package.defs[body.owner];
        let test = def.annotations.iter().any(|a| package.text(*a) == "test");
        let (kind, sig) = match &def.kind {
            DefKind::Flow(sig) => (FnKind::Flow, sig),
            DefKind::Fn(sig) if test => (FnKind::Test, sig),
            DefKind::Fn(sig) => (FnKind::Fn, sig),
            _ => continue,
        };
        let ret = cx.ty(body.locals[body.ret].ty)?;
        cx.queue.push_back(Job {
            body,
            kind,
            name: cx.def_name(body.owner),
            start: body.entry,
            params: body.params.clone(),
            arm: None,
            ret: Some(ret),
            deadline: sig.within.map(|lit| package.text(lit.text).to_owned()),
            audit: matches!(def.audit, Audit::On),
        });
    }
    while let Some(job) = cx.queue.pop_front() {
        let name = job.name.clone();
        let function = run(&mut cx, job).map_err(|e| format!("lowering `{name}`: {e}"))?;
        cx.module.functions.push(function);
    }
    cx.sessions(steps)?;
    let mut module = cx.module;
    crate::finish::finish(&mut module);
    Ok(module)
}

impl Cx<'_> {
    /// Each session, with its steps' input types, screen fns and body flows (ADR-0052 S7).
    fn sessions(
        &mut self,
        types: &HashMap<(nolos_hir::DefId, usize), nolos_types::TyId>,
    ) -> Result<(), String> {
        let ms = |p: &Package, lit: &nolos_hir::ScalarLit| -> Result<u64, String> {
            let text = p.text(lit.text);
            let i = text
                .find(|c: char| !c.is_ascii_digit() && c != '_')
                .ok_or_else(|| format!("bad duration `{text}`"))?;
            let n: u64 = text[..i]
                .replace('_', "")
                .parse()
                .map_err(|_| format!("bad duration `{text}`"))?;
            let unit = match &text[i..] {
                "ms" => 1,
                "s" => 1_000,
                "m" => 60_000,
                "h" => 3_600_000,
                _ => return Err(format!("bad duration `{text}`")),
            };
            Ok(n * unit)
        };
        for (def, data) in self.p.defs.iter() {
            let DefKind::Session {
                budget,
                size,
                steps,
            } = &data.kind
            else {
                continue;
            };
            let chars: String = self
                .p
                .text(size.text)
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            let mut out = Vec::new();
            for (i, s) in steps.iter().enumerate() {
                let input = match types.get(&(def, i)) {
                    Some(&t) => Some(self.ty(t)?),
                    None => None,
                };
                let call = |cx: &Self, d: Option<nolos_hir::DefId>| -> Option<StepCall> {
                    let d = d?;
                    let (DefKind::Fn(sig) | DefKind::Flow(sig)) = &cx.p.defs[d].kind else {
                        return None;
                    };
                    let origin = sig.origin.as_ref()?;
                    let args = origin
                        .inputs
                        .iter()
                        .map(|x| match x {
                            nolos_hir::SessionInput::Customer => "customer".to_owned(),
                            nolos_hir::SessionInput::Key => "key".to_owned(),
                            nolos_hir::SessionInput::Step(k) => steps
                                .get(*k)
                                .map_or_else(String::new, |s| cx.p.text(s.name.symbol).to_owned()),
                        })
                        .collect();
                    Some(StepCall {
                        fun: cx.def_name(d),
                        args,
                    })
                };
                out.push(SessionStep {
                    name: self.p.text(s.name.symbol).to_owned(),
                    within_ms: ms(self.p, &s.within)?,
                    input,
                    screen: call(self, s.screen),
                    body: call(self, s.body),
                });
            }
            self.module.sessions.push(Session {
                name: self.def_name(def),
                budget_ms: ms(self.p, budget)?,
                chars: chars.parse().map_err(|_| "bad screen size".to_owned())?,
                steps: out,
            });
        }
        Ok(())
    }
}
