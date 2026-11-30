//! Atomic segments (ADR-0043): a durable flow or fn becomes one TypeScript function per segment,
//! and the runtime's dispatcher runs each in one ledger transaction.
//!
//! A segment ends at a **suspension point**: a `checkpoint` followed by its network step
//! (`rail.call`, `probe.status` or `fx.quote`), or a `call` that opens a durable frame. Segment 0
//! starts the function; segment *N* starts right after the network step of checkpoint `#seg_N`,
//! with that checkpoint's live values and the step's results as its parameters. Each segment is
//! built as a synthetic IR function: its entry block is the rest of the block that suspended, and
//! every block of the original function follows it, so the usual structuring applies. A segment
//! function returns a `Step`: its result (`done`), or the step it stops before.

use nolos_ir::{Block, FnKind, Function, Inst, Item, Op, Target, Term, ValueId};

use crate::emit::{fn_ident, json, FnGen};

type R<T> = Result<T, String>;

/// Whether `f` is compiled as segments: a durable flow, fn or `defer` arm (ADR-0043, ADR-0044
/// decision 2).
pub(crate) fn segmented(f: &Function) -> bool {
    f.durable && matches!(f.kind, FnKind::Flow | FnKind::Fn | FnKind::Arm)
}

/// A suspension point, in block `block`.
pub(crate) struct Point {
    /// The segment that starts after it.
    pub(crate) n: u32,
    pub(crate) block: usize,
    /// Where the next segment's code starts in that block.
    pub(crate) resume: usize,
    /// The next segment's parameters: the live values, then the step's results.
    pub(crate) params: Vec<ValueId>,
}

fn seg_number(item: Option<&Item>) -> Option<u32> {
    match item {
        Some(Item::Id(s)) => s.strip_prefix("seg_").and_then(|n| n.parse().ok()),
        _ => None,
    }
}

