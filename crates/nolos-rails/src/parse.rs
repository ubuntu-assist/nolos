//! The adapter dialect's parser (`02` §7.2): tokens to a spanned syntax tree. A syntax error
//! stops the parse (N0913); the loader then checks the tree.

use nolos_diagnostics::Diagnostic;
use nolos_span::Span;

use crate::lex::{malformed, Tok, Token};
use crate::model::{Method, Variant};

/// A name and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Spanned<T> {
    pub(crate) v: T,
    pub(crate) span: Span,
}

/// `adapter Name { … }`.
#[derive(Debug)]
pub(crate) struct RawFile {
    pub(crate) name: Spanned<String>,
    pub(crate) settings: Vec<RawSetting>,
    pub(crate) ops: Vec<RawOp>,
}

/// `name = value`.
#[derive(Debug)]
pub(crate) struct RawSetting {
    pub(crate) name: Spanned<String>,
    pub(crate) value: Spanned<SettingV>,
}

/// A setting's value.
#[derive(Debug)]
pub(crate) enum SettingV {
    Idents(Vec<String>),
    Duration(u64),
    Int(u64),
    Str(String),
    Bool(bool),
    /// `scheme(name = "value", …)` (ADR-0068).
    Call(String, Vec<(Spanned<String>, String)>),
    /// `undecided(<value>)`: a provisional value (ADR-0072 decision 2).
    Undecided(Box<SettingV>),
}

/// Where a `callback` mapping reads from.
#[derive(Debug)]
pub(crate) enum CbSource {
    Path(Vec<String>),
    Header(String),
}

/// `op name(params) -> Outcome<h> clauses`.
#[derive(Debug)]
pub(crate) struct RawOp {
    pub(crate) name: Spanned<String>,
    pub(crate) params: Vec<RawParam>,
    /// The name inside `Outcome<…>`.
    pub(crate) ret: Spanned<String>,
    pub(crate) clauses: Vec<Spanned<RawClause>>,
}

/// `name: Ty<args>`.
#[derive(Debug)]
pub(crate) struct RawParam {
    pub(crate) name: Spanned<String>,
    pub(crate) ty: Spanned<String>,
    pub(crate) args: Vec<String>,
}

/// Which endpoint clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndpointKind {
    Http,
    Status,
    Lookup,
}

impl EndpointKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            EndpointKind::Http => "http",
            EndpointKind::Status => "status",
            EndpointKind::Lookup => "lookup",
        }
    }
}

/// One clause of an operation.
#[derive(Debug)]
pub(crate) enum RawClause {
    Custody(Spanned<String>),
    Endpoint(EndpointKind, Method, Spanned<String>),
    Request(RawJson),
    Response(Vec<(Spanned<String>, Spanned<Vec<String>>)>),
    MapState(Vec<(Spanned<Option<String>>, Variant)>),
    Callback(Vec<(Spanned<String>, Spanned<CbSource>)>),
}

impl RawClause {
    /// The clause's keyword, for duplicate checks.
    pub(crate) fn keyword(&self) -> &'static str {
        match self {
            RawClause::Custody(_) => "custody",
            RawClause::Endpoint(k, ..) => k.name(),
            RawClause::Request(_) => "request",
            RawClause::Response(_) => "response",
            RawClause::MapState(_) => "map_state",
            RawClause::Callback(_) => "callback",
        }
    }
}

/// A request template value.
#[derive(Debug)]
pub(crate) enum RawJson {
    Object(Vec<(String, RawJson)>),
    Array(Vec<RawJson>),
    Str(String),
    Int(u64),
    Bool(bool),
    Null,
    Ref(Spanned<Vec<String>>),
}

struct Parser<'t> {
    toks: &'t [Token],
    pos: usize,
}

type R<T> = Result<T, Box<Diagnostic>>;

/// Parses a whole adapter file.
pub(crate) fn parse(toks: &[Token]) -> R<RawFile> {
    let mut p = Parser { toks, pos: 0 };
    p.keyword("adapter")?;
    let name = p.ident("the adapter's name")?;
    p.punct('{')?;
    let mut settings = Vec::new();
    let mut ops = Vec::new();
    loop {
        match &p.peek().tok {
            Tok::Punct('}') => {
                p.pos += 1;
                break;
            }
            Tok::Ident(k) if k == "op" => {
                p.pos += 1;
                ops.push(p.op()?);
            }
            Tok::Ident(_) => settings.push(p.setting()?),
            _ => return Err(p.unexpected("a setting, `op` or `}`")),
        }
    }
    if p.peek().tok != Tok::Eof {
        return Err(p.unexpected("the end of the file: a file holds one adapter"));
    }
    Ok(RawFile {
        name,
        settings,
        ops,
    })
}

