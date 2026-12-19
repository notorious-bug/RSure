//! One module per workstream, named after it (for example `ws12.rs`).

pub mod ws12;
pub mod ws15;
pub mod ws20;
pub mod ws21;
pub mod ws22;
pub mod ws23;
pub mod ws24;
pub mod ws25;
pub mod ws31;

pub(crate) mod feature;
pub(crate) mod recompute;
pub(crate) mod rows;

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use std::fmt;

pub(crate) const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

pub(crate) trait Check {
    fn name(&self) -> &'static str;
    async fn run(&self, sure: &Db, rs: &Db) -> anyhow::Result<Vec<Mismatch>>;
}

pub(crate) struct Mismatch {
    table: &'static str,
    key: String,
    sure: String,
    rs: String,
    date: Option<NaiveDate>,
}

impl Mismatch {
    fn values(
        table: &'static str,
        key: impl ToString,
        sure: impl ToString,
        rs: impl ToString,
    ) -> Self {
        Self {
            table,
            key: key.to_string(),
            sure: sure.to_string(),
            rs: rs.to_string(),
            date: None,
        }
    }

    fn on(mut self, date: NaiveDate) -> Self {
        self.date = Some(date);
        self
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "{} key={:?} Sure={:?} RSure={:?}",
            self.table, self.key, self.sure, self.rs
        )?;
        if let Some(date) = self.date {
            write!(out, " first_date={date}")?;
        }
        Ok(())
    }
}
