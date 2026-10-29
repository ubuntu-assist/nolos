//! S-expression printer snapshots for hand-built ASTs (the parser does not exist yet).

#![allow(clippy::unwrap_used)]

use nolos_span::{FileId, SourceMap, Span};
use nolos_syntax::ast::*;
use nolos_syntax::{print, print_with_spans};

/// Builds AST nodes with distinct, increasing dummy spans.
struct B {
    m: Module,
    file: FileId,
    next: u32,
}

impl B {
    fn new() -> Self {
        let mut map = SourceMap::new();
        let file = map.add("t.nolos", "").unwrap();
        Self {
            m: Module::new(Span::new(file, 0, 0)),
            file,
            next: 0,
        }
    }
    fn sp(&mut self) -> Span {
        self.next += 1;
        Span::new(self.file, self.next, self.next + 1)
    }
    fn name(&mut self, text: &str) -> Name {
        let span = self.sp();
        self.m.name(text, span)
    }
    fn path(&mut self, text: &str) -> Path {
        let segments = text.split("::").map(|s| self.name(s)).collect();
        Path {
            segments,
            span: self.sp(),
        }
    }
    fn lit(&mut self, kind: LitKind, text: &str) -> ScalarLit {
        let text = self.m.symbols.intern(text);
        ScalarLit {
            kind,
            text,
            span: self.sp(),
        }
    }
    fn e(&mut self, kind: ExprKind) -> ExprId {
        let span = self.sp();
        self.m.expr_arena.alloc(Expr { kind, span })
    }
    fn ep(&mut self, path: &str) -> ExprId {
        let path = self.path(path);
        self.e(ExprKind::Path(path))
    }
    fn el(&mut self, kind: LitKind, text: &str) -> ExprId {
        let lit = self.lit(kind, text);
        self.e(ExprKind::Lit(Lit::Scalar(lit)))
    }
    fn arg(&mut self, value: ExprId) -> Arg {
        Arg {
            name: None,
            value,
            span: self.sp(),
        }
    }
    fn named(&mut self, name: &str, value: ExprId) -> Arg {
        let name = Some(self.name(name));
        Arg {
            name,
            value,
            span: self.sp(),
        }
    }
    fn method(&mut self, receiver: &str, method: &str, args: Vec<Arg>) -> ExprId {
        let receiver = self.ep(receiver);
        let method = self.name(method);
        self.e(ExprKind::Method {
            receiver,
            method,
            args,
        })
    }
    fn s(&mut self, kind: StmtKind) -> StmtId {
        let span = self.sp();
        self.m.stmt_arena.alloc(Stmt { kind, span })
    }
    fn p(&mut self, kind: PatternKind) -> PatId {
        let span = self.sp();
        self.m.pat_arena.alloc(Pattern { kind, span })
    }
    fn pbind(&mut self, name: &str) -> PatId {
        let name = self.name(name);
        self.p(PatternKind::Bind(name))
    }
    fn pvar(&mut self, path: &str, fields: &[&str]) -> PatId {
        let path = self.path(path);
        let fields = if fields.is_empty() {
            None
        } else {
            Some(fields.iter().map(|f| self.pbind(f)).collect())
        };
        self.p(PatternKind::Variant { path, fields })
    }
    fn t(&mut self, kind: TypeExprKind) -> TypeId {
        let span = self.sp();
        self.m.type_arena.alloc(TypeExpr { kind, span })
    }
    fn tpath(&mut self, name: &str) -> TypeId {
        let path = self.path(name);
        self.t(TypeExprKind::Path { path, args: vec![] })
    }
    /// `Amount<XAF, 0>`-style: `head<currency, scale>`.
    fn tgen(&mut self, head: &str, currency: &str, scale: Option<&str>) -> TypeId {
        let path = self.path(head);
        let mut args = vec![TypeArg::Type(self.tpath(currency))];
        if let Some(scale) = scale {
            args.push(TypeArg::Lit(self.lit(LitKind::Int, scale)));
        }
        self.t(TypeExprKind::Path { path, args })
    }
    fn block(&mut self, stmts: Vec<StmtId>, tail: Option<ExprId>) -> BlockId {
        let span = self.sp();
        self.m.block_arena.alloc(Block { stmts, tail, span })
    }
    fn arm(&mut self, pat: PatId, body: ExprId) -> Arm {
        Arm {
            pat,
            body,
            span: self.sp(),
        }
    }
    fn param(&mut self, name: &str, ty: TypeId) -> Param {
        let name = self.name(name);
        Param {
            name,
            ty,
            span: self.sp(),
        }
    }
    fn item(&mut self, kind: ItemKind, annotations: Vec<Annotation>, doc: bool) -> ItemId {
        let doc = doc.then(|| self.sp());
        let span = self.sp();
        let id = self.m.item_arena.alloc(Item {
            kind,
            annotations,
            doc,
            span,
        });
        self.m.items.push(id);
        id
    }
    /// `hold.post(r)`-style method call with one positional argument.
    fn call1(&mut self, receiver: &str, method: &str, arg: &str) -> ExprId {
        let a = self.ep(arg);
        let a = self.arg(a);
        self.method(receiver, method, vec![a])
    }
}