impl Parser<'_> {
    fn peek(&self) -> &Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn next(&mut self) -> Token {
        let t = self.peek().clone();
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn unexpected(&self, wanted: &str) -> Box<Diagnostic> {
        let t = self.peek();
        malformed(
            t.span,
            format!("expected {wanted}, found {}", t.tok.describe()),
            "unexpected here",
        )
    }

    fn at_punct(&self, c: char) -> bool {
        self.peek().tok == Tok::Punct(c)
    }

    fn punct(&mut self, c: char) -> R<Span> {
        if self.at_punct(c) {
            Ok(self.next().span)
        } else {
            Err(self.unexpected(&format!("`{c}`")))
        }
    }

    fn keyword(&mut self, k: &str) -> R<Span> {
        match &self.peek().tok {
            Tok::Ident(s) if s == k => Ok(self.next().span),
            _ => Err(self.unexpected(&format!("`{k}`"))),
        }
    }

    fn ident(&mut self, what: &str) -> R<Spanned<String>> {
        match &self.peek().tok {
            Tok::Ident(s) => {
                let v = s.clone();
                let span = self.next().span;
                Ok(Spanned { v, span })
            }
            _ => Err(self.unexpected(what)),
        }
    }

    fn string(&mut self, what: &str) -> R<Spanned<String>> {
        match &self.peek().tok {
            Tok::Str(s) => {
                let v = s.clone();
                let span = self.next().span;
                Ok(Spanned { v, span })
            }
            _ => Err(self.unexpected(what)),
        }
    }

    /// A comma-separated list up to `close`, allowing a trailing comma.
    fn list<T>(&mut self, close: char, mut item: impl FnMut(&mut Self) -> R<T>) -> R<Vec<T>> {
        let mut out = Vec::new();
        loop {
            if self.at_punct(close) {
                self.pos += 1;
                return Ok(out);
            }
            out.push(item(self)?);
            if self.at_punct(',') {
                self.pos += 1;
            } else if !self.at_punct(close) {
                return Err(self.unexpected(&format!("`,` or `{close}`")));
            }
        }
    }

    fn setting(&mut self) -> R<RawSetting> {
        let name = self.ident("a setting")?;
        self.punct('=')?;
        let t = self.next();
        let v = match t.tok {
            Tok::Ident(s) if s == "true" => SettingV::Bool(true),
            Tok::Ident(s) if s == "false" => SettingV::Bool(false),
            Tok::Ident(s) if s == "undecided" && self.at_punct('(') => {
                self.pos += 1;
                let inner = match self.next().tok {
                    Tok::Duration(ms) => SettingV::Duration(ms),
                    Tok::Int(n) => SettingV::Int(n),
                    Tok::Ident(s) if s == "true" => SettingV::Bool(true),
                    Tok::Ident(s) if s == "false" => SettingV::Bool(false),
                    _ => {
                        self.pos -= 1;
                        return Err(self.unexpected("a provisional value"));
                    }
                };
                self.punct(')')?;
                SettingV::Undecided(Box::new(inner))
            }
            Tok::Ident(s) if self.at_punct('(') => {
                self.pos += 1;
                SettingV::Call(
                    s,
                    self.list(')', |p| {
                        let name = p.ident("an argument name")?;
                        p.punct('=')?;
                        Ok((name, p.string("a string")?.v))
                    })?,
                )
            }
            Tok::Ident(s) => {
                let mut names = vec![s];
                while self.at_punct('|') {
                    self.pos += 1;
                    names.push(self.ident("a name after `|`")?.v);
                }
                SettingV::Idents(names)
            }
            Tok::Duration(ms) => SettingV::Duration(ms),
            Tok::Int(n) => SettingV::Int(n),
            Tok::Str(s) => SettingV::Str(s),
            _ => {
                self.pos -= 1;
                return Err(self.unexpected("a setting's value"));
            }
        };
        let end = self.toks[self.pos - 1].span;
        Ok(RawSetting {
            name,
            value: Spanned {
                v,
                span: Span::new(t.span.file, t.span.start, end.end),
            },
        })
    }

    fn op(&mut self) -> R<RawOp> {
        let name = self.ident("the operation's name")?;
        self.punct('(')?;
        let params = self.list(')', Self::param)?;
        if !matches!(self.peek().tok, Tok::Arrow) {
            return Err(self.unexpected("`->`"));
        }
        self.pos += 1;
        self.keyword("Outcome")?;
        self.punct('<')?;
        let ret = self.ident("the hold name in `Outcome<…>`")?;
        self.punct('>')?;
        let mut clauses = Vec::new();
        loop {
            let start = self.peek().span;
            let clause = match &self.peek().tok {
                Tok::Ident(k) if k == "custody" => {
                    self.pos += 1;
                    self.punct('=')?;
                    RawClause::Custody(self.ident("`outbound` or `internal`")?)
                }
                Tok::Ident(k) if matches!(k.as_str(), "http" | "status" | "lookup") => {
                    let kind = match k.as_str() {
                        "http" => EndpointKind::Http,
                        "status" => EndpointKind::Status,
                        _ => EndpointKind::Lookup,
                    };
                    self.pos += 1;
                    let m = self.ident("an HTTP method")?;
                    let method = match m.v.as_str() {
                        "GET" => Method::Get,
                        "POST" => Method::Post,
                        "PUT" => Method::Put,
                        "PATCH" => Method::Patch,
                        _ => {
                            return Err(malformed(
                                m.span,
                                format!("`{}` is not an HTTP method here", m.v),
                                "expected `GET`, `POST`, `PUT` or `PATCH`",
                            ))
                        }
                    };
                    RawClause::Endpoint(kind, method, self.string("the endpoint's path")?)
                }
                Tok::Ident(k) if k == "request" => {
                    self.pos += 1;
                    if !self.at_punct('{') {
                        return Err(self.unexpected("`{`"));
                    }
                    RawClause::Request(self.value()?)
                }
                Tok::Ident(k) if k == "response" => {
                    self.pos += 1;
                    self.punct('{')?;
                    RawClause::Response(self.list('}', Self::mapping)?)
                }
                Tok::Ident(k) if k == "map_state" => {
                    self.pos += 1;
                    self.punct('{')?;
                    RawClause::MapState(self.list('}', Self::state)?)
                }
                Tok::Ident(k) if k == "callback" => {
                    self.pos += 1;
                    self.punct('{')?;
                    RawClause::Callback(self.list('}', Self::cb_mapping)?)
                }
                _ => break,
            };
            let end = self.toks[self.pos - 1].span;
            clauses.push(Spanned {
                v: clause,
                span: Span::new(start.file, start.start, end.end),
            });
        }
        Ok(RawOp {
            name,
            params,
            ret,
            clauses,
        })
    }

    fn param(&mut self) -> R<RawParam> {
        let name = self.ident("a parameter")?;
        self.punct(':')?;
        let ty = self.ident("the parameter's type")?;
        let mut args = Vec::new();
        if self.at_punct('<') {
            self.pos += 1;
            args.push(self.ident("a type argument")?.v);
            while self.at_punct(',') {
                self.pos += 1;
                args.push(self.ident("a type argument")?.v);
            }
            self.punct('>')?;
        }
        Ok(RawParam { name, ty, args })
    }

    fn value(&mut self) -> R<RawJson> {
        let t = self.next();
        Ok(match t.tok {
            Tok::Punct('{') => RawJson::Object(self.list('}', |p| {
                let key = match p.next() {
                    Token {
                        tok: Tok::Ident(s) | Tok::Str(s),
                        ..
                    } => s,
                    _ => {
                        p.pos -= 1;
                        return Err(p.unexpected("a member name"));
                    }
                };
                p.punct(':')?;
                Ok((key, p.value()?))
            })?),
            Tok::Punct('[') => RawJson::Array(self.list(']', Self::value)?),
            Tok::Str(s) => RawJson::Str(s),
            Tok::Int(n) => RawJson::Int(n),
            Tok::Ident(s) if s == "true" => RawJson::Bool(true),
            Tok::Ident(s) if s == "false" => RawJson::Bool(false),
            Tok::Ident(s) if s == "null" => RawJson::Null,
            Tok::Ident(s) => {
                let mut parts = vec![s];
                let mut end = t.span.end;
                while self.at_punct('.') {
                    self.pos += 1;
                    let f = self.ident("a field name after `.`")?;
                    end = f.span.end;
                    parts.push(f.v);
                }
                RawJson::Ref(Spanned {
                    v: parts,
                    span: Span::new(t.span.file, t.span.start, end),
                })
            }
            _ => {
                self.pos -= 1;
                return Err(self.unexpected("a value"));
            }
        })
    }

    fn mapping(&mut self) -> R<(Spanned<String>, Spanned<Vec<String>>)> {
        let name = self.ident("a response field")?;
        self.punct('=')?;
        let t = self.next();
        let Tok::Path(raw) = &t.tok else {
            self.pos -= 1;
            return Err(self.unexpected("a response path such as `$.status`"));
        };
        let path = dotted(raw).ok_or_else(|| {
            malformed(
                t.span,
                format!("`{raw}` is not a dotted path"),
                "paths are `$.a.b`: no filters, indexes, wildcards or expressions",
            )
        })?;
        Ok((
            name,
            Spanned {
                v: path,
                span: t.span,
            },
        ))
    }

    /// `name = $.path` or `name = header("X-Name")`, in a `callback` clause (ADR-0068).
    fn cb_mapping(&mut self) -> R<(Spanned<String>, Spanned<CbSource>)> {
        let name = self.ident("a callback field")?;
        self.punct('=')?;
        if matches!(&self.peek().tok, Tok::Ident(h) if h == "header") {
            let start = self.next().span;
            self.punct('(')?;
            let h = self.string("a header name")?;
            let end = self.punct(')')?;
            return Ok((
                name,
                Spanned {
                    v: CbSource::Header(h.v),
                    span: Span::new(start.file, start.start, end.end),
                },
            ));
        }
        let (_, path) = self.path_value()?;
        Ok((
            name,
            Spanned {
                v: CbSource::Path(path.v),
                span: path.span,
            },
        ))
    }

    /// A response path such as `$.status`, checked to be dotted.
    fn path_value(&mut self) -> R<((), Spanned<Vec<String>>)> {
        let t = self.next();
        let Tok::Path(raw) = &t.tok else {
            self.pos -= 1;
            return Err(self.unexpected("a path such as `$.status`"));
        };
        let path = dotted(raw).ok_or_else(|| {
            malformed(
                t.span,
                format!("`{raw}` is not a dotted path"),
                "paths are `$.a.b`: no filters, indexes, wildcards or expressions",
            )
        })?;
        Ok((
            (),
            Spanned {
                v: path,
                span: t.span,
            },
        ))
    }

    fn state(&mut self) -> R<(Spanned<Option<String>>, Variant)> {
        let t = self.next();
        let key = match t.tok {
            Tok::Str(s) => Some(s),
            Tok::Ident(s) if s == "_" => None,
            _ => {
                self.pos -= 1;
                return Err(self.unexpected("a rail state (a string) or `_`"));
            }
        };
        if !matches!(self.peek().tok, Tok::FatArrow) {
            return Err(self.unexpected("`=>`"));
        }
        self.pos += 1;
        let v = self.ident("`Committed`, `Aborted` or `Unknown`")?;
        let variant = match v.v.as_str() {
            "Committed" => Variant::Committed,
            "Aborted" => Variant::Aborted,
            "Unknown" => Variant::Unknown,
            _ => {
                return Err(malformed(
                    v.span,
                    format!("`{}` is not an outcome", v.v),
                    "expected `Committed`, `Aborted` or `Unknown`",
                ))
            }
        };
        Ok((
            Spanned {
                v: key,
                span: t.span,
            },
            variant,
        ))
    }
}

/// `$` then `.name` segments; anything else is not a path (ADR-0037 decision 4).
pub(crate) fn dotted(raw: &str) -> Option<Vec<String>> {
    let rest = raw.strip_prefix('$')?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let rest = rest.strip_prefix('.')?;
    rest.split('.')
        .map(|seg| {
            let mut b = seg.bytes();
            let first_ok = b
                .next()
                .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic());
            (first_ok && b.all(|c| c == b'_' || c.is_ascii_alphanumeric())).then(|| seg.to_owned())
        })
        .collect()
}
