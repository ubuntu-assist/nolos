//! Where a MIR local's value is during lowering: one value, or taken apart. A local is split
//! only when something moves out of it, and rebuilt only when something needs it whole.

use nolos_mir::{Local, Place, Projection, UseMode};
use nolos_span::Span;

use std::collections::HashMap;

use crate::region::{Lower, R};
use crate::*;

/// What a value taken apart was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PartKind {
    Tuple,
    Record,
    Variant(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Parts {
    pub(crate) ty: Ty,
    pub(crate) kind: PartKind,
    pub(crate) names: Vec<String>,
    /// `None` once moved out.
    pub(crate) fields: Vec<Option<Slot>>,
}

/// Where a local's value is.
#[derive(Clone, Debug)]
pub(crate) enum Slot {
    Val(ValueId),
    Unit,
    Parts(Parts),
}

pub(crate) type Env = HashMap<Local, Slot>;

/// How a local crosses into a block with several predecessors.
#[derive(Clone, Debug)]
pub(crate) enum Shape {
    /// `()` needs no parameter.
    Unit,
    Whole,
    /// Only a value with moved-out parts stays in parts.
    Parts(Ty, PartKind, Vec<String>, Vec<Option<Shape>>),
}

impl Lower<'_, '_> {
    pub(crate) fn slot_ty(&self, slot: &Slot) -> R<Ty> {
        match slot {
            Slot::Val(v) => self.value_ty(*v),
            Slot::Unit => Ok(Ty::unit()),
            Slot::Parts(p) => Ok(p.ty.clone()),
        }
    }

    /// `slot` as one value, building it if it is in parts.
    pub(crate) fn whole(&mut self, slot: &Slot, span: Span) -> R<ValueId> {
        match slot {
            Slot::Val(v) => Ok(*v),
            Slot::Unit => self.emit_value("unit", Ty::unit(), Op::ConstUnit, Vec::new(), span),
            Slot::Parts(p) => {
                let mut items = Vec::new();
                let op = match &p.kind {
                    PartKind::Tuple => Op::TupleMake,
                    PartKind::Record => {
                        items.push(Item::Word(p.ty.head().unwrap_or("?").to_owned()));
                        Op::RecordMake
                    }
                    PartKind::Variant(name) => {
                        items.push(Item::Word(name.clone()));
                        Op::EnumMake
                    }
                };
                for field in &p.fields {
                    let Some(field) = field else {
                        return Err(format!("`{}` was partly moved", p.ty));
                    };
                    let v = self.whole(field, span)?;
                    items.push(Item::Val(v));
                }
                self.emit_value("made", p.ty.clone(), op, items, span)
            }
        }
    }

    pub(crate) fn item(&mut self, slot: &Slot, span: Span) -> R<Item> {
        match slot {
            Slot::Unit => Ok(Item::Word("()".to_owned())),
            other => Ok(Item::Val(self.whole(other, span)?)),
        }
    }

    /// The type of `field` of a value of type `ty`, at `place`.
    pub(crate) fn field_ty(&mut self, ty: &Ty, field: &str, place: &Place) -> R<Ty> {
        if let Some(fields) = self.cx.module.fields(ty) {
            if let Some((_, t)) = fields.iter().find(|(n, _)| n == field) {
                return Ok(t.clone());
            }
        }
        match self.body.field_tys.get(place) {
            Some(&t) => self.cx.ty(t),
            None => Err(format!("no field `{field}` on `{ty}`")),
        }
    }

    /// Takes `slot` apart in place, if it is one value.
    pub(crate) fn expand(&mut self, slot: &mut Slot, span: Span) -> R<()> {
        let Slot::Val(v) = slot else {
            return Ok(());
        };
        let v = *v;
        let ty = self.value_ty(v)?;
        let fields = self
            .cx
            .module
            .fields(&ty)
            .ok_or_else(|| format!("cannot take `{ty}` apart"))?;
        let (op, kind) = if matches!(ty, Ty::Tuple(_)) {
            (Op::TupleUnpack, PartKind::Tuple)
        } else {
            (Op::RecordUnpack, PartKind::Record)
        };
        let mut results = Vec::new();
        for (n, t) in &fields {
            let hint = if kind == PartKind::Tuple {
                "part".to_owned()
            } else {
                n.clone()
            };
            results.push(self.fresh(&hint, t.clone()));
        }
        self.emit_into(results.clone(), op, vec![Item::Val(v)], Vec::new(), span)?;
        *slot = Slot::Parts(Parts {
            ty,
            kind,
            names: fields.into_iter().map(|(n, _)| n).collect(),
            fields: results.into_iter().map(|r| Some(Slot::Val(r))).collect(),
        });
        Ok(())
    }

    pub(crate) fn field_index(parts: &Parts, step: &Projection) -> R<usize> {
        match step {
            Projection::Field(name) => parts.names.iter().position(|n| n == name),
            Projection::Tuple(i) => Some(*i as usize),
            Projection::Variant(name, i) => {
                (parts.kind == PartKind::Variant(name.clone())).then_some(*i as usize)
            }
        }
        .filter(|&i| i < parts.fields.len())
        .ok_or_else(|| format!("no part {step:?} in `{}`", parts.ty))
    }

    /// Moves the value at `steps` out of `slot`.
    pub(crate) fn take_path(
        &mut self,
        slot: &mut Slot,
        steps: &[Projection],
        span: Span,
    ) -> R<Slot> {
        self.expand(slot, span)?;
        let Slot::Parts(parts) = slot else {
            return Err("a unit value has no parts".to_owned());
        };
        let (step, rest) = steps.split_first().ok_or("an empty path")?;
        let i = Self::field_index(parts, step)?;
        let field = parts.fields.get_mut(i).ok_or("no such part")?;
        if rest.is_empty() {
            return field
                .take()
                .ok_or_else(|| format!("part {step:?} was already moved"));
        }
        let inner = field.as_mut().ok_or("a part was already moved")?;
        self.take_path(inner, rest, span)
    }

    /// The variant at `place`, if a switch already found it. Emits nothing.
    pub(crate) fn known_variant(&self, place: &Place) -> Option<String> {
        let mut cur = self.env.get(&place.local)?;
        for step in &place.projection {
            let Slot::Parts(parts) = cur else {
                return None;
            };
            let i = Self::field_index(parts, step).ok()?;
            cur = parts.fields.get(i)?.as_ref()?;
        }
        match cur {
            Slot::Parts(Parts {
                kind: PartKind::Variant(name),
                ..
            }) => Some(name.clone()),
            _ => None,
        }
    }

    /// The value at `place`, leaving it there.
    pub(crate) fn read_place(&mut self, place: &Place, span: Span) -> R<Slot> {
        let mut cur = self
            .env
            .get(&place.local)
            .cloned()
            .ok_or_else(|| format!("local {:?} has no value here", place.local))?;
        let mut prefix = Place::local(place.local);
        for step in &place.projection {
            prefix = prefix.project(step.clone());
            cur = match cur {
                Slot::Parts(parts) => {
                    let i = Self::field_index(&parts, step)?;
                    parts
                        .fields
                        .into_iter()
                        .nth(i)
                        .flatten()
                        .ok_or_else(|| format!("part {step:?} was moved"))?
                }
                Slot::Val(v) => {
                    let ty = self.value_ty(v)?;
                    let field = match step {
                        Projection::Field(n) => n.clone(),
                        Projection::Tuple(i) => i.to_string(),
                        Projection::Variant(..) => {
                            return Err("a payload read before its switch".to_owned());
                        }
                    };
                    let t = self.field_ty(&ty, &field, &prefix)?;
                    let hint = if matches!(step, Projection::Tuple(_)) {
                        "part"
                    } else {
                        field.as_str()
                    };
                    let r = self.fresh(hint, t);
                    let item = match step {
                        Projection::Tuple(i) => Item::Int(i128::from(*i)),
                        _ => Item::Word(field),
                    };
                    let named = vec![("field".to_owned(), item)];
                    self.emit_into(vec![r], Op::Read, vec![Item::Val(v)], named, span)?;
                    Slot::Val(r)
                }
                Slot::Unit => return Err("a unit value has no parts".to_owned()),
            };
        }
        Ok(cur)
    }

    pub(crate) fn use_place(&mut self, place: &Place, mode: UseMode, span: Span) -> R<Slot> {
        match mode {
            UseMode::Copy | UseMode::Read => self.read_place(place, span),
            UseMode::Move if place.projection.is_empty() => self
                .env
                .remove(&place.local)
                .ok_or_else(|| format!("local {:?} has no value here", place.local)),
            UseMode::Move => {
                let mut root = self
                    .env
                    .remove(&place.local)
                    .ok_or_else(|| format!("local {:?} has no value here", place.local))?;
                let out = self.take_path(&mut root, &place.projection, span);
                self.env.insert(place.local, root);
                out
            }
        }
    }

    /// Puts `slot` at `place`, whose parents are in parts.
    pub(crate) fn put(&mut self, place: &Place, slot: Slot) -> R<()> {
        if place.projection.is_empty() {
            self.env.insert(place.local, slot);
            return Ok(());
        }
        let root = self
            .env
            .get_mut(&place.local)
            .ok_or("assigning into a local with no value")?;
        let mut cur = root;
        for (n, step) in place.projection.iter().enumerate() {
            let Slot::Parts(parts) = cur else {
                return Err("assigning into a value that is not in parts".to_owned());
            };
            let i = Self::field_index(parts, step)?;
            let field = parts.fields.get_mut(i).ok_or("no such part")?;
            if n + 1 == place.projection.len() {
                *field = Some(slot);
                return Ok(());
            }
            cur = field.as_mut().ok_or("a part was moved")?;
        }
        Ok(())
    }

    pub(crate) fn shape_of(slot: &Slot) -> Shape {
        match slot {
            Slot::Parts(p) if has_hole(p) => Shape::Parts(
                p.ty.clone(),
                p.kind.clone(),
                p.names.clone(),
                p.fields
                    .iter()
                    .map(|f| f.as_ref().map(Self::shape_of))
                    .collect(),
            ),
            Slot::Unit => Shape::Unit,
            _ => Shape::Whole,
        }
    }

    /// Makes the parameters of join block `b` from a slot of `shape`.
    pub(crate) fn rebuild(&mut self, block: u32, l: Local, slot: &Slot, shape: &Shape) -> R<Slot> {
        match shape {
            Shape::Unit => Ok(Slot::Unit),
            Shape::Whole => {
                let ty = self.slot_ty(slot)?;
                let v = self.fresh_for(l, ty);
                self.block_mut(block)?.params.push(v);
                Ok(Slot::Val(v))
            }
            Shape::Parts(ty, kind, names, fields) => {
                let Slot::Parts(parts) = slot else {
                    return Err("mismatched shapes at a join".to_owned());
                };
                let mut out = Vec::new();
                for (f, s) in parts.fields.iter().zip(fields) {
                    out.push(match (f, s) {
                        (Some(f), Some(s)) => Some(self.rebuild(block, l, f, s)?),
                        _ => None,
                    });
                }
                Ok(Slot::Parts(Parts {
                    ty: ty.clone(),
                    kind: kind.clone(),
                    names: names.clone(),
                    fields: out,
                }))
            }
        }
    }

    pub(crate) fn pass(
        &mut self,
        slot: &Slot,
        shape: &Shape,
        out: &mut Vec<ValueId>,
        span: Span,
    ) -> R<()> {
        match shape {
            Shape::Unit => {}
            Shape::Whole => out.push(self.whole(slot, span)?),
            Shape::Parts(_, _, _, fields) => {
                let Slot::Parts(parts) = slot else {
                    return Err("mismatched shapes at a join".to_owned());
                };
                for (f, s) in parts.fields.iter().zip(fields) {
                    if let (Some(f), Some(s)) = (f, s) {
                        self.pass(f, s, out, span)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn has_hole(p: &Parts) -> bool {
    p.fields.iter().any(|f| match f {
        None => true,
        Some(Slot::Parts(inner)) => has_hole(inner),
        Some(_) => false,
    })
}
