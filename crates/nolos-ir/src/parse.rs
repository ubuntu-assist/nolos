//! The `.kir` parser (`docs/05-ir.md` §5). It reports the first error and never panics on any
//! input: the verifier, not the parser, decides whether a module is valid.

use std::collections::{BTreeSet, HashMap};

use crate::ty::BOUND;
use crate::*;

/// How deep types and operand lists may nest, so that hostile input cannot exhaust the stack.
const MAX_NESTING: u32 = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    /// A name or number: `Hold`, `bb3`, `30s`, `a::b`, `ledger.post`.
    Word(String),
    /// `%name`.
    Value(String),
    /// `@name`.
    Fun(String),
    /// `#name`.
    Id(String),
    /// `$0`.
    Param(u32),
    /// `ι3`, with [`BOUND`] for `ι*`.
    Hold(u32),
    /// `"text"`.
    Str(String),
    /// `∃ι*.`
    Exists,
    /// `->`
    Arrow,
    /// Punctuation.
    Sym(char),
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$')
}

fn string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, String> {
    let mut out = String::new();
    loop {
        let Some(c) = chars.next() else {
            return Err("unterminated string".to_owned());
        };
        match c {
            '"' => return Ok(out),
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('0') => out.push('\0'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some('u') => {
                    if chars.next() != Some('{') {
                        return Err("expected `{` in a string escape".to_owned());
                    }
                    let mut hex = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(h) if hex.len() < 6 => hex.push(h),
                            _ => return Err("malformed string escape".to_owned()),
                        }
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or("malformed string escape")?;
                    out.push(code);
                }
                _ => return Err("unknown string escape".to_owned()),
            },
            c => out.push(c),
        }
    }
}

fn number(text: String) -> Result<u32, String> {
    text.parse().map_err(|_| format!("bad number `{text}`"))
}

fn tokens(src: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let mut chars = src.chars().peekable();
    let take = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
        let mut w = String::new();
        while let Some(&c) = chars.peek() {
            if c == ':' {
                // `::` joins a path; a lone `:` is punctuation.
                let mut ahead = chars.clone();
                ahead.next();
                if ahead.peek() != Some(&':') {
                    break;
                }
                w.push_str("::");
                chars.next();
                chars.next();
                continue;
            }
            if !word_char(c) {
                break;
            }
            w.push(c);
            chars.next();
        }
        w
    };
    while let Some(&c) = chars.peek() {
        match c {
            c if c.is_whitespace() => {
                chars.next();
            }
            ';' => while chars.next().is_some_and(|c| c != '\n') {},
            '"' => {
                chars.next();
                out.push(Tok::Str(string(&mut chars)?));
            }
            '%' | '@' | '#' | '$' => {
                chars.next();
                let w = take(&mut chars);
                if w.is_empty() {
                    return Err(format!("expected a name after `{c}`"));
                }
                out.push(match c {
                    '%' => Tok::Value(w),
                    '@' => Tok::Fun(w),
                    '#' => Tok::Id(w),
                    _ => Tok::Param(number(w)?),
                });
            }
            'ι' => {
                chars.next();
                if chars.peek() == Some(&'*') {
                    chars.next();
                    out.push(Tok::Hold(BOUND));
                } else {
                    out.push(Tok::Hold(number(take(&mut chars))?));
                }
            }
            '∃' => {
                chars.next();
                let rest = [chars.next(), chars.next(), chars.next()];
                if rest != [Some('ι'), Some('*'), Some('.')] {
                    return Err("expected `∃ι*.`".to_owned());
                }
                out.push(Tok::Exists);
            }
            '-' => {
                chars.next();
                if chars.peek() == Some(&'>') {
                    chars.next();
                    out.push(Tok::Arrow);
                } else {
                    let w = take(&mut chars);
                    out.push(Tok::Word(format!("-{w}")));
                }
            }
            c if word_char(c) => {
                let w = take(&mut chars);
                out.push(Tok::Word(w));
            }
            '(' | ')' | '<' | '>' | '[' | ']' | '{' | '}' | ',' | '=' | '|' | ':' => {
                chars.next();
                out.push(Tok::Sym(c));
            }
            c => return Err(format!("unexpected `{c}`")),
        }
    }
    Ok(out)
}

