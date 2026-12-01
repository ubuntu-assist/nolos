//! Written types to [`Ty`]: item signatures, record and enum definitions, accounts and
//! tariffs; hold-name substitution; and how types are displayed in diagnostics.

use nolos_diagnostics::codes;
use nolos_hir::{DefId, DefKind, PreludeType, Res, ScalarLit, TariffValue, TyArg, TyKind as HirTy};
use nolos_syntax::ast::LitKind;
use nolos_types::{AdtDef, Cur, CurrencyCode, Handle, HoldName, Scale, Ty, TyId};

use crate::{Checker, FieldTy, Sig};

/// How a hold name written in a type (`Hold<XAF>`) is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holds {
    /// A fresh rigid name per occurrence, recorded (signatures).
    Rigid,
    /// A fresh variable per occurrence (`let` annotations).
    Var,
    /// [`HoldName::BOUND`]: inside a packed list element.
    Bound,
}

impl Checker<'_> {
    /// Signatures, record and enum definitions, accounts and tariffs, before any body.
    pub(crate) fn declarations(&mut self) {
        let defs: Vec<DefId> = self.p.defs.iter().map(|(id, _)| id).collect();
        // Records and enums first: signatures mention them.
        for &id in &defs {
            match &self.p.defs[id].kind {
                DefKind::Record { generics, fields } => {
                    for f in fields {
                        // N0311: a PIN is never stored in a record (ADR-0026).
                        let t = self.lower(f.ty, Holds::Var, generics, &mut Vec::new());
                        if self.mentions_pin(t) {
                            self.pin_error(self.p.types[f.ty].span, "stored in a record");
                        }
                    }
                    let fields: Vec<FieldTy> = fields
                        .iter()
                        .map(|f| FieldTy {
                            name: self.p.text(f.name.symbol).to_owned(),
                            ty: self.lower(f.ty, Holds::Var, generics, &mut Vec::new()),
                            copy: f.annotations.iter().any(|a| self.p.text(*a) == "copy"),
                        })
                        .collect();
                    let tys = fields.iter().map(|f| f.ty).collect();
                    self.tcx.define_adt(id, AdtDef::Record(tys));
                    self.fields.insert(id, fields);
                }
                DefKind::Enum { generics, variants } => {
                    let mut payloads = Vec::new();
                    for &v in variants {
                        let tys: Vec<TyId> = match &self.p.defs[v].kind {
                            DefKind::Variant { fields, .. } => fields
                                .iter()
                                .map(|&t| {
                                    let lowered =
                                        self.lower(t, Holds::Var, generics, &mut Vec::new());
                                    // N0311: an enum payload would store a PIN like a field.
                                    if self.mentions_pin(lowered) {
                                        self.pin_error(self.p.types[t].span, "stored in a record");
                                    }
                                    lowered
                                })
                                .collect(),
                            _ => Vec::new(),
                        };
                        self.variants.insert(v, (id, generics.len(), tys.clone()));
                        payloads.push(tys);
                    }
                    self.tcx.define_adt(id, AdtDef::Enum(payloads));
                }
                _ => {}
            }
        }
        // After all definitions: a field's kind can depend on a later type.
        for &id in &defs {
            if let DefKind::Record { generics, fields } = &self.p.defs[id].kind {
                self.copy_fields(generics, fields);
            }
        }
        for id in defs {
            match &self.p.defs[id].kind {
                DefKind::Flow(sig) | DefKind::Fn(sig) => {
                    let mut holds_in = Vec::new();
                    let params: Vec<TyId> = sig
                        .params
                        .iter()
                        .map(|&t| self.lower(t, Holds::Rigid, &[], &mut holds_in))
                        .collect();
                    let mut holds_out = Vec::new();
                    let ret = match sig.ret {
                        Some(t) => self.lower(t, Holds::Rigid, &[], &mut holds_out),
                        None => self.unit(),
                    };
                    if matches!(self.p.defs[id].kind, DefKind::Flow(_)) && sig.origin.is_none() {
                        // N0309: the host has no linearity checker (ADR-0023 H4).
                        let mut written: Vec<(nolos_hir::TyId, TyId)> = sig
                            .params
                            .iter()
                            .copied()
                            .zip(params.iter().copied())
                            .collect();
                        if let Some(t) = sig.ret {
                            written.push((t, ret));
                        }
                        for (hir, ty) in written {
                            self.flow_signature(id, hir, ty);
                        }
                    }
                    let fn_ty = self.intern(Ty::Fn {
                        params: params.clone(),
                        ret,
                        effects: Vec::new(),
                    });
                    self.out.items.insert(id, fn_ty);
                    self.sigs.insert(
                        id,
                        Sig {
                            params,
                            ret,
                            holds_in,
                            holds_out,
                        },
                    );
                }
                DefKind::Account { ty } => {
                    let ty = *ty;
                    let lowered = self.lower(ty, Holds::Var, &[], &mut Vec::new());
                    let lowered = match self.tcx.get(lowered) {
                        Ty::Account(_) | Ty::Error => lowered,
                        _ => {
                            let found = self.show(lowered);
                            let span = self.p.types[ty].span;
                            self.mismatch(span, "Account<C>", &found);
                            self.error_ty()
                        }
                    };
                    self.accounts.insert(id, lowered);
                    self.out.items.insert(id, lowered);
                }
                DefKind::Tariff {
                    input,
                    output,
                    rows,
                    ..
                } => {
                    let (input, output) = (*input, *output);
                    let i = self.lower(input, Holds::Var, &[], &mut Vec::new());
                    let o = self.lower(output, Holds::Var, &[], &mut Vec::new());
                    for row in rows.clone() {
                        self.tariff_lit(&row.lo, i);
                        if let Some(hi) = &row.hi {
                            self.tariff_lit(hi, i);
                        }
                        if let TariffValue::Money(v) = &row.value {
                            self.tariff_lit(v, o);
                        }
                    }
                    let f = self.intern(Ty::Fn {
                        params: vec![i],
                        ret: o,
                        effects: Vec::new(),
                    });
                    self.out.items.insert(id, f);
                }
                DefKind::Session { steps, .. } => {
                    for (i, step) in steps.clone().iter().enumerate() {
                        if let Some(t) = step.ret {
                            let ty = self.lower(t, Holds::Var, &[], &mut Vec::new());
                            // The runtime reads a step's input from the subscriber's text
                            // (ADR-0052 S7).
                            let readable = matches!(
                                self.tcx.get(ty),
                                Ty::MerchantCode
                                    | Ty::Pin
                                    | Ty::Msisdn
                                    | Ty::Int
                                    | Ty::String
                                    | Ty::Error
                                    | Ty::Amount(
                                        nolos_types::Cur::Const(_),
                                        nolos_types::Scale::Const(_)
                                    )
                            );
                            if !readable {
                                let found = self.show(ty);
                                self.mismatch(
                                    self.p.types[t].span,
                                    "an input a step can read: MerchantCode, Pin, Msisdn, Int, \
                                     String or Amount<C, S>",
                                    &found,
                                );
                            }
                            self.out.steps.insert((id, i), ty);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// N0318 for `@copy` on a field whose type is not Copy: reading it would duplicate the
    /// value without moving anything. A generic parameter could be linear, so it counts.
    fn copy_fields(&mut self, generics: &[DefId], fields: &[nolos_hir::Field]) {
        for f in fields {
            if !f.annotations.iter().any(|a| self.p.text(*a) == "copy") {
                continue;
            }
            let ty = self.lower(f.ty, Holds::Var, generics, &mut Vec::new());
            if self.tcx.kind(ty) != nolos_types::Kind::Copy {
                let shown = self.show(ty);
                let name = self.p.text(f.name.symbol).to_owned();
                self.error(
                    codes::N0318,
                    f.name.span,
                    format!("`@copy` on field `{name}` of non-Copy type `{shown}`"),
                    "not a Copy type",
                    "`@copy` fields are read without moving the record, so a non-Copy value would \
                     be duplicated; remove `@copy`, and reading the field moves the record"
                        .to_owned(),
                );
            }
        }
    }

    /// N0309 unless `ty`, written at `hir` in the signature of flow `flow`, is Copy and holds
    /// no `Outcome`.
    fn flow_signature(&mut self, flow: DefId, hir: nolos_hir::TyId, ty: TyId) {
        let copy = self.tcx.kind(ty) == nolos_types::Kind::Copy;
        if copy && !self.mentions_outcome(ty) {
            return;
        }
        let name = self.p.text(self.p.defs[flow].name.symbol).to_owned();
        let shown = self.show(ty);
        self.error(
            codes::N0309,
            self.p.types[hir].span,
            format!("flow `{name}` cannot take or return non-Copy type `{shown}`; flows return `Result<T, Reason>`"),
            "not a Copy type",
            "flows are called by host code, which has no linearity checker: take Copy values \
             (amounts, handles, keys) and return `Result<T, Reason>`; move funds inside the flow \
             (ADR-0023)"
                .to_owned(),
        );
    }

    fn mentions_outcome(&mut self, ty: TyId) -> bool {
        match self.tcx.get(ty).clone() {
            Ty::Outcome(_) | Ty::HoldOutcome(_) => true,
            Ty::Option(t) | Ty::List(t) | Ty::Exists(t) => self.mentions_outcome(t),
            Ty::Result(a, b) => self.mentions_outcome(a) || self.mentions_outcome(b),
            Ty::Tuple(ts) | Ty::Record(_, ts) | Ty::Enum(_, ts) => {
                ts.into_iter().any(|t| self.mentions_outcome(t))
            }
            _ => false,
        }
    }

    /// A tariff row's money literal against the tariff's amount type (N0301, N0302).
    fn tariff_lit(&mut self, lit: &ScalarLit, expected: TyId) {
        let found = self.literal(lit);
        self.expect(lit.span, expected, found);
    }

    /// The type of a single-token literal (ADR-0027 decision 2).
    pub(crate) fn literal(&mut self, lit: &ScalarLit) -> TyId {
        let ty = match lit.kind {
            LitKind::Int => Ty::Int,
            LitKind::Decimal => Ty::Decimal,
            LitKind::Percent => Ty::Percent,
            LitKind::Duration => Ty::Duration,
            LitKind::Msisdn => Ty::Msisdn,
            LitKind::Bool => Ty::Bool,
            LitKind::Money => {
                let text = self.p.text(lit.text);
                let code = text.rsplit(' ').next().unwrap_or("");
                match CurrencyCode::new(code, self.currencies) {
                    Some(code) => {
                        let c = Cur::Const(code);
                        match self.default_scale(c) {
                            Some(s) => Ty::Amount(c, s),
                            None => Ty::Error,
                        }
                    }
                    // The lexer reported the unknown currency (N0012).
                    None => Ty::Error,
                }
            }
            LitKind::Size => {
                self.error(
                    codes::N0312,
                    lit.span,
                    "a size literal is only valid in a session header".to_owned(),
                    "not a value",
                    "sizes like `182 chars` give a session's screen size (`01` §9)".to_owned(),
                );
                Ty::Error
            }
        };
        self.intern(ty)
    }

    /// A written type. `generics` are the enclosing declaration's parameters; rigid hold
    /// names chosen under [`Holds::Rigid`] are pushed to `holds`.
    pub(crate) fn lower(
        &mut self,
        id: nolos_hir::TyId,
        mode: Holds,
        generics: &[DefId],
        holds: &mut Vec<HoldName>,
    ) -> TyId {
        let t = self.p.types[id].clone();
        let ty = match &t.kind {
            HirTy::Error => Ty::Error,
            HirTy::List(inner) => {
                let elem = self.lower(*inner, Holds::Bound, generics, holds);
                let elem = if self.mentions_bound(elem) {
                    self.intern(Ty::Exists(elem))
                } else {
                    elem
                };
                Ty::List(elem)
            }
            HirTy::Tuple(ts) => Ty::Tuple(
                ts.iter()
                    .map(|&t| self.lower(t, mode, generics, holds))
                    .collect(),
            ),
            HirTy::Path { res, args } => {
                return self.lower_path(*res, args, t.span, mode, generics, holds);
            }
        };
        self.intern(ty)
    }

    fn lower_path(
        &mut self,
        res: Res,
        args: &[TyArg],
        span: nolos_span::Span,
        mode: Holds,
        generics: &[DefId],
        holds: &mut Vec<HoldName>,
    ) -> TyId {
        let mut tys = Vec::new();
        let mut curs = Vec::new();
        let mut scales = Vec::new();
        for a in args {
            match a {
                TyArg::Type(t) => match &self.p.types[*t].kind {
                    HirTy::Path {
                        res: Res::Currency(sym),
                        args,
                    } if args.is_empty() => {
                        let text = self.p.text(*sym);
                        if let Some(code) = CurrencyCode::new(text, self.currencies) {
                            curs.push(Cur::Const(code));
                        }
                    }
                    _ => tys.push(self.lower(*t, mode, generics, holds)),
                },
                TyArg::Lit(lit) => {
                    let text = self.p.text(lit.text).replace('_', "");
                    match text.parse::<u8>().ok().and_then(Scale::new) {
                        Some(s) => scales.push(s),
                        None => {
                            self.error(
                                codes::N0302,
                                lit.span,
                                format!("scale `{text}` is out of range"),
                                "not a scale",
                                "a scale is the number of minor-unit digits, 0 to 6 (`01` §3)"
                                    .to_owned(),
                            );
                            scales.push(Scale::Const(0));
                        }
                    }
                }
            }
        }
        // An argument that failed to resolve was reported; do not also blame the shape.
        if tys.iter().any(|&t| matches!(self.tcx.get(t), Ty::Error)) {
            return self.error_ty();
        }
        let shape = |n_cur: usize, n_scale: usize, n_ty: usize| {
            curs.len() == n_cur && scales.len() == n_scale && tys.len() == n_ty
        };
        let ty = match res {
            Res::Err => Ty::Error,
            Res::Def(def) => match &self.p.defs[def].kind {
                DefKind::Generic => match generics.iter().position(|&g| g == def) {
                    Some(i) => Ty::Param(i as u32),
                    None => Ty::Error,
                },
                DefKind::Record { generics: g, .. } | DefKind::Enum { generics: g, .. }
                    if g.len() == tys.len() =>
                {
                    // N0311: a generic argument must not smuggle a PIN into a field.
                    if tys.iter().any(|&t| self.mentions_pin(t)) {
                        self.pin_error(span, "stored in a record");
                    }
                    if matches!(self.p.defs[def].kind, DefKind::Record { .. }) {
                        Ty::Record(def, tys)
                    } else {
                        Ty::Enum(def, tys)
                    }
                }
                _ => {
                    let name = self.p.text(self.p.defs[def].name.symbol).to_owned();
                    return self.bad_args(span, &name);
                }
            },
            Res::PreludeType(t) => {
                use PreludeType as P;
                let simple = match t {
                    P::Int => Some(Ty::Int),
                    P::Decimal => Some(Ty::Decimal),
                    P::Bool => Some(Ty::Bool),
                    P::String => Some(Ty::String),
                    P::Duration => Some(Ty::Duration),
                    P::Instant => Some(Ty::Instant),
                    P::Percent => Some(Ty::Percent),
                    P::Msisdn => Some(Ty::Msisdn),
                    P::Currency => Some(Ty::Currency),
                    P::Reason => Some(Ty::Reason),
                    P::Insufficient => Some(Ty::Insufficient),
                    P::MerchantCode => Some(Ty::MerchantCode),
                    P::Pin => Some(Ty::Pin),
                    P::IdemKey => Some(Ty::IdemKey),
                    P::Wallet => Some(Ty::Handle(Handle::Wallet)),
                    P::Customer => Some(Ty::Handle(Handle::Customer)),
                    P::Merchant => Some(Ty::Handle(Handle::Merchant)),
                    P::Agent => Some(Ty::Handle(Handle::Agent)),
                    P::Device => Some(Ty::Handle(Handle::Device)),
                    P::Sender => Some(Ty::Handle(Handle::Sender)),
                    P::CollectionAccount => Some(Ty::Handle(Handle::CollectionAccount)),
                    _ => None,
                };
                match (simple, t) {
                    (Some(ty), _) if shape(0, 0, 0) => ty,
                    (Some(_), _) => return self.bad_args(span, t.as_str()),
                    (None, P::Amount) if shape(1, 1, 0) => Ty::Amount(curs[0], scales[0]),
                    (None, P::Money) if shape(1, 1, 0) => Ty::Money(curs[0], scales[0]),
                    (None, P::Hold) if shape(1, 0, 0) => {
                        let h = match mode {
                            Holds::Rigid => {
                                let h = self.inf.rigid();
                                holds.push(h);
                                h
                            }
                            Holds::Var => self.inf.hold_var(),
                            Holds::Bound => HoldName::BOUND,
                        };
                        Ty::Hold(curs[0], h)
                    }
                    (None, P::Remainder) if shape(1, 0, 0) => Ty::Remainder(curs[0]),
                    (None, P::Account) if shape(1, 0, 0) => Ty::Account(curs[0]),
                    (None, P::Quote) if shape(2, 0, 0) => Ty::Quote(curs[0], curs[1]),
                    (None, P::Result) if shape(0, 0, 2) => Ty::Result(tys[0], tys[1]),
                    (None, P::Option) if shape(0, 0, 1) => Ty::Option(tys[0]),
                    (None, P::Outcome) if shape(0, 0, 1) => Ty::Outcome(tys[0]),
                    (None, P::Probe) if shape(0, 0, 1) => Ty::Probe(tys[0]),
                    (None, P::Collection | P::Receipt | P::Abort) => {
                        self.error(
                            codes::N0312,
                            span,
                            format!("`{}` cannot be written as a type", t.as_str()),
                            "not a writable type",
                            "collections come from `R::expect`, and rail evidence from a rail \
                             operation; neither appears in a written type (ADR-0023)"
                                .to_owned(),
                        );
                        Ty::Error
                    }
                    _ => return self.bad_args(span, t.as_str()),
                }
            }
            _ => {
                self.mismatch(span, "a type", "a value");
                Ty::Error
            }
        };
        self.intern(ty)
    }

    fn bad_args(&mut self, span: nolos_span::Span, name: &str) -> TyId {
        let help = match name {
            "Amount" | "Money" => "write the currency and the scale, e.g. `Amount<XAF, 0>`",
            "Hold" | "Remainder" | "Account" => "write the currency, e.g. `Hold<XAF>`",
            "Quote" => "write both currencies, e.g. `Quote<USD, XAF>`",
            "Result" => "write both types, e.g. `Result<(), Reason>`",
            "Probe" => "write the type its outcome carries, e.g. `Probe<Int>` (ADR-0031)",
            _ => "check the generic arguments of this type",
        };
        self.error(
            codes::N0312,
            span,
            format!("wrong generic arguments for `{name}`"),
            "here",
            help.to_owned(),
        );
        self.error_ty()
    }

    pub(crate) fn mentions_bound(&mut self, ty: TyId) -> bool {
        let mut found = false;
        self.map_holds(ty, &mut |h| {
            found |= h == HoldName::BOUND;
            h
        });
        found
    }

    /// `ty` with every hold name passed through `f`.
    pub(crate) fn map_holds(&mut self, ty: TyId, f: &mut dyn FnMut(HoldName) -> HoldName) -> TyId {
        let t = self.tcx.get(ty).clone();
        let out = match t {
            Ty::Hold(c, h) => Ty::Hold(c, f(h)),
            Ty::Collection(r, c, h) => Ty::Collection(r, c, f(h)),
            Ty::Receipt(h) => Ty::Receipt(f(h)),
            Ty::Abort(h) => Ty::Abort(f(h)),
            Ty::HoldProbe(h) => Ty::HoldProbe(f(h)),
            Ty::HoldOutcome(h) => Ty::HoldOutcome(f(h)),
            Ty::Exists(t) => Ty::Exists(self.map_holds(t, f)),
            Ty::Outcome(t) => Ty::Outcome(self.map_holds(t, f)),
            Ty::Probe(t) => Ty::Probe(self.map_holds(t, f)),
            Ty::Option(t) => Ty::Option(self.map_holds(t, f)),
            Ty::List(t) => Ty::List(self.map_holds(t, f)),
            Ty::Result(a, b) => {
                let a = self.map_holds(a, f);
                Ty::Result(a, self.map_holds(b, f))
            }
            Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(|t| self.map_holds(t, f)).collect()),
            Ty::Record(d, ts) => {
                Ty::Record(d, ts.into_iter().map(|t| self.map_holds(t, f)).collect())
            }
            Ty::Enum(d, ts) => Ty::Enum(d, ts.into_iter().map(|t| self.map_holds(t, f)).collect()),
            _ => return ty,
        };
        self.intern(out)
    }

    /// A packed element `∃ι.τ` opened with a fresh rigid name (ADR-0022); other types as is.
    pub(crate) fn unpack(&mut self, ty: TyId) -> TyId {
        let ty = self.inf.shallow(self.tcx, ty);
        match self.tcx.get(ty).clone() {
            Ty::Exists(inner) => {
                let fresh = self.inf.rigid();
                self.map_holds(inner, &mut |h| if h == HoldName::BOUND { fresh } else { h })
            }
            _ => ty,
        }
    }

    /// A signature instantiated for one call: parameter holds become variables, result holds
    /// fresh rigid names.
    pub(crate) fn instantiate(&mut self, sig: &Sig) -> (Vec<TyId>, TyId) {
        let mut map: Vec<(HoldName, HoldName)> = Vec::new();
        for &h in &sig.holds_in {
            map.push((h, self.inf.hold_var()));
        }
        for &h in &sig.holds_out {
            map.push((h, self.inf.rigid()));
        }
        let mut f = |h: HoldName| map.iter().find(|(a, _)| *a == h).map_or(h, |(_, b)| *b);
        let params = sig
            .params
            .iter()
            .map(|&t| self.map_holds(t, &mut f))
            .collect();
        let ret = self.map_holds(sig.ret, &mut f);
        (params, ret)
    }

    pub(crate) fn show_cur(&self, c: Cur) -> String {
        match self.inf.cur(c) {
            Cur::Const(code) => code.as_str().to_owned(),
            Cur::Var(_) => "?".to_owned(),
        }
    }

    pub(crate) fn show_scale(&self, s: Scale) -> String {
        match self.inf.scale(s) {
            Scale::Const(n) => n.to_string(),
            Scale::Var(_) => "?".to_owned(),
        }
    }

    /// A type as users write it: `Amount<XAF, 0>`, `Hold<XAF>`, `Result<(), Reason>`.
    pub(crate) fn show(&mut self, ty: TyId) -> String {
        let ty = self.resolve(ty);
        crate::print::display(self.tcx, self.p, ty, false)
    }
}
