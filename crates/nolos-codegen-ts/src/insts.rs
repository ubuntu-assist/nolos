//! IR instructions as TypeScript statements over `@nolos/runtime` (ADR-0036).

use nolos_ir::{Inst, Item, Op, Ty, TyArg};

use crate::emit::{json, millis, FnGen, WRITE};
use crate::types::ts;

type R<T> = Result<T, String>;

fn head(t: &Ty) -> &str {
    t.head().unwrap_or("")
}

fn scale_of(t: &Ty) -> R<u32> {
    match t {
        Ty::Con(_, args) => args
            .iter()
            .find_map(|a| match a {
                TyArg::Int(n) => Some(*n),
                _ => None,
            })
            .ok_or_else(|| format!("`{t}` has no scale")),
        _ => Err(format!("`{t}` has no scale")),
    }
}

fn currency_of(t: &Ty) -> R<String> {
    match t {
        Ty::Con(_, args) => args
            .iter()
            .find_map(|a| match a {
                TyArg::Ty(Ty::Con(c, xs)) if xs.is_empty() => Some(c.clone()),
                _ => None,
            })
            .ok_or_else(|| format!("`{t}` has no currency")),
        _ => Err(format!("`{t}` has no currency")),
    }
}

impl FnGen<'_> {
    pub(crate) fn pos(&mut self, inst: &Inst, i: usize) -> R<String> {
        let item = inst
            .items
            .get(i)
            .ok_or_else(|| format!("{} has no operand {i}", inst.op.as_str()))?;
        self.ex(item)
    }

    fn is_list(&self, item: &Item) -> bool {
        matches!(item, Item::Val(v) if matches!(self.ty_of(*v), Ok(Ty::List(_))))
    }

    fn result(&self, inst: &Inst) -> R<String> {
        inst.results
            .first()
            .map(|&r| self.v(r).to_owned())
            .ok_or_else(|| format!("{} has no result", inst.op.as_str()))
    }

    /// `x = e;`, or `e;` when nothing is bound.
    fn set(&mut self, inst: &Inst, e: &str) {
        match inst.results.first() {
            Some(&r) => {
                let line = format!("{} = {e};", self.v(r));
                self.line(&line);
            }
            None => self.line(&format!("{e};")),
        }
    }

    /// An account or wallet operand: a value, or a house account by name.
    fn account(&mut self, inst: &Inst, i: usize) -> R<String> {
        match inst.items.get(i) {
            Some(Item::Word(name)) => Ok(format!("rt.accounts[{}]!", json(name))),
            _ => self.pos(inst, i),
        }
    }

    /// A duration operand in milliseconds.
    pub(crate) fn duration(&mut self, item: Option<&Item>) -> R<String> {
        match item {
            Some(Item::Word(w)) => Ok(millis(w)?.to_string()),
            Some(other) => self.ex(other),
            None => Err("a missing duration".to_owned()),
        }
    }

    fn expires(&mut self, inst: &Inst) -> R<String> {
        let d = self.duration(inst.get("expires"))?;
        Ok(format!("{{ expiresAt: rt.clock.now() + {d} }}"))
    }

    fn round(inst: &Inst) -> R<String> {
        match inst.get("round") {
            Some(Item::Word(w)) => Ok(json(w)),
            _ => Err(format!("{} has no rounding mode", inst.op.as_str())),
        }
    }

    /// Values for the journal and checkpoints: a `Pin` is never one of them (ADR-0026), and a
    /// function is code, not data (the split it computes is journaled by its holds).
    fn journaled(&mut self, items: &[Item]) -> R<String> {
        let mut out = Vec::new();
        for item in items {
            if let Item::Val(v) = item {
                if self
                    .ty_of(*v)
                    .is_ok_and(|t| self.m.contains_pin(t) || matches!(t, nolos_ir::Ty::Fn(..)))
                {
                    continue;
                }
            }
            out.push(self.ex(item)?);
        }
        Ok(format!(
            "{}([{}])",
            self.im.value("journalValue"),
            out.join(", ")
        ))
    }

    /// What a split's stop carries: its input `first`, then the values it lists as `owned`.
    fn stop_items(&mut self, inst: &Inst, first: &str) -> R<String> {
        let mut out = vec![first.to_owned()];
        if let Some(Item::List(items)) = inst.get("owned") {
            for i in items.clone() {
                out.push(self.ex(&i)?);
            }
        }
        Ok(format!("[{}]", out.join(", ")))
    }

    fn compare(&mut self, inst: &Inst, op: &str) -> R<()> {
        let (a, b) = (self.pos(inst, 0)?, self.pos(inst, 1)?);
        let ty = match inst.items.first() {
            Some(Item::Val(v)) => head(self.ty_of(*v)?).to_owned(),
            _ => String::new(),
        };
        let e = match (ty.as_str(), op) {
            ("Amount", "===") => format!("{a}.equals({b})"),
            ("Amount", "!==") => format!("!{a}.equals({b})"),
            ("Amount", _) => format!("{a}.compare({b}) {op} 0"),
            (
                "Int" | "Duration" | "Instant" | "Bool" | "String" | "Msisdn" | "Reason"
                | "IdemKey",
                _,
            ) => {
                format!("{a} {op} {b}")
            }
            (_, "===") => format!("{}({a}, {b})", self.im.value("equal")),
            (_, "!==") => format!("!{}({a}, {b})", self.im.value("equal")),
            (other, _) => return Err(format!("no ordering on `{other}`")),
        };
        self.set(inst, &e);
        Ok(())
    }

    fn read(&mut self, inst: &Inst) -> R<()> {
        let on = self.pos(inst, 0)?;
        let ty = match inst.items.first() {
            Some(Item::Val(v)) => self.ty_of(*v)?.clone(),
            _ => return Err("read of a constant".to_owned()),
        };
        let e = match inst.get("field") {
            Some(Item::Int(i)) => format!("{on}[{i}]"),
            Some(Item::Word(f)) => match (head(&ty), f.as_str()) {
                ("Hold" | "Collection", "id") => format!("{}({on})", self.im.value("holdNumber")),
                ("Quote", "expiry") => format!("{on}.expiresAt"),
                (_, f) => format!("{on}.{}", crate::emit::ident(f)),
            },
            _ => return Err("read names no field".to_owned()),
        };
        self.set(inst, &e);
        Ok(())
    }

    fn enum_make(&mut self, inst: &Inst) -> R<()> {
        let r = inst.results.first().ok_or("enum.make has no result")?;
        let ty = self.ty_of(*r)?.clone();
        let Some(Item::Word(variant)) = inst.items.first() else {
            return Err("enum.make names no variant".to_owned());
        };
        let mut payload = Vec::new();
        for item in inst.items.iter().skip(1) {
            payload.push(self.ex(item)?);
        }
        let field = if head(&ty) == "Result" && variant == "Err" {
            "error"
        } else {
            "value"
        };
        let e = match payload.as_slice() {
            [] if head(&ty) == "Result" => {
                format!("{{ tag: {}, {field}: undefined }}", json(variant))
            }
            [] => format!("{{ tag: {} }}", json(variant)),
            [one] => format!("{{ tag: {}, {field}: {one} }}", json(variant)),
            many => format!(
                "{{ tag: {}, value: [{}] as const }}",
                json(variant),
                many.join(", ")
            ),
        };
        self.set(inst, &e);
        Ok(())
    }

    fn record_fields(&self, inst: &Inst, ty: &Ty) -> R<Vec<String>> {
        let fields = self
            .m
            .fields(ty)
            .ok_or_else(|| format!("{}: `{ty}` has no fields", inst.op.as_str()))?;
        Ok(fields
            .into_iter()
            .map(|(n, _)| crate::emit::ident(&n))
            .collect())
    }

    fn checkpoint(&mut self, inst: &Inst, next: Option<&Inst>) -> R<()> {
        let segment = match inst.items.first() {
            Some(Item::Id(s)) => s.trim_start_matches("seg_").to_owned(),
            _ => return Err("a checkpoint has no segment".to_owned()),
        };
        let live = match inst.get("live") {
            Some(Item::List(items)) => self.journaled(items)?,
            _ => self.journaled(&[])?,
        };
        let mut fields = vec![
            format!("fn: {}", json(&self.f.name)),
            format!("segment: {segment}"),
            format!("live: {live}"),
        ];
        if let Some(k) = inst.get("key") {
            let k = self.ex(k)?;
            fields.push(format!("key: {k}"));
        }
        let hold = match inst.get("hold") {
            Some(h) => Some(self.ex(h)?),
            None => None,
        };
        if let Some(h) = &hold {
            fields.push(format!("hold: {h}.id"));
        }
        let request = match inst.get("request") {
            Some(Item::List(items)) => Some(self.journaled(items)?),
            _ => None,
        };
        if let Some(r) = &request {
            fields.push(format!("request: {r}"));
        }
        fields.push("at: rt.clock.now()".to_owned());
        self.line(&format!(
            "await rt.checkpoints.record({{ {} }});",
            fields.join(", ")
        ));
        // Write-ahead (ADR-0024): the hold is `Pending` before the request leaves.
        if let (Some(h), Some(next)) = (hold, next.filter(|n| n.op == Op::RailCall)) {
            let Some(Item::Call(call, _)) = next.items.first() else {
                return Err("a rail call names no operation".to_owned());
            };
            let binding = call.rsplit_once("::").map_or("", |(b, _)| b);
            let key = match inst.get("key") {
                Some(k) => self.ex(k)?,
                None => return Err("a rail call's checkpoint has no key".to_owned()),
            };
            let hash = match inst.get("request") {
                Some(Item::List(items)) => {
                    let items = items.clone();
                    let mut parts = Vec::new();
                    for i in &items {
                        parts.push(self.ex(i)?);
                    }
                    format!("{}([{}])", self.im.value("requestHash"), parts.join(", "))
                }
                _ => return Err("a rail call's checkpoint has no request".to_owned()),
            };
            self.line(&format!(
                "await rt.ledger.markPending({h}, {{ binding: {}, key: {key}, requestHash: {hash} }});",
                json(binding)
            ));
        }
        Ok(())
    }

    fn rail_call(&mut self, inst: &Inst) -> R<()> {
        let Some(Item::Call(call, args)) = inst.items.first() else {
            return Err("a rail call names no operation".to_owned());
        };
        let (binding, op) = call
            .rsplit_once("::")
            .ok_or("a rail call names no binding")?;
        let mut parts = Vec::new();
        for a in args.clone() {
            parts.push(self.ex(&a)?);
        }
        let key = match inst.get("key") {
            Some(k) => self.ex(k)?,
            None => return Err("a rail call has no key".to_owned()),
        };
        parts.push(key);
        let e = format!(
            "await rt.rails[{}].{}({})",
            json(binding),
            crate::emit::ident(op),
            parts.join(", ")
        );
        self.set(inst, &e);
        Ok(())
    }

    fn defer_schedule(&mut self, inst: &Inst) -> R<()> {
        let Some(Item::Id(id)) = inst.items.first() else {
            return Err("defer.schedule names no defer".to_owned());
        };
        let defer = self
            .m
            .defers
            .iter()
            .find(|d| d.id.to_string() == *id)
            .ok_or_else(|| format!("no defer #{id}"))?;
        let defer_id = defer.committed.trim_end_matches("$committed").to_owned();
        let probe = match inst.get("probe") {
            Some(p) => self.ex(p)?,
            None => return Err("defer.schedule has no probe".to_owned()),
        };
        let every = self.duration(inst.get("every"))?;
        let until = match inst.get("until") {
            Some(Item::Word(w)) => format!("rt.clock.now() + {}", millis(w)?),
            Some(other) => self.ex(other)?,
            None => return Err("defer.schedule has no until".to_owned()),
        };
        let captured = match inst.get("captured") {
            Some(c) => self.ex(c)?,
            None => "[]".to_owned(),
        };
        let stored = self.im.value("storedProbe");
        self.line(&format!(
            "await rt.defers.schedule(rt.ledger, {{ deferId: {}, probe: {stored}({probe}), captured: {captured}, everyMs: {every}, until: {until} }});",
            json(&defer_id)
        ));
        Ok(())
    }

    /// One instruction; `next` is the one after it, for write-ahead.
    pub fn inst(&mut self, inst: &Inst, next: Option<&Inst>) -> R<()> {
        let p = |me: &mut Self, i: usize| me.pos(inst, i);
        match inst.op {
            Op::ConstInt | Op::ConstBool => {
                let e = p(self, 0)?;
                let e = if inst.op == Op::ConstBool {
                    e.trim_matches('"').to_owned()
                } else {
                    e
                };
                self.set(inst, &e);
            }
            Op::ConstStr => {
                let e = match inst.items.first() {
                    Some(i) => self.ex(i)?,
                    None => "\"\"".to_owned(),
                };
                self.set(inst, &e);
            }
            Op::ConstDur => {
                let e = self.duration(inst.items.first())?;
                self.set(inst, &e);
            }
            Op::ConstAmount => {
                let e = p(self, 0)?;
                self.set(inst, &e);
            }
            Op::ConstPercent | Op::ConstDecimal => {
                let class = if inst.op == Op::ConstPercent {
                    "Percent"
                } else {
                    "Decimal"
                };
                let e = format!("{}.parse({})", self.im.value(class), p(self, 0)?);
                self.set(inst, &e);
            }
            Op::ConstMsisdn => {
                let e = format!("{}({})", self.im.value("msisdn"), p(self, 0)?);
                self.set(inst, &e);
            }
            Op::ConstUnit => self.set(inst, "undefined"),
            Op::ConstItem => {
                let e = match inst.items.first() {
                    Some(Item::Word(w)) if w.contains("::") => format!("rt.accounts[{}]!", json(w)),
                    _ => p(self, 0)?,
                };
                self.set(inst, &e);
            }
            Op::Format => {
                let show = self.im.value("show");
                let mut parts = String::from("`");
                for item in &inst.items {
                    match item {
                        Item::Str(s) => parts.push_str(
                            &s.replace('\\', "\\\\")
                                .replace('`', "\\`")
                                .replace("${", "\\${"),
                        ),
                        other => {
                            let e = self.ex(other)?;
                            parts.push_str(&format!("${{{show}({e}, rt.locale)}}"));
                        }
                    }
                }
                parts.push('`');
                self.set(inst, &parts);
            }
            Op::AddAmount => {
                let e = format!("{}.add({})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::SubAmount => {
                let e = format!("{}.sub({})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                let (a, b) = (p(self, 0)?, p(self, 1)?);
                let ta = match inst.items.first() {
                    Some(Item::Val(v)) => head(self.ty_of(*v)?).to_owned(),
                    _ => String::new(),
                };
                let tb = match inst.items.get(1) {
                    Some(Item::Val(v)) => head(self.ty_of(*v)?).to_owned(),
                    _ => String::new(),
                };
                let e = match (inst.op, ta.as_str(), tb.as_str()) {
                    (Op::Mul, "Amount", _) => format!("{a}.mul({b})"),
                    (Op::Mul, _, "Amount") => format!("{b}.mul({a})"),
                    (op, "Int", "Int") => {
                        let sym = match op {
                            Op::Add => "+",
                            Op::Sub => "-",
                            Op::Mul => "*",
                            _ => "/",
                        };
                        format!("{a} {sym} {b}")
                    }
                    (op, x, y) => {
                        return Err(format!(
                            "no TypeScript for {} on `{x}` and `{y}`",
                            op.as_str()
                        ))
                    }
                };
                self.set(inst, &e);
            }
            Op::Neg => {
                let e = format!("-{}", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::Not => {
                let e = format!("!{}", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::MergeMoney => {
                let e = format!(
                    "{}.merge({}, {})",
                    self.im.value("Money"),
                    p(self, 0)?,
                    p(self, 1)?
                );
                self.set(inst, &e);
            }
            Op::Split => {
                let m = p(self, 0)?;
                // The parts are one list value, or literal parts (`05` §2).
                let parts = match inst.items.get(1) {
                    Some(Item::List(items)) if items.len() == 1 && self.is_list(&items[0]) => {
                        self.ex(&items[0])?
                    }
                    _ => p(self, 1)?,
                };
                let round = match inst.get("round") {
                    Some(Item::Word(w)) => format!(", {}", json(w)),
                    _ => String::new(),
                };
                let names: Vec<String> =
                    inst.results.iter().map(|&r| self.v(r).to_owned()).collect();
                let (rest, parts_out) = names.split_last().ok_or("split has no results")?;
                let split = self.im.value("Money");
                let stop = self.stop_items(inst, &m)?;
                self.line("{");
                self.depth += 1;
                // ADR-0048: a split that does not fit stops the flow with what it owns.
                let (helper, fname) = (self.im.value("splitStop"), json(&self.f.name));
                self.line(&format!(
                    "const s = (() => {{ try {{ return {split}.split({m}, {parts}{round}); }} catch (e) {{ throw {helper}(e, {fname}, {stop}); }} }})();"
                ));
                for (i, n) in parts_out.iter().enumerate() {
                    self.line(&format!("{n} = s.parts[{i}]!;"));
                }
                self.line(&format!("{rest} = s.rest;"));
                self.depth -= 1;
                self.line("}");
            }
            Op::CmpEq => self.compare(inst, "===")?,
            Op::CmpNe => self.compare(inst, "!==")?,
            Op::CmpLt => self.compare(inst, "<")?,
            Op::CmpLe => self.compare(inst, "<=")?,
            Op::CmpGt => self.compare(inst, ">")?,
            Op::CmpGe => self.compare(inst, ">=")?,
            Op::Read => self.read(inst)?,
            Op::TupleMake => {
                let mut parts = Vec::new();
                for i in 0..inst.items.len() {
                    parts.push(p(self, i)?);
                }
                self.set(inst, &format!("[{}] as const", parts.join(", ")));
            }
            Op::TupleUnpack => {
                // Each target is marked, so `function` can leave out one the body never reads.
                let names: Vec<String> = inst
                    .results
                    .iter()
                    .map(|&r| format!("{WRITE}{}{WRITE}", self.v(r)))
                    .collect();
                let t = p(self, 0)?;
                self.line(&format!("[{}] = {t};", names.join(", ")));
            }
            Op::RecordMake => {
                let r = inst.results.first().ok_or("record.make has no result")?;
                let ty = self.ty_of(*r)?.clone();
                let fields = self.record_fields(inst, &ty)?;
                let mut parts = Vec::new();
                for (i, f) in fields.iter().enumerate() {
                    parts.push(format!("{f}: {}", p(self, i + 1)?));
                }
                self.set(inst, &format!("{{ {} }}", parts.join(", ")));
            }
            Op::RecordUnpack => {
                let ty = match inst.items.first() {
                    Some(Item::Val(v)) => self.ty_of(*v)?.clone(),
                    _ => return Err("record.unpack of a constant".to_owned()),
                };
                let fields = self.record_fields(inst, &ty)?;
                let r = p(self, 0)?;
                let pairs: Vec<String> = fields
                    .iter()
                    .zip(&inst.results)
                    .map(|(f, &v)| format!("{f}: {}", self.v(v)))
                    .collect();
                self.line(&format!("({{ {} }} = {r});", pairs.join(", ")));
            }
            Op::EnumMake => self.enum_make(inst)?,
            Op::ListMake => {
                let mut parts = Vec::new();
                for i in 0..inst.items.len() {
                    parts.push(p(self, i)?);
                }
                self.set(inst, &format!("[{}]", parts.join(", ")));
            }
            Op::ListMap => {
                let e = format!(
                    "await {}({}, {})",
                    self.im.value("mapAsync"),
                    p(self, 0)?,
                    p(self, 1)?
                );
                self.set(inst, &e);
            }
            Op::ListLen => {
                let e = format!("BigInt({}.length)", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::ClosureMake => {
                let Some(Item::Fun(name)) = inst.items.first() else {
                    return Err("closure.make names no function".to_owned());
                };
                let (params, _, _) = self
                    .m
                    .signature(name)
                    .ok_or_else(|| format!("no function @{name}"))?;
                let captured = match inst.get("captured") {
                    Some(Item::List(items)) => items.clone(),
                    _ => Vec::new(),
                };
                let mut args: Vec<String> = Vec::new();
                for c in &captured {
                    args.push(self.ex(c)?);
                }
                let mut ps = Vec::new();
                for (i, t) in params.iter().enumerate().skip(captured.len()) {
                    ps.push(format!("a{i}: {}", ts(self.m, t, self.im)?));
                    args.push(format!("a{i}"));
                }
                let callee = self.callee(name)?;
                self.set(
                    inst,
                    &format!("(({}) => {callee}(rt, {}))", ps.join(", "), args.join(", ")),
                );
            }
            Op::Call => {
                let Some(Item::Call(head_name, args)) = inst.items.first() else {
                    return Err("call names no function".to_owned());
                };
                let name = head_name.trim_start_matches('@').to_owned();
                let mut parts = Vec::new();
                for a in args.clone() {
                    parts.push(self.ex(&a)?);
                }
                let callee = self.callee(&name)?;
                let mut all = vec!["rt".to_owned()];
                all.extend(parts);
                let e = format!("await {callee}({})", all.join(", "));
                // A callee a failed split can stop: what this caller owns goes with the stop
                // (ADR-0048).
                match inst.get("owned") {
                    Some(owned @ Item::List(_)) => {
                        let owned = self.ex(&owned.clone())?;
                        self.line("try {");
                        self.depth += 1;
                        self.set(inst, &e);
                        self.depth -= 1;
                        let helper = self.im.value("stopWith");
                        self.line("} catch (e) {");
                        self.line(&format!("  throw {helper}(e, {owned});"));
                        self.line("}");
                    }
                    _ => self.set(inst, &e),
                }
            }
            Op::CallValue => {
                let f = p(self, 0)?;
                let mut parts = Vec::new();
                for i in 1..inst.items.len() {
                    parts.push(p(self, i)?);
                }
                self.set(inst, &format!("await {f}({})", parts.join(", ")));
            }
            Op::AmountPercent | Op::AmountTimes | Op::AmountDividedBy => {
                let method = match inst.op {
                    Op::AmountPercent => "percent",
                    Op::AmountTimes => "times",
                    _ => "dividedBy",
                };
                let e = format!(
                    "{}.{method}({}, {})",
                    p(self, 0)?,
                    p(self, 1)?,
                    Self::round(inst)?
                );
                self.set(inst, &e);
            }
            Op::AmountCheckedSub => {
                let e = format!("{}.checkedSub({})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::AmountSum => {
                let r = inst.results.first().ok_or("amount.sum has no result")?;
                let ty = self.ty_of(*r)?.clone();
                let amount = self.im.value("Amount");
                let e = format!(
                    "{amount}.sum({}, {amount}.zero({}, {}))",
                    p(self, 0)?,
                    json(&currency_of(&ty)?),
                    scale_of(&ty)?
                );
                self.set(inst, &e);
            }
            Op::QuoteApply => {
                let r = inst.results.first().ok_or("quote.apply has no result")?;
                let scale = scale_of(&self.ty_of(*r)?.clone())?;
                let e = format!(
                    "{}.apply({}, {scale}, {})",
                    p(self, 0)?,
                    p(self, 1)?,
                    Self::round(inst)?
                );
                self.set(inst, &e);
            }
            Op::RemainderIntoMoney => {
                let e = format!("{}.intoMoney({})", self.im.value("Remainder"), p(self, 0)?);
                self.set(inst, &e);
            }
            Op::IdemNew => {
                let e = format!("{}()", self.im.value("idemNew"));
                self.set(inst, &e);
            }
            Op::IdemFrom => {
                let e = format!("{}({})", self.im.value("idemFrom"), p(self, 0)?);
                self.set(inst, &e);
            }
            Op::IdemDerive => {
                let e = format!(
                    "{}({}, {})",
                    self.im.value("idemDerive"),
                    p(self, 0)?,
                    p(self, 1)?
                );
                self.set(inst, &e);
            }
            Op::LedgerReserve => {
                let e = format!(
                    "await rt.ledger.reserve({}, {}, {})",
                    self.account(inst, 0)?,
                    p(self, 1)?,
                    self.expires(inst)?
                );
                self.set(inst, &e);
            }
            Op::LedgerExpect => {
                let binding = match inst.items.first() {
                    Some(Item::Word(w)) => json(w),
                    _ => return Err("ledger.expect names no binding".to_owned()),
                };
                let e = format!(
                    "await rt.ledger.expect({binding}, {}, {})",
                    p(self, 1)?,
                    self.expires(inst)?
                );
                self.set(inst, &e);
            }
            Op::LedgerPost => {
                let e = format!("await rt.ledger.post({}, {})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::LedgerVoid => {
                let e = format!("await rt.ledger.void({}, {})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::LedgerCredit => {
                let e = format!(
                    "await rt.ledger.credit({}, {})",
                    self.account(inst, 0)?,
                    p(self, 1)?
                );
                self.set(inst, &e);
            }
            Op::LedgerCapture => {
                let e = format!("await rt.ledger.capture({})", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::LedgerHoldFunds => {
                let e = format!(
                    "await rt.ledger.holdFunds({}, {}, {})",
                    self.account(inst, 0)?,
                    p(self, 1)?,
                    self.expires(inst)?
                );
                self.set(inst, &e);
            }
            Op::LedgerSplitBy => {
                let (h, list, f) = (p(self, 0)?, p(self, 1)?, p(self, 2)?);
                let r = self.result(inst)?;
                let map = self.im.value("mapAsync");
                let stop = self.stop_items(inst, &h)?;
                self.line("{");
                self.depth += 1;
                self.line(&format!("const amounts = await {map}({list}, {f});"));
                // ADR-0048: parts that do not add up stop the flow with what it owns.
                let (helper, fname) = (self.im.value("splitStop"), json(&self.f.name));
                self.line(&format!(
                    "const holds = await (async () => {{ try {{ return await rt.ledger.splitBy({h}, amounts); }} catch (e) {{ throw {helper}(e, {fname}, {stop}); }} }})();"
                ));
                self.line(&format!(
                    "{r} = holds.map((part, i) => [{list}[i]!, part] as const);"
                ));
                self.depth -= 1;
                self.line("}");
            }
            Op::LedgerConvert => {
                let e = format!(
                    "await rt.ledger.convert({}, {}, {})",
                    p(self, 0)?,
                    p(self, 1)?,
                    Self::round(inst)?
                );
                self.set(inst, &e);
            }
            Op::LedgerAbsorb => {
                let e = format!(
                    "await rt.ledger.absorb({}, {})",
                    p(self, 0)?,
                    self.account(inst, 1)?
                );
                self.set(inst, &e);
            }
            Op::FxQuote => {
                let (from, to) = (p(self, 0)?, p(self, 1)?);
                let valid = self.duration(inst.get("valid"))?;
                let max = match inst.get("max") {
                    Some(m) => self.ex(m)?,
                    None => return Err("fx.quote has no max".to_owned()),
                };
                let e =
                    format!("await rt.fx.quote({from}, {to}, {{ validMs: {valid}, max: {max} }})");
                self.set(inst, &e);
            }
            Op::DirectoryVerifyPin => {
                let e = format!(
                    "await rt.directory.verifyPin({}, {})",
                    p(self, 0)?,
                    p(self, 1)?
                );
                self.set(inst, &e);
            }
            Op::DirectoryFindMerchant => {
                let e = format!("await rt.directory.findMerchant({})", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::Escalate => {
                let mut args = vec![p(self, 0)?];
                if inst.items.len() > 1 {
                    args.push(p(self, 1)?);
                }
                self.set(
                    inst,
                    &format!("await rt.ledger.escalate({})", args.join(", ")),
                );
            }
            Op::Checkpoint => self.checkpoint(inst, next)?,
            Op::RailCall => self.rail_call(inst)?,
            Op::ProbeStatus => {
                let r = inst.results.first().ok_or("probe.status has no result")?;
                let t = self.ts_of(*r)?;
                let e = format!("(await rt.status({})) as {t}", p(self, 0)?);
                self.set(inst, &e);
            }
            Op::DeferSchedule => self.defer_schedule(inst)?,
            Op::NotifySms => {
                let e = format!("await rt.notify.sms({}, {})", p(self, 0)?, p(self, 1)?);
                self.set(inst, &e);
            }
            Op::JournalEmit => {
                let Some(Item::Word(kind)) = inst.items.first() else {
                    return Err("journal.emit names no kind".to_owned());
                };
                let values = match inst.items.get(1) {
                    Some(Item::List(items)) => self.journaled(&items.clone())?,
                    _ => self.journaled(&[])?,
                };
                self.line(&format!("await rt.journal.emit({}, {values});", json(kind)));
            }
        }
        Ok(())
    }
}