/// `examples/p2p.nolos`, as the parser should build it.
///
/// The `Unknown` arm's body is a block holding the `defer` statement: `docs/02-grammar.md`
/// makes `defer` a statement, but the example writes it as an arm body. The parser milestone
/// must settle this (see the M2 open questions).
#[test]
fn p2p_example() {
    let mut b = B::new();
    let path = b.path("rails::mojaloop");
    b.item(ItemKind::Import { path, alias: None }, vec![], false);

    let name = b.name("Switch");
    let adapter = b.path("Mojaloop_FSPIOP_v1_1");
    let opt_name = b.name("idempotency");
    let replay = b.name("replay");
    let span = b.sp();
    let options = vec![RailOpt {
        name: opt_name,
        value: RailVal::Idents(vec![replay]),
        span,
    }];
    b.item(
        ItemKind::Rail {
            name,
            adapter,
            options,
        },
        vec![],
        false,
    );

    // let hold = from.reserve(amt, expires = 120s)
    let amt = b.ep("amt");
    let amt = b.arg(amt);
    let expires = b.el(LitKind::Duration, "120s");
    let expires = b.named("expires", expires);
    let reserve = b.method("from", "reserve", vec![amt, expires]);
    let hold = b.pbind("hold");
    let let_hold = b.s(StmtKind::Let {
        pat: hold,
        ty: None,
        init: reserve,
    });

    // match Switch::transfer(hold, to, key) { … }
    let callee = b.ep("Switch::transfer");
    let args = ["hold", "to", "key"].map(|a| {
        let e = b.ep(a);
        b.arg(e)
    });
    let scrutinee = b.e(ExprKind::Call {
        callee,
        args: args.to_vec(),
    });

    let committed = b.pvar("Committed", &["r"]);
    let post = b.call1("hold", "post", "r");
    let arm1 = b.arm(committed, post);
    let aborted = b.pvar("Aborted", &["why"]);
    let void = b.call1("hold", "void", "why");
    let arm2 = b.arm(aborted, void);

    // Unknown(p) => defer reconcile(p, every = 30s, until = hold.expiry) { … }
    let probe = b.ep("p");
    let every = b.el(LitKind::Duration, "30s");
    let every = b.named("every", every);
    let hold_e = b.ep("hold");
    let expiry = b.name("expiry");
    let until = b.e(ExprKind::Field {
        base: hold_e,
        field: expiry,
    });
    let until = b.named("until", until);
    let d1 = b.pvar("Committed", &["r"]);
    let d1b = b.call1("hold", "post", "r");
    let d2 = b.pvar("Aborted", &["r"]);
    let d2b = b.call1("hold", "void", "r");
    let d3 = b.pvar("Timeout", &[]);
    let hold_e = b.ep("hold");
    let d3b = b.e(ExprKind::Escalate(hold_e));
    let arms = vec![b.arm(d1, d1b), b.arm(d2, d2b), b.arm(d3, d3b)];
    let defer = b.s(StmtKind::Defer {
        probe,
        args: vec![every, until],
        arms,
    });
    let defer_block = b.block(vec![defer], None);
    let defer_block = b.e(ExprKind::Block(defer_block));
    let unknown = b.pvar("Unknown", &["p"]);
    let arm3 = b.arm(unknown, defer_block);

    let m = b.e(ExprKind::Match {
        scrutinee,
        arms: vec![arm1, arm2, arm3],
    });
    let body = b.block(vec![let_hold], Some(m));

    let wallet = b.tpath("Wallet");
    let msisdn = b.tpath("Msisdn");
    let amount = b.tgen("Amount", "XAF", Some("0"));
    let key = b.tpath("IdemKey");
    let params = vec![
        b.param("from", wallet),
        b.param("to", msisdn),
        b.param("amt", amount),
        b.param("key", key),
    ];
    let name = b.name("p2p");
    let flow = Callable {
        name,
        params,
        ret: None,
        within: None,
        body,
    };
    b.item(ItemKind::Flow(flow), vec![], true);

    insta::assert_snapshot!(print(&b.m));
}

