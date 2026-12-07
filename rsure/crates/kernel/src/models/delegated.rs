//! Rails' delegated types: `Account` delegates to an `Accountable`, `Entry` to an `Entryable`.
//! The type column holds the Rails class name, which the enums here keep as their `as_str`.

use anyhow::{Result, anyhow};
use uuid::Uuid;

use super::rows::*;
use crate::db::Db;

macro_rules! delegated {
    (
        $(#[$meta:meta])*
        $enum:ident, $type_enum:ident, $column:literal {
            $($variant:ident => $class:literal, $table:literal;)+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub enum $enum {
            $($variant($variant),)+
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $type_enum {
            $($variant,)+
        }

        impl $type_enum {
            pub const ALL: &'static [$type_enum] = &[$(Self::$variant),+];

            /// The Rails class name, as stored in the type column.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $class,)+
                }
            }

            pub fn parse(class: &str) -> Option<Self> {
                match class {
                    $($class => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn table(self) -> &'static str {
                match self {
                    $(Self::$variant => $table,)+
                }
            }
        }

        impl $enum {
            pub fn kind(&self) -> $type_enum {
                match self {
                    $(Self::$variant(_) => $type_enum::$variant,)+
                }
            }

            /// Loads the row `id` of the table behind `class`. `Ok(None)` when the row is gone.
            pub async fn load(db: &Db, class: &str, id: Uuid) -> Result<Option<Self>> {
                let kind = $type_enum::parse(class)
                    .ok_or_else(|| anyhow!("{} {class:?} is not supported by RSure", $column))?;
                Ok(match kind {
                    $($type_enum::$variant => {
                        sqlx::query_as::<_, $variant>(concat!("SELECT * FROM ", $table, " WHERE id = $1"))
                            .bind(id)
                            .fetch_optional(db)
                            .await?
                            .map(Self::$variant)
                    })+
                })
            }

            pub fn id(&self) -> Uuid {
                match self {
                    $(Self::$variant(row) => row.id,)+
                }
            }
        }
    };
}

delegated!(
    /// The account types of v1. Crypto and any provider-only type are not here: an account of
    /// such a type fails to load its accountable instead of being guessed at.
    Accountable, AccountableType, "accountable_type" {
        Depository => "Depository", "depositories";
        CreditCard => "CreditCard", "credit_cards";
        Investment => "Investment", "investments";
        Property => "Property", "properties";
        Vehicle => "Vehicle", "vehicles";
        Loan => "Loan", "loans";
        OtherAsset => "OtherAsset", "other_assets";
        OtherLiability => "OtherLiability", "other_liabilities";
    }
);

delegated!(
    Entryable, EntryableType, "entryable_type" {
        Transaction => "Transaction", "transactions";
        Valuation => "Valuation", "valuations";
        Trade => "Trade", "trades";
    }
);

impl Account {
    pub async fn accountable(&self, db: &Db) -> Result<Accountable> {
        let (Some(class), Some(id)) = (&self.accountable_type, self.accountable_id) else {
            return Err(anyhow!("account {} has no accountable", self.id));
        };
        Accountable::load(db, class, id)
            .await?
            .ok_or_else(|| anyhow!("account {} has no {class} row {id}", self.id))
    }
}

impl Entry {
    pub async fn entryable(&self, db: &Db) -> Result<Entryable> {
        let (Some(class), Some(id)) = (&self.entryable_type, self.entryable_id) else {
            return Err(anyhow!("entry {} has no entryable", self.id));
        };
        Entryable::load(db, class, id)
            .await?
            .ok_or_else(|| anyhow!("entry {} has no {class} row {id}", self.id))
    }
}
