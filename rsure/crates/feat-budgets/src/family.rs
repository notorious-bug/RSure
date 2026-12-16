//! What a budget needs to know about its family: currency, month start and "today".

use chrono::NaiveDate;
use kernel::db::Db;
use kernel::models::Family;
use kernel::period::{self, Period};
use uuid::Uuid;

/// The family fields the budget logic reads. `today` is the family's local date, passed in and
/// never read from the system clock.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyInfo {
    pub id: Uuid,
    pub currency: String,
    pub month_start_day: u32,
    pub today: NaiveDate,
    /// `Family#oldest_entry_date`: the date of the oldest entry, or `today` when there is none.
    pub oldest_entry_date: NaiveDate,
}

impl FamilyInfo {
    pub async fn load(db: &Db, family_id: Uuid, today: NaiveDate) -> sqlx::Result<Self> {
        let family: Family = sqlx::query_as("SELECT * FROM families WHERE id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await?;
        let oldest_entry_date = Family::oldest_entry_date(db, family_id, today).await?;
        Ok(Self {
            id: family.id,
            currency: family.currency.unwrap_or_else(|| "USD".to_string()),
            month_start_day: u32::try_from(family.month_start_day).unwrap_or(1),
            today,
            oldest_entry_date,
        })
    }

    /// `Family#uses_custom_month_start?`.
    pub fn uses_custom_month_start(&self) -> bool {
        period::uses_custom_month_start(self.month_start_day)
    }

    /// `Family#custom_month_start_for`.
    pub fn custom_month_start_for(&self, date: NaiveDate) -> NaiveDate {
        period::custom_month_start_for(self.month_start_day, date)
    }

    /// `Family#custom_month_end_for`.
    pub fn custom_month_end_for(&self, date: NaiveDate) -> NaiveDate {
        period::custom_month_end_for(self.month_start_day, date)
    }

    /// `Family#current_custom_month_period`.
    pub fn current_custom_month_period(&self) -> Period {
        period::current_custom_month_period(self.month_start_day, self.today)
    }
}
