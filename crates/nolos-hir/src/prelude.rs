//! The prelude: names every module sees without importing them (`docs/01-language-spec.md`
//! §2.1, ADR-0026).

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $(
                #[doc = concat!("`", $text, "`")]
                $variant,
            )*
        }

        impl $name {
            /// Every name, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The source spelling.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text,)*
                }
            }

            /// The name spelled `text`, if any.
            pub fn from_name(text: &str) -> Option<$name> {
                Self::ALL.iter().copied().find(|n| n.as_str() == text)
            }
        }
    };
}

names! {
    /// A prelude type.
    PreludeType {
        Int => "Int",
        Decimal => "Decimal",
        Bool => "Bool",
        String => "String",
        Duration => "Duration",
        Instant => "Instant",
        Percent => "Percent",
        Msisdn => "Msisdn",
        Currency => "Currency",
        Reason => "Reason",
        Insufficient => "Insufficient",
        Amount => "Amount",
        Money => "Money",
        Remainder => "Remainder",
        Hold => "Hold",
        Collection => "Collection",
        IdemKey => "IdemKey",
        Quote => "Quote",
        Receipt => "Receipt",
        Abort => "Abort",
        Probe => "Probe",
        Outcome => "Outcome",
        Result => "Result",
        Option => "Option",
        Wallet => "Wallet",
        Account => "Account",
        Customer => "Customer",
        Merchant => "Merchant",
        Agent => "Agent",
        Device => "Device",
        CollectionAccount => "CollectionAccount",
        Sender => "Sender",
        MerchantCode => "MerchantCode",
        Pin => "Pin",
    }
}

names! {
    /// A prelude value: a variant, a function, or a test-only name.
    PreludeValue {
        Committed => "Committed",
        Aborted => "Aborted",
        Unknown => "Unknown",
        Ok => "Ok",
        Err => "Err",
        Some => "Some",
        None => "None",
        Timeout => "Timeout",
        Split => "split",
        Convert => "convert",
        Sum => "sum",
        Sms => "sms",
        Assert => "assert",
        Simulate => "simulate",
        Ledger => "ledger",
        TestCustomer => "test_customer",
        TestAgent => "test_agent",
        TestMerchant => "test_merchant",
        TestWallet => "test_wallet",
        FaultOk => "ok",
        FaultFail => "fail",
        FaultTimeout => "timeout",
        FaultLateSuccess => "late_success",
        FaultLateFailure => "late_failure",
        FaultDuplicateCallback => "duplicate_callback",
        FaultLostCallback => "lost_callback",
        FaultStuckPending => "stuck_pending",
        FaultHttp5xxButDone => "http_5xx_but_done",
        FaultCrashAfter => "crash_after",
        FaultExcessDeposit => "excess_deposit",
        FaultReuseKey => "reuse_key",
        FaultLateSuccessAfterAbort => "late_success_after_abort",
        FaultCommitAmount => "commit_amount",
        FaultHostRetry => "host_retry",
        FaultNotFound => "not_found",
        FaultDuplicateRejected => "duplicate_rejected",
        FaultDepositMismatch => "deposit_mismatch",
        FaultForgedCallback => "forged_callback",
    }
}

/// Where a prelude value may be used (ADR-0026 decision 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    /// Everywhere.
    Everywhere,
    /// Only inside the arms of a `defer reconcile` block (`Timeout`).
    ReconcileArms,
    /// Only inside `@test` functions; elsewhere N0702 (`assert`).
    TestAssert,
    /// Only inside `@test` functions; elsewhere N0001 (the test prelude).
    Test,
}

impl PreludeValue {
    /// Where this value may be used.
    pub fn availability(self) -> Availability {
        use PreludeValue::*;
        match self {
            Committed | Aborted | Unknown | Ok | Err | Some | None | Split | Convert | Sum
            | Sms => Availability::Everywhere,
            Timeout => Availability::ReconcileArms,
            Assert => Availability::TestAssert,
            _ => Availability::Test,
        }
    }

    /// Whether this value is an enum variant, usable in patterns.
    pub fn is_variant(self) -> bool {
        use PreludeValue::*;
        matches!(
            self,
            Committed | Aborted | Unknown | Ok | Err | Some | None | Timeout
        )
    }
}

names! {
    /// A rounding mode, the value of a `round = …` argument or a tariff's `round` (ADR-0026).
    Rounding {
        Up => "up",
        Down => "down",
        HalfUp => "half_up",
        HalfEven => "half_even",
    }
}

/// A built-in package (ADR-0026 decision 6): its path and what it exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinPackage {
    /// The import path, e.g. `rails::gsma`.
    pub path: &'static str,
    /// Exported values, e.g. `quote`.
    pub values: &'static [&'static str],
    /// Exported rail adapters, e.g. `GsmaMM_v1_2`.
    pub adapters: &'static [&'static str],
}

/// Every built-in package.
pub const BUILTIN_PACKAGES: &[BuiltinPackage] = &[
    BuiltinPackage {
        path: "fx",
        values: &["quote"],
        adapters: &[],
    },
    BuiltinPackage {
        path: "rails::gsma",
        values: &[],
        adapters: &["GsmaMM_v1_2"],
    },
    BuiltinPackage {
        path: "rails::mojaloop",
        values: &[],
        adapters: &["Mojaloop_FSPIOP_v1_1"],
    },
    BuiltinPackage {
        path: "rails::aggregator",
        values: &[],
        adapters: &["Aggregator_Generic"],
    },
];

/// The built-in package at `path`.
pub fn builtin_package(path: &str) -> Option<&'static BuiltinPackage> {
    BUILTIN_PACKAGES.iter().find(|p| p.path == path)
}