fn values(item: Option<&Item>) -> Vec<ValueId> {
    match item {
        Some(Item::List(items)) => items
            .iter()
            .filter_map(|i| match i {
                Item::Val(v) => Some(*v),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `inst` at `i` in `insts` suspends, and how.
fn point_at(insts: &[Inst], i: usize, block: usize) -> Option<Point> {
    let inst = &insts[i];
    match inst.op {
        Op::Checkpoint => {
            let next = insts.get(i + 1)?;
            if !matches!(next.op, Op::RailCall | Op::ProbeStatus | Op::FxQuote) {
                return None;
            }
            let mut params = values(inst.get("live"));
            params.extend(next.results.iter().copied());
            Some(Point {
                n: seg_number(inst.items.first())?,
                block,
                resume: i + 2,
                params,
            })
        }
        Op::Call => {
            let n = seg_number(inst.get("frame"))?;
            let mut params = values(inst.get("live"));
            params.extend(inst.results.iter().copied());
            Some(Point {
                n,
                block,
                resume: i + 1,
                params,
            })
        }
        _ => None,
    }
}

/// Every suspension point of `f`, in block order.
pub(crate) fn points(f: &Function) -> Vec<Point> {
    let mut out = Vec::new();
    for (b, block) in f.blocks.iter().enumerate() {
        for i in 0..block.insts.len() {
            if let Some(p) = point_at(&block.insts, i, b) {
                out.push(p);
            }
        }
    }
    out
}

/// Whether instruction `i` of block `b` of `f` suspends.
pub(crate) fn suspends(f: &Function, b: usize, i: usize) -> bool {
    f.blocks
        .get(b)
        .is_some_and(|block| point_at(&block.insts, i, b).is_some())
}

/// The synthetic function of the segment that starts after `p`.
pub(crate) fn after(f: &Function, p: &Point) -> Function {
    let shift = |t: &Target| Target {
        block: t.block + 1,
        args: t.args.clone(),
    };
    let shift_term = |term: &Term| -> Term {
        match term {
            Term::Jump(t) => Term::Jump(shift(t)),
            Term::Br {
                cond,
                then,
                otherwise,
            } => Term::Br {
                cond: *cond,
                then: shift(then),
                otherwise: shift(otherwise),
            },
            Term::Switch {
                kind,
                value,
                arms,
                otherwise,
            } => Term::Switch {
                kind: *kind,
                value: *value,
                arms: arms.iter().map(|(n, t)| (n.clone(), shift(t))).collect(),
                otherwise: otherwise.as_ref().map(shift),
            },
            other => other.clone(),
        }
    };
    let origin = &f.blocks[p.block];
    let entry = Block {
        params: Vec::new(),
        insts: origin.insts[p.resume..].to_vec(),
        term: shift_term(&origin.term),
    };
    let mut blocks = vec![entry];
    blocks.extend(f.blocks.iter().map(|b| Block {
        params: b.params.clone(),
        insts: b.insts.clone(),
        term: shift_term(&b.term),
    }));
    Function {
        kind: FnKind::Fn,
        name: f.name.clone(),
        params: p.params.clone(),
        ret: f.ret.clone(),
        deadline: None,
        wcet_ms: None,
        effects: f.effects.clone(),
        durable: true,
        audit: f.audit,
        values: f.values.clone(),
        blocks,
    }
}

/// The TypeScript name of segment `n` of `name`.
pub(crate) fn segment_name(name: &str, n: u32) -> String {
    format!("{}$s{n}", fn_ident(name))
}

impl FnGen<'_> {
    /// Segment mode, named `name`: a block that suspends has no successors in this function, so
    /// what follows a suspension point is left to the next segment's function.
    pub(crate) fn segment_mode(&mut self, name: String) -> R<()> {
        let f = self.f;
        let succ = f
            .blocks
            .iter()
            .enumerate()
            .map(|(b, block)| {
                if (0..block.insts.len()).any(|i| suspends(f, b, i)) {
                    Vec::new()
                } else {
                    block
                        .term
                        .targets()
                        .iter()
                        .map(|t| t.block as usize)
                        .collect()
                }
            })
            .collect();
        self.cfg = crate::structure::Cfg::new(succ)?;
        self.seg = Some(name);
        Ok(())
    }

    fn list(&mut self, item: Option<&Item>) -> R<String> {
        let mut out = Vec::new();
        if let Some(Item::List(items)) = item {
            for i in items.clone() {
                out.push(self.ex(&i)?);
            }
        }
        Ok(format!("[{}]", out.join(", ")))
    }

    /// The step a segment stops before, at suspension point `insts[i]` (ADR-0043).
    pub(crate) fn suspend(&mut self, insts: &[Inst], i: usize) -> R<()> {
        let inst = &insts[i];
        let n = seg_number(match inst.op {
            Op::Call => inst.get("frame"),
            _ => inst.items.first(),
        })
        .ok_or("a suspension point has no segment")?;
        let live = self.list(inst.get("live"))?;
        if inst.op == Op::Call {
            let Some(Item::Call(name, args)) = inst.items.first() else {
                return Err("call names no function".to_owned());
            };
            let name = name.trim_start_matches('@').to_owned();
            let mut parts = Vec::new();
            for a in args.clone() {
                parts.push(self.ex(&a)?);
            }
            self.line(&format!(
                "return {{ tag: \"call\", next: {n}, live: {live}, fn: {}, args: [{}] }};",
                json(&name),
                parts.join(", ")
            ));
            return Ok(());
        }
        let next = insts.get(i + 1).ok_or("a checkpoint with no step")?;
        match next.op {
            Op::RailCall => {
                let Some(Item::Call(call, args)) = next.items.first() else {
                    return Err("a rail call names no operation".to_owned());
                };
                let (binding, op) = call
                    .rsplit_once("::")
                    .ok_or("a rail call names no binding")?;
                let mut parts = Vec::new();
                for a in args.clone() {
                    parts.push(self.ex(&a)?);
                }
                let key = match next.get("key").or_else(|| inst.get("key")) {
                    Some(k) => self.ex(k)?,
                    None => return Err("a rail call has no key".to_owned()),
                };
                let hold = match inst.get("hold") {
                    Some(h) => self.ex(h)?,
                    None => return Err("a rail call's checkpoint has no hold".to_owned()),
                };
                // Write-ahead (ADR-0024): `Pending` in the same transaction as the checkpoint.
                let hash = format!(
                    "{}({})",
                    self.im.value("requestHash"),
                    self.list(inst.get("request"))?
                );
                self.line(&format!(
                    "await rt.ledger.markPending({hold}, {{ binding: {}, key: {key}, requestHash: {hash} }});",
                    json(binding)
                ));
                self.line(&format!(
                    "return {{ tag: \"rail\", next: {n}, live: {live}, binding: {}, op: {}, args: [{}], key: {key}, hold: {hold} }};",
                    json(binding),
                    json(op),
                    parts.join(", ")
                ));
            }
            Op::ProbeStatus => {
                let probe = match next.items.first() {
                    Some(p) => self.ex(p)?,
                    None => return Err("probe.status has no probe".to_owned()),
                };
                self.line(&format!(
                    "return {{ tag: \"status\", next: {n}, live: {live}, probe: {probe} }};"
                ));
            }
            Op::FxQuote => {
                let from = self.pos(next, 0)?;
                let to = self.pos(next, 1)?;
                let valid = self.duration(next.get("valid"))?;
                let max = match next.get("max") {
                    Some(m) => self.ex(m)?,
                    None => return Err("fx.quote has no max".to_owned()),
                };
                self.line(&format!(
                    "return {{ tag: \"quote\", next: {n}, live: {live}, from: {from}, to: {to}, validMs: {valid}, max: {max} }};"
                ));
            }
            _ => return Err("a checkpoint before no network step".to_owned()),
        }
        Ok(())
    }
}
