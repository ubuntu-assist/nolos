//! Patterns: `match` is one `Switch` on the top-level variants, and nested patterns add
//! further tests (ADR-0029 decision 6). Bindings happen only after every test has passed.

use nolos_hir as hir;
use nolos_hir::{PatKind, Res};
use nolos_span::Span;

use crate::build::Builder;
use crate::*;

/// Bindings to make once a pattern has matched.
pub(crate) type Binds = Vec<(hir::LocalId, Place)>;

impl Builder<'_> {
    fn variant_name(&self, res: Res) -> String {
        match res {
            Res::PreludeValue(v) => v.as_str().to_owned(),
            Res::Def(d) => self.p.text(self.p.defs[d].name.symbol).to_owned(),
            _ => "?".to_owned(),
        }
    }

    /// The variant a pattern tests, or `_` for any other pattern.
    pub(crate) fn pattern_name(&self, pat: hir::PatId) -> String {
        match &self.h.pats[pat].kind {
            PatKind::Variant { res, .. } => self.variant_name(*res),
            _ => "_".to_owned(),
        }
    }

    /// Tests `pat` against `place` in the current block, which continues on success. On
    /// failure control goes to `fail`. Bindings are collected in `binds`.
    pub(crate) fn test(
        &mut self,
        pat: hir::PatId,
        place: &Place,
        fail: BlockId,
        binds: &mut Binds,
    ) {
        let h = self.h;
        let span = h.pats[pat].span;
        match &h.pats[pat].kind {
            PatKind::Bind(l) => binds.push((*l, place.clone())),
            PatKind::Wild | PatKind::Error => {}
            PatKind::Tuple(ps) => {
                for (i, &p) in ps.iter().enumerate() {
                    let index = u32::try_from(i).unwrap_or(u32::MAX);
                    self.test(p, &place.project(Projection::Tuple(index)), fail, binds);
                }
            }
            PatKind::Variant { res, fields } => {
                let name = self.variant_name(*res);
                let ok = self.new_block(span);
                self.terminate(
                    TerminatorKind::Switch {
                        place: place.clone(),
                        arms: vec![(name.clone(), ok)],
                        otherwise: Some(fail),
                    },
                    span,
                );
                self.cur = ok;
                self.test_fields(fields.as_deref(), &name, place, fail, binds);
            }
        }
    }

    fn test_fields(
        &mut self,
        fields: Option<&[hir::PatId]>,
        name: &str,
        place: &Place,
        fail: BlockId,
        binds: &mut Binds,
    ) {
        for (i, &p) in fields.unwrap_or(&[]).iter().enumerate() {
            let index = u32::try_from(i).unwrap_or(u32::MAX);
            let field = place.project(Projection::Variant(name.to_owned(), index));
            self.test(p, &field, fail, binds);
        }
    }

    /// Makes the bindings of a matched pattern, in the current scope.
    pub(crate) fn bind_all(&mut self, binds: Binds, span: Span) {
        for (l, place) in binds {
            let local = self.bind_local(l);
            let ty = self.body.locals[local].ty;
            let mode = self.mode(ty);
            self.assign(
                &Place::local(local),
                Rvalue::Use(Operand::Place(place, mode)),
                span,
            );
        }
    }

    fn arm_body(&mut self, arm: &hir::Arm, binds: Binds, dest: &Place, join: BlockId) {
        let span = self.h.exprs[arm.body].span;
        self.push_scope();
        self.bind_all(binds, span);
        self.expr_into(arm.body, dest);
        self.pop_scope(span);
        self.goto(join, span);
    }

    /// `match place { arms }`, its value in `dest`. Control continues after the match.
    pub(crate) fn match_arms(
        &mut self,
        place: &Place,
        arms: &[hir::Arm],
        dest: &Place,
        span: Span,
    ) {
        let h = self.h;
        let head = |arm: &hir::Arm| match &h.pats[arm.pat].kind {
            PatKind::Variant { res, fields } => Some((*res, fields.as_deref())),
            _ => None,
        };
        let join = self.new_block(span);
        if !arms.iter().any(|a| head(a).is_some()) {
            self.sequential_arms(place, arms, dest, join, span);
            self.cur = join;
            return;
        }
        // Arms after a catch-all can never run, so they are not lowered.
        let catch_all = arms.iter().position(|a| head(a).is_none());
        let variants = &arms[..catch_all.unwrap_or(arms.len())];
        let mut heads: Vec<(String, BlockId)> = Vec::new();
        for arm in variants {
            if let Some((res, _)) = head(arm) {
                let name = self.variant_name(res);
                if !heads.iter().any(|(n, _)| *n == name) {
                    heads.push((name, self.new_block(span)));
                }
            }
        }
        let otherwise = catch_all.map(|_| self.new_block(span));
        self.terminate(
            TerminatorKind::Switch {
                place: place.clone(),
                arms: heads.clone(),
                otherwise,
            },
            span,
        );
        for (name, block) in &heads {
            self.cur = *block;
            let same: Vec<_> = variants
                .iter()
                .filter_map(|a| head(a).map(|(res, fields)| (a, res, fields)))
                .filter(|(_, res, _)| self.variant_name(*res) == *name)
                .collect();
            for (i, (arm, _, fields)) in same.iter().enumerate() {
                let fail = if i + 1 < same.len() {
                    self.new_block(span)
                } else {
                    match otherwise {
                        Some(b) => b,
                        None => self.unreachable_block(span),
                    }
                };
                let mut binds = Vec::new();
                self.test_fields(*fields, name, place, fail, &mut binds);
                self.arm_body(arm, binds, dest, join);
                self.cur = fail;
            }
        }
        if let (Some(block), Some(i)) = (otherwise, catch_all) {
            self.cur = block;
            self.sequential_arms(place, &arms[i..i + 1], dest, join, span);
        }
        self.cur = join;
    }

    /// Tries `arms` in order, each falling to the next when it does not match.
    fn sequential_arms(
        &mut self,
        place: &Place,
        arms: &[hir::Arm],
        dest: &Place,
        join: BlockId,
        span: Span,
    ) {
        if arms.is_empty() {
            self.terminate(TerminatorKind::Unreachable, span);
        }
        for (i, arm) in arms.iter().enumerate() {
            let next = if i + 1 < arms.len() {
                self.new_block(span)
            } else {
                self.unreachable_block(span)
            };
            let mut binds = Vec::new();
            self.test(arm.pat, place, next, &mut binds);
            self.arm_body(arm, binds, dest, join);
            self.cur = next;
        }
    }
}
