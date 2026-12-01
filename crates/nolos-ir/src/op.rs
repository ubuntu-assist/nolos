//! The opcodes of `docs/05-ir.md` §2.

/// The effect of an opcode, for the journal and for [`crate::Function::effects`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// None.
    Pure,
    /// A ledger operation.
    Ledger,
    /// A segment boundary.
    Durability,
    /// A request to a rail.
    Rail,
    /// Scheduling or asking about an unknown result.
    Reconcile,
    /// A notification.
    Notify,
    /// A journal entry.
    Journal,
}

macro_rules! ops {
    ($($variant:ident $text:literal $effect:ident,)*) => {
        /// An opcode.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Op { $(#[doc = $text] $variant,)* }

        impl Op {
            /// Every opcode.
            pub const ALL: &'static [Op] = &[$(Op::$variant,)*];

            /// Its text.
            pub fn as_str(self) -> &'static str {
                match self { $(Op::$variant => $text,)* }
            }

            /// The opcode with this text.
            pub fn from_text(text: &str) -> Option<Self> {
                match text { $($text => Some(Op::$variant),)* _ => None }
            }

            /// Its effect.
            pub fn effect(self) -> Effect {
                match self { $(Op::$variant => Effect::$effect,)* }
            }
        }
    };
}

ops! {
    ConstInt "const.int" Pure,
    ConstBool "const.bool" Pure,
    ConstStr "const.str" Pure,
    ConstDur "const.dur" Pure,
    ConstAmount "const.amount" Pure,
    ConstPercent "const.percent" Pure,
    ConstDecimal "const.decimal" Pure,
    ConstMsisdn "const.msisdn" Pure,
    ConstUnit "const.unit" Pure,
    ConstItem "const.item" Pure,
    Format "format" Pure,
    AddAmount "add.amount" Pure,
    SubAmount "sub.amount" Pure,
    Add "add" Pure,
    Sub "sub" Pure,
    Mul "mul" Pure,
    Div "div" Pure,
    Neg "neg" Pure,
    Not "not" Pure,
    MergeMoney "merge.money" Pure,
    Split "split" Pure,
    CmpEq "cmp.eq" Pure,
    CmpNe "cmp.ne" Pure,
    CmpLt "cmp.lt" Pure,
    CmpLe "cmp.le" Pure,
    CmpGt "cmp.gt" Pure,
    CmpGe "cmp.ge" Pure,
    Read "read" Pure,
    TupleMake "tuple.make" Pure,
    TupleUnpack "tuple.unpack" Pure,
    RecordMake "record.make" Pure,
    RecordUnpack "record.unpack" Pure,
    EnumMake "enum.make" Pure,
    ListMake "list.make" Pure,
    ListMap "list.map" Pure,
    ListLen "list.len" Pure,
    ClosureMake "closure.make" Pure,
    Call "call" Pure,
    CallValue "call.value" Pure,
    AmountPercent "amount.percent" Pure,
    AmountTimes "amount.times" Pure,
    AmountDividedBy "amount.divided_by" Pure,
    AmountCheckedSub "amount.checked_sub" Pure,
    AmountSum "amount.sum" Pure,
    QuoteApply "quote.apply" Pure,
    RemainderIntoMoney "remainder.into_money" Pure,
    IdemNew "idem.new" Pure,
    IdemFrom "idem.from" Pure,
    IdemDerive "idem.derive" Pure,
    LedgerReserve "ledger.reserve" Ledger,
    LedgerExpect "ledger.expect" Ledger,
    LedgerPost "ledger.post" Ledger,
    LedgerVoid "ledger.void" Ledger,
    LedgerCredit "ledger.credit" Ledger,
    LedgerCapture "ledger.capture" Ledger,
    LedgerHoldFunds "ledger.hold_funds" Ledger,
    LedgerSplitBy "ledger.split_by" Ledger,
    LedgerConvert "ledger.convert" Ledger,
    LedgerAbsorb "ledger.absorb" Ledger,
    FxQuote "fx.quote" Ledger,
    DirectoryVerifyPin "directory.verify_pin" Ledger,
    DirectoryFindMerchant "directory.find_merchant" Ledger,
    Escalate "escalate" Ledger,
    Checkpoint "checkpoint" Durability,
    RailCall "rail.call" Rail,
    ProbeStatus "probe.status" Reconcile,
    DeferSchedule "defer.schedule" Reconcile,
    NotifySms "notify.sms" Notify,
    JournalEmit "journal.emit" Journal,
}

impl Op {
    /// Whether this opcode leaves its operands alone. Every other opcode consumes each linear
    /// or affine operand, except a `rail.call`'s hold (`01` §2).
    pub fn borrows(self) -> bool {
        matches!(
            self,
            Op::Read
                | Op::CmpEq
                | Op::CmpNe
                | Op::CmpLt
                | Op::CmpLe
                | Op::CmpGt
                | Op::CmpGe
                | Op::Format
                | Op::ListLen
                | Op::QuoteApply
                | Op::Checkpoint
                | Op::JournalEmit
        )
    }

    /// The journal kind of an audited opcode (ADR-0033 decision 5).
    pub fn audit_kind(self) -> Option<&'static str> {
        Some(match self {
            Op::LedgerReserve => "reserve",
            Op::LedgerExpect => "expect",
            Op::LedgerPost => "post",
            Op::LedgerVoid => "void",
            Op::LedgerCredit => "credit",
            Op::LedgerCapture => "capture",
            Op::LedgerHoldFunds => "hold_funds",
            Op::LedgerSplitBy => "split_by",
            Op::LedgerConvert => "convert",
            Op::LedgerAbsorb => "absorb",
            Op::Escalate => "escalate",
            Op::RailCall => "rail_call",
            _ => return None,
        })
    }

    /// Whether the journal entry comes after the operation, with its `Result`, so that a
    /// refused operation is not journaled as a success.
    pub fn audit_after(self) -> bool {
        matches!(self, Op::LedgerReserve | Op::LedgerConvert)
    }
}