/// Every item, statement, expression, pattern and type form, and every `Error` variant.
#[test]
fn every_node_kind() {
    let mut b = B::new();

    // import fx::rates as rates
    let path = b.path("fx::rates");
    let alias = Some(b.name("rates"));
    b.item(ItemKind::Import { path, alias }, vec![], false);

    // type Employee<T> = { @copy id: String, @max_len(20) tags: [T], pair: (Int, Bool) }
    let name = b.name("Employee");
    let generics = vec![b.name("T")];
    let copy = b.name("copy");
    let copy = Annotation {
        name: copy,
        args: vec![],
        span: b.sp(),
    };
    let max_len = b.name("max_len");
    let twenty = b.lit(LitKind::Int, "20");
    let max_len = Annotation {
        name: max_len,
        args: vec![AnnoArg::Lit(Lit::Scalar(twenty))],
        span: b.sp(),
    };
    let string = b.tpath("String");
    let t = b.tpath("T");
    let tags = b.t(TypeExprKind::List(t));
    let int = b.tpath("Int");
    let boolean = b.tpath("Bool");
    let pair = b.t(TypeExprKind::Tuple(vec![int, boolean]));
    let fields = vec![
        Field {
            annotations: vec![copy],
            name: b.name("id"),
            ty: string,
            span: b.sp(),
        },
        Field {
            annotations: vec![max_len],
            name: b.name("tags"),
            ty: tags,
            span: b.sp(),
        },
        Field {
            annotations: vec![],
            name: b.name("pair"),
            ty: pair,
            span: b.sp(),
        },
    ];
    b.item(
        ItemKind::Type {
            name,
            generics,
            body: TypeBody::Record(fields),
        },
        vec![],
        false,
    );

    // type Status = Pending | Done(Receipt)
    let name = b.name("Status");
    let receipt = b.tpath("Receipt");
    let variants = vec![
        Variant {
            name: b.name("Pending"),
            fields: vec![],
            span: b.sp(),
        },
        Variant {
            name: b.name("Done"),
            fields: vec![receipt],
            span: b.sp(),
        },
    ];
    b.item(
        ItemKind::Type {
            name,
            generics: vec![],
            body: TypeBody::Enum(variants),
        },
        vec![],
        false,
    );

    // rail MTN : GsmaMM_v1_2 { async = callback | poll, timeout = 3s }
    let name = b.name("MTN");
    let adapter = b.path("GsmaMM_v1_2");
    let callback = b.name("callback");
    let poll = b.name("poll");
    let timeout = b.lit(LitKind::Duration, "3s");
    let options = vec![
        RailOpt {
            name: b.name("async"),
            value: RailVal::Idents(vec![callback, poll]),
            span: b.sp(),
        },
        RailOpt {
            name: b.name("timeout"),
            value: RailVal::Lit(timeout),
            span: b.sp(),
        },
    ];
    b.item(
        ItemKind::Rail {
            name,
            adapter,
            options,
        },
        vec![],
        false,
    );

    // session ussd Pay(180s, 182 chars) { step ask within 20s -> Pin; step go within 4s { pay() } }
    let channel = b.name("ussd");
    let name = b.name("Pay");
    let budget = b.lit(LitKind::Duration, "180s");
    let screen = b.lit(LitKind::Size, "182 chars");
    let pin = b.tpath("Pin");
    let callee = b.ep("pay");
    let call = b.e(ExprKind::Call {
        callee,
        args: vec![],
    });
    let go_body = b.block(vec![], Some(call));
    let steps = vec![
        Step {
            name: b.name("ask"),
            within: b.lit(LitKind::Duration, "20s"),
            ret: Some(pin),
            body: None,
            span: b.sp(),
        },
        Step {
            name: b.name("go"),
            within: b.lit(LitKind::Duration, "4s"),
            ret: None,
            body: Some(go_body),
            span: b.sp(),
        },
    ];
    b.item(
        ItemKind::Session {
            channel,
            name,
            budget,
            screen,
            steps,
        },
        vec![],
        false,
    );

    // tariff fee: Amount<XAF,0> -> Amount<XAF,0> { 0 XAF ..= 5000 XAF => 100 XAF; 5001 XAF .. => 1.5% round up }
    let name = b.name("fee");
    let input = b.tgen("Amount", "XAF", Some("0"));
    let output = b.tgen("Amount", "XAF", Some("0"));
    let rows = vec![
        TariffRow {
            lo: b.lit(LitKind::Money, "0 XAF"),
            hi: Some(b.lit(LitKind::Money, "5000 XAF")),
            inclusive: true,
            value: TariffVal::Money(b.lit(LitKind::Money, "100 XAF")),
            span: b.sp(),
        },
        TariffRow {
            lo: b.lit(LitKind::Money, "5001 XAF"),
            hi: None,
            inclusive: false,
            value: TariffVal::Percent {
                pct: b.lit(LitKind::Percent, "1.5%"),
                round: b.name("up"),
            },
            span: b.sp(),
        },
    ];
    b.item(
        ItemKind::Tariff {
            name,
            input,
            output,
            rows,
        },
        vec![],
        false,
    );

    // @audit(off, "batch job") flow run(xs: [Int]) -> Outcome<()> within 4s { … }
    let audit = b.name("audit");
    let off = b.name("off");
    let reason = b.name("batch job").symbol;
    let reason = Lit::Str(vec![StrPart::Text {
        text: reason,
        span: b.sp(),
    }]);
    let audit = Annotation {
        name: audit,
        args: vec![AnnoArg::Ident(off), AnnoArg::Lit(reason)],
        span: b.sp(),
    };

    let mut stmts = Vec::new();
    // let (a, _): (Int, Int) = (1 + 2 * 3, -x)
    let pa = b.pbind("a");
    let pw = b.p(PatternKind::Wild);
    let pat = b.p(PatternKind::Tuple(vec![pa, pw]));
    let i1 = b.tpath("Int");
    let i2 = b.tpath("Int");
    let ty = Some(b.t(TypeExprKind::Tuple(vec![i1, i2])));
    let one = b.el(LitKind::Int, "1");
    let two = b.el(LitKind::Int, "2");
    let three = b.el(LitKind::Int, "3");
    let mul = b.e(ExprKind::Binary {
        op: BinOp::Mul,
        lhs: two,
        rhs: three,
    });
    let add = b.e(ExprKind::Binary {
        op: BinOp::Add,
        lhs: one,
        rhs: mul,
    });
    let x = b.ep("x");
    let neg = b.e(ExprKind::Unary {
        op: UnOp::Neg,
        operand: x,
    });
    let init = b.e(ExprKind::Tuple(vec![add, neg]));
    stmts.push(b.s(StmtKind::Let { pat, ty, init }));
    // let q = fx::quote(USD)?
    let callee = b.ep("fx::quote");
    let usd = b.ep("USD");
    let usd = b.arg(usd);
    let call = b.e(ExprKind::Call {
        callee,
        args: vec![usd],
    });
    let init = b.e(ExprKind::Try(call));
    let pat = b.pbind("q");
    stmts.push(b.s(StmtKind::Let {
        pat,
        ty: None,
        init,
    }));
    // for e in xs.map(e -> e.salary) { sms(+237670000000, "Paid {amt} \{ok\}") }
    let pat = b.pbind("e");
    let e = b.ep("e");
    let salary = b.name("salary");
    let field = b.e(ExprKind::Field {
        base: e,
        field: salary,
    });
    let param = b.name("e");
    let lambda = b.e(ExprKind::Lambda { param, body: field });
    let lambda = b.arg(lambda);
    let iter = b.method("xs", "map", vec![lambda]);
    let callee = b.ep("sms");
    let to = b.el(LitKind::Msisdn, "+237670000000");
    let to = b.arg(to);
    let amt = b.ep("amt");
    let paid = b.name("Paid ").symbol;
    let ok = b.name(" {ok}").symbol;
    let text = Lit::Str(vec![
        StrPart::Text {
            text: paid,
            span: b.sp(),
        },
        StrPart::Interp(amt),
        StrPart::Text {
            text: ok,
            span: b.sp(),
        },
    ]);
    let text = b.e(ExprKind::Lit(text));
    let text = b.arg(text);
    let sms = b.e(ExprKind::Call {
        callee,
        args: vec![to, text],
    });
    let body = b.block(vec![], Some(sms));
    stmts.push(b.s(StmtKind::For { pat, iter, body }));
    // if !done && n >= 0 { [] } else if true { escalate(h) } else { return }
    let done = b.ep("done");
    let not = b.e(ExprKind::Unary {
        op: UnOp::Not,
        operand: done,
    });
    let n = b.ep("n");
    let zero = b.el(LitKind::Int, "0");
    let ge = b.e(ExprKind::Binary {
        op: BinOp::Ge,
        lhs: n,
        rhs: zero,
    });
    let cond = b.e(ExprKind::Binary {
        op: BinOp::And,
        lhs: not,
        rhs: ge,
    });
    let empty = b.e(ExprKind::List(vec![]));
    let then = b.block(vec![], Some(empty));
    let yes = b.el(LitKind::Bool, "true");
    let h = b.ep("h");
    let esc = b.e(ExprKind::Escalate(h));
    let then2 = b.block(vec![], Some(esc));
    let ret = b.s(StmtKind::Return(None));
    let else2 = b.block(vec![ret], None);
    let else2 = b.e(ExprKind::Block(else2));
    let inner_if = b.e(ExprKind::If {
        cond: yes,
        then: then2,
        otherwise: Some(else2),
    });
    let outer_if = b.e(ExprKind::If {
        cond,
        then,
        otherwise: Some(inner_if),
    });
    stmts.push(b.s(StmtKind::Expr(outer_if)));
    // match s { Status::Done(r) => r, _ => (error) }
    let s = b.ep("s");
    let done_pat = b.pvar("Status::Done", &["r"]);
    let r = b.ep("r");
    let wild = b.p(PatternKind::Wild);
    let bad = b.e(ExprKind::Error);
    let arm1 = b.arm(done_pat, r);
    let arm2 = b.arm(wild, bad);
    let m = b.e(ExprKind::Match {
        scrutinee: s,
        arms: vec![arm1, arm2],
    });
    stmts.push(b.s(StmtKind::Expr(m)));
    // Error statement, and `let (error): (error) = 5000 XAF`
    stmts.push(b.s(StmtKind::Error));
    let pat = b.p(PatternKind::Error);
    let ty = Some(b.t(TypeExprKind::Error));
    let init = b.el(LitKind::Money, "5000 XAF");
    stmts.push(b.s(StmtKind::Let { pat, ty, init }));
    let ret_value = b.e(ExprKind::Tuple(vec![]));
    let ret_value = Some(ret_value);
    stmts.push(b.s(StmtKind::Return(ret_value)));

    let body = b.block(stmts, None);
    let int = b.tpath("Int");
    let xs = b.t(TypeExprKind::List(int));
    let params = vec![b.param("xs", xs)];
    let unit = b.t(TypeExprKind::Tuple(vec![]));
    let outcome = b.path("Outcome");
    let ret = Some(b.t(TypeExprKind::Path {
        path: outcome,
        args: vec![TypeArg::Type(unit)],
    }));
    let within = Some(b.lit(LitKind::Duration, "4s"));
    let name = b.name("run");
    b.item(
        ItemKind::Flow(Callable {
            name,
            params,
            ret,
            within,
            body,
        }),
        vec![audit],
        false,
    );

    // fn helper() -> Bool { false }
    let no = b.el(LitKind::Bool, "false");
    let body = b.block(vec![], Some(no));
    let ret = Some(b.tpath("Bool"));
    let name = b.name("helper");
    b.item(
        ItemKind::Fn(Callable {
            name,
            params: vec![],
            ret,
            within: None,
            body,
        }),
        vec![],
        false,
    );

    b.item(ItemKind::Error, vec![], false);

    insta::assert_snapshot!(print(&b.m));
}

