//! Every place a statement or terminator touches, in evaluation order.

use nolos_mir::*;

/// What is done to a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceAccess {
    /// Used, as `UseMode` says.
    Use(UseMode),
    /// Assigned.
    Define,
    /// Its scope ended.
    Dead,
    /// Switched on: read, while the arms move out of it.
    Inspect,
}

fn operand(op: &Operand, f: &mut dyn FnMut(&Place, PlaceAccess)) {
    if let Operand::Place(place, mode) = op {
        f(place, PlaceAccess::Use(*mode));
    }
}

fn captures(captures: &[Capture], f: &mut dyn FnMut(&Place, PlaceAccess)) {
    for c in captures {
        f(&Place::local(c.local), PlaceAccess::Use(c.mode));
    }
}

fn rvalue(body: &Body, r: &Rvalue, f: &mut dyn FnMut(&Place, PlaceAccess)) {
    match r {
        Rvalue::Use(a) | Rvalue::Unary(_, a) => operand(a, f),
        Rvalue::Binary(_, a, b) => {
            operand(a, f);
            operand(b, f);
        }
        Rvalue::Str(pieces) => {
            for piece in pieces {
                if let StrPiece::Value(op) = piece {
                    operand(op, f);
                }
            }
        }
        Rvalue::Tuple(ops) | Rvalue::List(ops) | Rvalue::Variant(_, ops) => {
            for op in ops {
                operand(op, f);
            }
        }
        Rvalue::Closure(id) => {
            if let Some(c) = body.closures.get(*id) {
                captures(&c.captures, f);
            }
        }
    }
}

/// Calls `f` for each place of `stmt`.
pub fn stmt_places(body: &Body, stmt: &Stmt, f: &mut dyn FnMut(&Place, PlaceAccess)) {
    match &stmt.kind {
        StmtKind::Assign(dest, r) => {
            rvalue(body, r, f);
            f(dest, PlaceAccess::Define);
        }
        StmtKind::Use(place, mode) => f(place, PlaceAccess::Use(*mode)),
        StmtKind::StorageDead(local) => f(&Place::local(*local), PlaceAccess::Dead),
    }
}

/// Calls `f` for each place of `term`. For `Defer`, that is the probe, the header (evaluated
/// before anything is captured) and then the captures.
pub fn terminator_places(body: &Body, term: &Terminator, f: &mut dyn FnMut(&Place, PlaceAccess)) {
    match &term.kind {
        TerminatorKind::Branch { cond, .. } => operand(cond, f),
        TerminatorKind::Switch { place, .. } => f(place, PlaceAccess::Inspect),
        TerminatorKind::Call {
            callee, args, dest, ..
        } => {
            if let Callee::Value(op) = callee {
                operand(op, f);
            }
            for arg in args {
                operand(&arg.value, f);
            }
            f(dest, PlaceAccess::Define);
        }
        TerminatorKind::Defer { id, .. } => {
            if let Some(d) = body.defers.get(*id) {
                operand(&d.probe, f);
                for arg in &d.header {
                    operand(&arg.value, f);
                }
                captures(&d.captures, f);
            }
        }
        TerminatorKind::ClosureEnd(op) => operand(op, f),
        TerminatorKind::Goto(_)
        | TerminatorKind::Return
        | TerminatorKind::DeferEnd
        | TerminatorKind::Unreachable
        | TerminatorKind::Unset => {}
    }
}