/// One function's names: a value exists from the first time it is named.
#[derive(Default)]
struct Values {
    ids: HashMap<String, ValueId>,
    data: Vec<ValueData>,
}

impl Values {
    fn id(&mut self, name: String) -> ValueId {
        if let Some(&v) = self.ids.get(&name) {
            return v;
        }
        let v = ValueId(u32::try_from(self.data.len()).unwrap_or(u32::MAX));
        self.data.push(ValueData {
            name: name.clone(),
            ty: None,
        });
        self.ids.insert(name, v);
        v
    }

    fn define(&mut self, name: String, ty: Ty) -> ValueId {
        let v = self.id(name);
        if let Some(d) = self.data.get_mut(v.0 as usize) {
            d.ty = Some(ty);
        }
        v
    }
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

type P<T> = Result<T, String>;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn at(&self, c: char) -> bool {
        self.peek() == Some(&Tok::Sym(c))
    }

    fn at_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(x)) if x == w)
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.at(c);
        if found {
            self.pos += 1;
        }
        found
    }

    fn eat_word(&mut self, w: &str) -> bool {
        let found = self.at_word(w);
        if found {
            self.pos += 1;
        }
        found
    }

    fn expect(&mut self, c: char) -> P<()> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(format!("expected `{c}`, found {:?}", self.peek()))
        }
    }

    /// `1500ms`, as written by the printer.
    fn ms(word: &str) -> P<u64> {
        word.strip_suffix("ms")
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("expected milliseconds such as `1500ms`, found `{word}`"))
    }

    fn word(&mut self) -> P<String> {
        match self.next() {
            Some(Tok::Word(w)) => Ok(w),
            other => Err(format!("expected a name, found {other:?}")),
        }
    }

    fn fun(&mut self) -> P<String> {
        match self.next() {
            Some(Tok::Fun(w)) => Ok(w),
            other => Err(format!("expected `@name`, found {other:?}")),
        }
    }

    fn value(&mut self) -> P<String> {
        match self.next() {
            Some(Tok::Value(w)) => Ok(w),
            other => Err(format!("expected `%name`, found {other:?}")),
        }
    }

    fn comma_list<T>(&mut self, end: char, mut f: impl FnMut(&mut Self) -> P<T>) -> P<Vec<T>> {
        let mut out = Vec::new();
        while !self.eat(end) {
            if self.peek().is_none() {
                return Err(format!("expected `{end}`"));
            }
            out.push(f(self)?);
            if !self.eat(',') && !self.at(end) {
                return Err(format!("expected `,` or `{end}`, found {:?}", self.peek()));
            }
        }
        Ok(out)
    }

    fn ty(&mut self, depth: u32) -> P<Ty> {
        if depth > MAX_NESTING {
            return Err("a type is nested too deeply".to_owned());
        }
        let d = depth + 1;
        match self.next() {
            Some(Tok::Sym('(')) => Ok(Ty::Tuple(self.comma_list(')', |p| p.ty(d))?)),
            Some(Tok::Sym('[')) => {
                let t = self.ty(d)?;
                self.expect(']')?;
                Ok(Ty::List(Box::new(t)))
            }
            Some(Tok::Exists) => Ok(Ty::Exists(Box::new(self.ty(d)?))),
            Some(Tok::Param(i)) => Ok(Ty::Param(i)),
            Some(Tok::Word(w)) if w == "fn" => {
                self.expect('(')?;
                let params = self.comma_list(')', |p| p.ty(d))?;
                if self.next() != Some(Tok::Arrow) {
                    return Err("expected `->`".to_owned());
                }
                Ok(Ty::Fn(params, Box::new(self.ty(d)?)))
            }
            Some(Tok::Word(w)) => {
                let args = if self.eat('<') {
                    self.comma_list('>', |p| p.ty_arg(d))?
                } else {
                    Vec::new()
                };
                Ok(Ty::Con(w, args))
            }
            other => Err(format!("expected a type, found {other:?}")),
        }
    }

    fn ty_arg(&mut self, depth: u32) -> P<TyArg> {
        match self.peek() {
            Some(Tok::Hold(h)) => {
                let h = *h;
                self.pos += 1;
                Ok(TyArg::Hold(h))
            }
            Some(Tok::Word(w)) if w.chars().all(|c| c.is_ascii_digit()) => {
                let n = number(w.clone())?;
                self.pos += 1;
                Ok(TyArg::Int(n))
            }
            _ => Ok(TyArg::Ty(self.ty(depth)?)),
        }
    }

    fn type_decl(&mut self) -> P<TypeDecl> {
        let name = self.word()?;
        self.expect('=')?;
        if self.eat('{') {
            let fields = self.comma_list('}', |p| {
                let n = p.word()?;
                p.expect(':')?;
                Ok((n, p.ty(0)?))
            })?;
            return Ok(TypeDecl {
                name,
                body: TypeBody::Record(fields),
            });
        }
        let mut variants = Vec::new();
        loop {
            let v = self.word()?;
            let payload = if self.eat('(') {
                self.comma_list(')', |p| p.ty(0))?
            } else {
                Vec::new()
            };
            variants.push((v, payload));
            if !self.eat('|') {
                break;
            }
        }
        Ok(TypeDecl {
            name,
            body: TypeBody::Enum(variants),
        })
    }

    fn typed_value(&mut self, values: &mut Values) -> P<ValueId> {
        let name = self.value()?;
        self.expect(':')?;
        Ok(values.define(name, self.ty(0)?))
    }

    fn item(&mut self, values: &mut Values, depth: u32) -> P<Item> {
        if depth > MAX_NESTING {
            return Err("operands are nested too deeply".to_owned());
        }
        let d = depth + 1;
        match self.next() {
            Some(Tok::Value(v)) => Ok(Item::Val(values.id(v))),
            Some(Tok::Str(s)) => Ok(Item::Str(s)),
            Some(Tok::Id(s)) => Ok(Item::Id(s)),
            Some(Tok::Sym('[')) => Ok(Item::List(self.comma_list(']', |p| p.item(values, d))?)),
            Some(Tok::Sym('(')) => {
                self.expect(')')?;
                Ok(Item::Word("()".to_owned()))
            }
            Some(Tok::Fun(f)) => {
                if self.eat('(') {
                    let args = self.comma_list(')', |p| p.item(values, d))?;
                    Ok(Item::Call(format!("@{f}"), args))
                } else {
                    Ok(Item::Fun(f))
                }
            }
            Some(Tok::Word(w)) => {
                if self.eat('(') {
                    let args = self.comma_list(')', |p| p.item(values, d))?;
                    return Ok(Item::Call(w, args));
                }
                let digits = w.strip_prefix('-').unwrap_or(&w);
                if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                    return Ok(Item::Word(w));
                }
                let n: i128 = w.parse().map_err(|_| format!("bad number `{w}`"))?;
                self.amount_tail(n)
            }
            other => Err(format!("expected an operand, found {other:?}")),
        }
    }

    /// `5000` or, with what follows, `5000 XAF@0`.
    fn amount_tail(&mut self, n: i128) -> P<Item> {
        if !matches!(
            (self.peek(), self.toks.get(self.pos + 1)),
            (Some(Tok::Word(_)), Some(Tok::Fun(_)))
        ) {
            return Ok(Item::Int(n));
        }
        let currency = self.word()?;
        let scale = self.fun()?;
        let scale = scale.parse().map_err(|_| format!("bad scale `{scale}`"))?;
        Ok(Item::Amount {
            minor: n,
            currency,
            scale,
        })
    }

    fn operands(&mut self, inst: &mut Inst, values: &mut Values) -> P<()> {
        if self.line_ends() {
            return Ok(());
        }
        loop {
            let named = matches!(
                (self.peek(), self.toks.get(self.pos + 1)),
                (Some(Tok::Word(_)), Some(Tok::Sym('=')))
            );
            if named {
                let name = self.word()?;
                self.expect('=')?;
                let item = self.item(values, 0)?;
                inst.named.push((name, item));
            } else {
                inst.items.push(self.item(values, 0)?);
            }
            if !self.eat(',') {
                return Ok(());
            }
        }
    }

    /// Whether the next token starts another instruction, a block or the function's end.
    fn line_ends(&self) -> bool {
        let after = self.toks.get(self.pos + 1);
        match self.peek() {
            None | Some(Tok::Sym('}')) => true,
            // `%r: T = …` starts an instruction; a bare `%v` is an operand.
            Some(Tok::Value(_)) => after == Some(&Tok::Sym(':')),
            // `escalate %h` starts one; `journal.emit escalate, […]` has an operand.
            Some(Tok::Word(w)) => {
                let label = w
                    .strip_prefix("bb")
                    .is_some_and(|n| n.parse::<u32>().is_ok());
                (label && matches!(after, Some(Tok::Sym(':' | '('))))
                    || ((Op::from_text(w).is_some() || is_terminator(w))
                        && after != Some(&Tok::Sym(',')))
            }
            _ => false,
        }
    }

    fn inst(&mut self, values: &mut Values) -> P<Inst> {
        let mut results = Vec::new();
        if matches!(self.peek(), Some(Tok::Value(_))) {
            loop {
                results.push(self.typed_value(values)?);
                if !self.eat(',') {
                    break;
                }
            }
            self.expect('=')?;
        }
        let text = self.word()?;
        let op = Op::from_text(&text).ok_or_else(|| format!("unknown opcode `{text}`"))?;
        let mut inst = Inst {
            results,
            op,
            items: Vec::new(),
            named: Vec::new(),
            span: SpanTag::default(),
        };
        self.operands(&mut inst, values)?;
        Ok(inst)
    }

    fn target(&mut self, values: &mut Values) -> P<Target> {
        let w = self.word()?;
        let block = w
            .strip_prefix("bb")
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("expected a block, found `{w}`"))?;
        let args = if self.eat('(') {
            self.comma_list(')', |p| {
                let v = p.value()?;
                Ok(values.id(v))
            })?
        } else {
            Vec::new()
        };
        Ok(Target { block, args })
    }

    /// `name: bb`.
    fn arm(&mut self, values: &mut Values) -> P<(String, Target)> {
        let name = self.word()?;
        self.expect(':')?;
        Ok((name, self.target(values)?))
    }

    fn switch(&mut self, kind: SwitchKind, values: &mut Values) -> P<Term> {
        let v = self.value()?;
        let value = values.id(v);
        self.expect(',')?;
        let mut arms = Vec::new();
        let mut otherwise = None;
        if kind == SwitchKind::Enum {
            self.expect('[')?;
            arms = self.comma_list(']', |p| p.arm(values))?;
            if self.eat(',') {
                otherwise = Some(self.otherwise(values)?);
            }
            return Ok(Term::Switch {
                kind,
                value,
                arms,
                otherwise,
            });
        }
        loop {
            if self.at_word("otherwise") {
                otherwise = Some(self.otherwise(values)?);
                break;
            }
            arms.push(self.arm(values)?);
            if !self.eat(',') {
                break;
            }
        }
        Ok(Term::Switch {
            kind,
            value,
            arms,
            otherwise,
        })
    }

    fn otherwise(&mut self, values: &mut Values) -> P<Target> {
        if !self.eat_word("otherwise") {
            return Err("expected `otherwise`".to_owned());
        }
        self.expect(':')?;
        self.target(values)
    }

    fn term(&mut self, values: &mut Values) -> P<Term> {
        let w = self.word()?;
        match w.as_str() {
            "jump" => Ok(Term::Jump(self.target(values)?)),
            "br" => {
                let c = self.value()?;
                let cond = values.id(c);
                self.expect(',')?;
                let then = self.target(values)?;
                self.expect(',')?;
                let otherwise = self.target(values)?;
                Ok(Term::Br {
                    cond,
                    then,
                    otherwise,
                })
            }
            "switch.outcome" => self.switch(SwitchKind::Outcome, values),
            "switch.result" => self.switch(SwitchKind::Result, values),
            "switch.enum" => self.switch(SwitchKind::Enum, values),
            "switch.list" => self.switch(SwitchKind::List, values),
            "return" => {
                if self.eat('(') {
                    self.expect(')')?;
                    return Ok(Term::Return(None));
                }
                let v = self.value()?;
                Ok(Term::Return(Some(values.id(v))))
            }
            "unreachable" => Ok(Term::Unreachable),
            other => Err(format!("expected a terminator, found `{other}`")),
        }
    }

    fn function(&mut self, kind: FnKind) -> P<Function> {
        let name = self.fun()?;
        let mut values = Values::default();
        self.expect('(')?;
        let params = self.comma_list(')', |p| p.typed_value(&mut values))?;
        if self.next() != Some(Tok::Arrow) {
            return Err("expected `->`".to_owned());
        }
        let ret = self.ty(0)?;
        let deadline = if self.eat_word("within") {
            Some(self.word()?)
        } else {
            None
        };
        let wcet_ms = if self.eat_word("wcet") {
            Some(Self::ms(&self.word()?)?)
        } else {
            None
        };
        let mut effects = BTreeSet::new();
        if !self.eat_word("effects") {
            return Err("expected `effects`".to_owned());
        }
        self.expect('{')?;
        for e in self.comma_list('}', |p| {
            let w = p.word()?;
            if p.eat('(') {
                let inner = p.word()?;
                p.expect(')')?;
                Ok(format!("{w}({inner})"))
            } else {
                Ok(w)
            }
        })? {
            effects.insert(e);
        }
        let durable = self.eat_word("durable");
        let audit = self.eat_word("audit");
        self.expect('{')?;
        let mut blocks = Vec::new();
        while !self.eat('}') {
            if self.peek().is_none() {
                return Err("expected `}`".to_owned());
            }
            let index = blocks.len();
            let block = self.block(index, &mut values, &params)?;
            blocks.push(block);
        }
        Ok(Function {
            kind,
            name,
            params,
            ret,
            deadline,
            wcet_ms,
            effects,
            durable,
            audit,
            values: values.data,
            blocks,
        })
    }

    /// `bbN:` or `bbN(params):`, then the block. The entry takes the function's parameters.
    fn block(&mut self, index: usize, values: &mut Values, entry: &[ValueId]) -> P<Block> {
        let label = self.word()?;
        if label != format!("bb{index}") {
            return Err(format!("expected block bb{index}, found `{label}`"));
        }
        let params = if index == 0 {
            entry.to_vec()
        } else if self.eat('(') {
            self.comma_list(')', |p| p.typed_value(values))?
        } else {
            Vec::new()
        };
        self.expect(':')?;
        let mut insts = Vec::new();
        loop {
            match self.peek() {
                Some(Tok::Word(w)) if is_terminator(w) => break,
                None => return Err("a block has no terminator".to_owned()),
                _ => insts.push(self.inst(values)?),
            }
        }
        let term = self.term(values)?;
        Ok(Block {
            params,
            insts,
            term,
        })
    }

    fn module(&mut self) -> P<Module> {
        if !self.eat_word("module") {
            return Err("expected `module`".to_owned());
        }
        let mut m = Module {
            name: self.word()?,
            ..Module::default()
        };
        while let Some(t) = self.next() {
            let Tok::Word(head) = t else {
                return Err(format!("expected an item, found {t:?}"));
            };
            match head.as_str() {
                "type" => m.types.push(self.type_decl()?),
                "rail" => {
                    let name = self.word()?;
                    self.expect(':')?;
                    let adapter = self.word()?;
                    let timeout_ms = if self.eat_word("timeout") {
                        Some(Self::ms(&self.word()?)?)
                    } else {
                        None
                    };
                    m.rails.push(RailDecl {
                        name,
                        adapter,
                        timeout_ms,
                    });
                }
                "extern" => {
                    let name = self.fun()?;
                    self.expect('(')?;
                    let params = self.comma_list(')', |p| p.ty(0))?;
                    if self.next() != Some(Tok::Arrow) {
                        return Err("expected `->`".to_owned());
                    }
                    let ret = self.ty(0)?;
                    let durable = self.eat_word("durable");
                    m.externs.push(Extern {
                        name,
                        params,
                        ret,
                        durable,
                    });
                }
                "defer" => m.defers.push(self.defer_decl()?),
                "session" => m.sessions.push(self.session_decl()?),
                "flow" => m.functions.push(self.function(FnKind::Flow)?),
                "fn" => m.functions.push(self.function(FnKind::Fn)?),
                "arm" => m.functions.push(self.function(FnKind::Arm)?),
                "closure" => m.functions.push(self.function(FnKind::Closure)?),
                "test" => m.functions.push(self.function(FnKind::Test)?),
                other => return Err(format!("unknown item `{other}`")),
            }
        }
        Ok(m)
    }

    /// `session @Name within 180000ms chars 182 { step … }` (ADR-0052).
    fn session_decl(&mut self) -> P<Session> {
        let name = self.fun()?;
        if !self.eat_word("within") {
            return Err("expected `within`".to_owned());
        }
        let budget_ms = Self::ms(&self.word()?)?;
        if !self.eat_word("chars") {
            return Err("expected `chars`".to_owned());
        }
        let chars = self
            .word()?
            .parse()
            .map_err(|_| "expected a number of chars".to_owned())?;
        self.expect('{')?;
        let mut steps = Vec::new();
        while !self.eat('}') {
            if !self.eat_word("step") {
                return Err(format!("expected `step` or `}}`, found {:?}", self.peek()));
            }
            let step = self.word()?;
            if !self.eat_word("within") {
                return Err("expected `within`".to_owned());
            }
            let within_ms = Self::ms(&self.word()?)?;
            let input = if self.eat_word("input") {
                Some(self.ty(0)?)
            } else {
                None
            };
            let call = |p: &mut Self, what: &str| -> P<Option<StepCall>> {
                if !p.eat_word(what) {
                    return Ok(None);
                }
                p.expect('=')?;
                let fun = p.fun()?;
                p.expect('(')?;
                let args = p.comma_list(')', Self::word)?;
                Ok(Some(StepCall { fun, args }))
            };
            let screen = call(self, "screen")?;
            let body = call(self, "body")?;
            steps.push(SessionStep {
                name: step,
                within_ms,
                input,
                screen,
                body,
            });
        }
        Ok(Session {
            name,
            budget_ms,
            chars,
            steps,
        })
    }

    fn defer_decl(&mut self) -> P<Defer> {
        let id = match self.next() {
            Some(Tok::Id(n)) => number(n)?,
            other => return Err(format!("expected `#n`, found {other:?}")),
        };
        self.expect('(')?;
        let captured = self.comma_list(')', |p| p.ty(0))?;
        let arm = |p: &mut Self, name: &str| -> P<String> {
            if !p.eat_word(name) {
                return Err(format!("expected `{name}`"));
            }
            p.expect('=')?;
            p.fun()
        };
        let committed = arm(self, "committed")?;
        self.expect(',')?;
        let aborted = arm(self, "aborted")?;
        self.expect(',')?;
        let timeout = arm(self, "timeout")?;
        Ok(Defer {
            id,
            captured,
            committed,
            aborted,
            timeout,
        })
    }
}

fn is_terminator(w: &str) -> bool {
    matches!(
        w,
        "jump"
            | "br"
            | "switch.outcome"
            | "switch.result"
            | "switch.enum"
            | "switch.list"
            | "return"
            | "unreachable"
    )
}

/// Parses a `.kir` module. Only a syntax error fails: a parsed module may still be invalid.
pub fn parse(src: &str) -> Result<Module, String> {
    let toks = tokens(src)?;
    Parser { toks, pos: 0 }.module()
}

/// Parses a type, as `nolos_typeck::type_text` prints it.
pub(crate) fn parse_ty(src: &str) -> Result<Ty, String> {
    let toks = tokens(src)?;
    let mut p = Parser { toks, pos: 0 };
    let ty = p.ty(0)?;
    match p.peek() {
        None => Ok(ty),
        Some(t) => Err(format!("unexpected {t:?} after a type")),
    }
}