/// `fn f() { x }` with real offsets, printed with spans.
#[test]
fn spans_are_printed_on_request() {
    let src = "fn f() { x }";
    let mut map = SourceMap::new();
    let file = map.add("t.nolos", src).unwrap();
    let sp = |start, end| Span::new(file, start, end);
    let mut m = Module::new(sp(0, 12));
    let x = m.name("x", sp(9, 10));
    let x_path = Path {
        segments: vec![x],
        span: sp(9, 10),
    };
    let x = m.expr_arena.alloc(Expr {
        kind: ExprKind::Path(x_path),
        span: sp(9, 10),
    });
    let body = m.block_arena.alloc(Block {
        stmts: vec![],
        tail: Some(x),
        span: sp(7, 12),
    });
    let name = m.name("f", sp(3, 4));
    let kind = ItemKind::Fn(Callable {
        name,
        params: vec![],
        ret: None,
        within: None,
        body,
    });
    let item = m.item_arena.alloc(Item {
        kind,
        annotations: vec![],
        doc: None,
        span: sp(0, 12),
    });
    m.items.push(item);

    assert_eq!(
        print_with_spans(&m),
        "(module @0..12 (fn @0..12 f@3..4 (params) (block @7..12 (tail x@9..10))))\n"
    );
    assert_eq!(print(&m), "(module (fn f (params) (block (tail x))))\n");
}
