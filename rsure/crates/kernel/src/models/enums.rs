//! Sure's string enums (`enum :kind, { standard: "standard", ... }`), stored as varchar.
//!
//! Each enum decodes from and encodes to the stored string, so it can be used as a column type
//! in row structs and as a bind parameter. An unknown string fails the decode, except for enums
//! declared `lenient`, which map it to an `Unknown` variant (Rails returns `nil` for those).

use std::fmt;
use std::str::FromStr;

use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        string_enum!(@define $(#[$meta])* $name { $($variant => $text),+ } ;);
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
        impl<'r> Decode<'r, Postgres> for $name {
            fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                let text = <&str as Decode<Postgres>>::decode(value)?;
                Self::parse(text)
                    .ok_or_else(|| format!("unknown {} {text:?}", stringify!($name)).into())
            }
        }
    };
    ($(#[$meta:meta])* $name:ident lenient { $($variant:ident => $text:literal),+ $(,)? }) => {
        string_enum!(@define $(#[$meta])* $name { $($variant => $text),+ , Unknown => "unknown" } ;);
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
        impl<'r> Decode<'r, Postgres> for $name {
            fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                let text = <&str as Decode<Postgres>>::decode(value)?;
                Ok(Self::parse(text).unwrap_or(Self::Unknown))
            }
        }
    };
    (@define $(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ } ;) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $(
                #[serde(rename = $text)]
                $variant,
            )+
        }
        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
        impl FromStr for $name {
            type Err = String;

            fn from_str(text: &str) -> Result<Self, String> {
                Self::parse(text).ok_or_else(|| format!("unknown {} {text:?}", stringify!($name)))
            }
        }
        impl Type<Postgres> for $name {
            fn type_info() -> PgTypeInfo {
                <String as Type<Postgres>>::type_info()
            }

            fn compatible(ty: &PgTypeInfo) -> bool {
                <String as Type<Postgres>>::compatible(ty)
            }
        }
        impl Encode<'_, Postgres> for $name {
            fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
                <&str as Encode<Postgres>>::encode_by_ref(&self.as_str(), buf)
            }
        }
    };
}

string_enum!(
    /// `accounts.status`, an AASM state machine in Sure.
    AccountStatus { Active => "active", Draft => "draft", Disabled => "disabled", PendingDeletion => "pending_deletion" }
);
impl AccountStatus {
    /// Sure's `Account::VISIBLE_STATUSES`.
    pub const VISIBLE: &'static [AccountStatus] = &[Self::Draft, Self::Active];
}

string_enum!(CostBasisMethod { Average => "average", Fifo => "fifo" });

string_enum!(
    /// `accounts.classification`, a generated column: never write it.
    Classification { Asset => "asset", Liability => "liability" }
);

string_enum!(
    /// Fixtures hold a stale `payment` kind that Sure's enum maps to `nil`, hence lenient.
    TransactionKind lenient {
        Standard => "standard",
        FundsMovement => "funds_movement",
        CcPayment => "cc_payment",
        LoanPayment => "loan_payment",
        OneTime => "one_time",
        InvestmentContribution => "investment_contribution",
    }
);
impl TransactionKind {
    /// Sure's `Transaction::TRANSFER_KINDS`.
    pub const TRANSFER: &'static [TransactionKind] = &[
        Self::FundsMovement,
        Self::CcPayment,
        Self::LoanPayment,
        Self::InvestmentContribution,
    ];

    pub fn is_transfer(self) -> bool {
        Self::TRANSFER.contains(&self)
    }
}

string_enum!(ValuationKind { Reconciliation => "reconciliation", OpeningAnchor => "opening_anchor", CurrentAnchor => "current_anchor" });

string_enum!(ReconciledStatus { Unreconciled => "unreconciled", Cleared => "cleared", Reconciled => "reconciled" });

string_enum!(SyncStatus {
    Pending => "pending",
    Syncing => "syncing",
    Completed => "completed",
    Failed => "failed",
    Stale => "stale",
});

string_enum!(TransferStatus { Pending => "pending", Confirmed => "confirmed" });

string_enum!(RecurringStatus {
    Suggested => "suggested",
    Active => "active",
    Paused => "paused",
    Inactive => "inactive",
    Ended => "ended",
});

string_enum!(BillType {
    Bill => "bill",
    Subscription => "subscription",
    Installment => "installment",
    Income => "income",
    Transfer => "transfer",
    Other => "other",
});

string_enum!(AmountStrategy { Fixed => "fixed", Average => "average", Last => "last" });

string_enum!(EndMode { Never => "never", OnDate => "on_date", AfterCount => "after_count" });

string_enum!(WeekendAdjust { None => "none", Skip => "skip", Before => "before", After => "after" });

string_enum!(OccurrenceStatus {
    Scheduled => "scheduled",
    Paid => "paid",
    Skipped => "skipped",
    Missed => "missed",
});

string_enum!(AllocationState { Suggested => "suggested", Confirmed => "confirmed" });

string_enum!(AllocationSource { AutoMatched => "auto_matched", UserConfirmed => "user_confirmed", UserCreated => "user_created" });

string_enum!(PriceChangeSource { Detected => "detected", User => "user" });

string_enum!(Frequency { Weekly => "weekly", Monthly => "monthly", Yearly => "yearly" });

string_enum!(Role { Guest => "guest", Member => "member", Admin => "admin", SuperAdmin => "super_admin" });

string_enum!(UiLayout { Dashboard => "dashboard", Intro => "intro" });

string_enum!(
    /// `merchants.type`, Rails' single table inheritance column.
    MerchantType { FamilyMerchant => "FamilyMerchant", ProviderMerchant => "ProviderMerchant" }
);
