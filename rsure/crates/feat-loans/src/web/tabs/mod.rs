//! The loan tabs of the account page: Sure's `loans/tabs/_overview`, `_schedule`, `_extra_repayments`,
//! `_repayment_progress` and `_payments_table`, registered for loan accounts in the order
//! `UI::AccountPage#tabs` gives them. The Schedule and Extra repayments tabs show only for an
//! amortizable loan.

pub mod extra_repayments;
pub mod overview;
pub mod payments_table;
pub mod repayment_progress;
pub mod schedule;

use chrono::{DateTime, NaiveDate, Utc};
use kernel::db::Db;
use kernel::hooks::{AccountTab, Hooks};
use kernel::models::AccountableType;
use kernel::money::Money;
use rust_decimal::{Decimal, RoundingStrategy};
use ui::html::escape;
use uuid::Uuid;

use crate::loan::Loan;
use crate::store;

pub fn register(hooks: &mut Hooks) {
    hooks.add_account_tab(
        &[AccountableType::Loan],
        AccountTab::new(
            "overview",
            "accounts.show.tabs.overview",
            1,
            overview::render,
        ),
    );
    hooks.add_account_tab(
        &[AccountableType::Loan],
        AccountTab::new(
            "schedule",
            "accounts.show.tabs.schedule",
            2,
            schedule::render,
        )
        .visible_when(schedule::visible),
    );
    hooks.add_account_tab(
        &[AccountableType::Loan],
        AccountTab::new(
            "extra_repayments",
            "accounts.show.tabs.extra_repayments",
            3,
            extra_repayments::render,
        )
        .visible_when(extra_repayments::visible),
    );
}

/// The family's date at `now`, which every date-sensitive figure on a loan tab is read against.
pub async fn family_today(db: &Db, family: Uuid, now: DateTime<Utc>) -> sqlx::Result<NaiveDate> {
    let timezone: Option<String> =
        sqlx::query_scalar("SELECT timezone FROM families WHERE id = $1")
            .bind(family)
            .fetch_optional(db)
            .await?
            .flatten();
    Ok(kernel::period::today_in_at(
        timezone.as_deref().unwrap_or(""),
        now,
    ))
}

/// The loan of `account` in the family, read as of `today`.
pub async fn load(
    db: &Db,
    family: Uuid,
    account: Uuid,
    today: NaiveDate,
) -> sqlx::Result<Option<Loan>> {
    store::load_for_account(db, family, account, today).await
}

/// `Current.user&.preview_features_enabled?`: the signed-in user's own preference. No user is
/// no preview.
pub async fn user_preview_enabled(db: &Db, user: Option<Uuid>) -> sqlx::Result<bool> {
    let Some(user) = user else {
        return Ok(false);
    };
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE((preferences->>'preview_features_enabled') = 'true', false) \
           FROM users WHERE id = $1",
    )
    .bind(user)
    .fetch_optional(db)
    .await?;
    Ok(enabled.unwrap_or(false))
}

/// Sure's `accounts/_summary_card`: a titled figure, with `content` already escaped markup.
pub fn summary_card(title: &str, content: &str) -> String {
    format!(
        "<div class=\"rounded-xl bg-container shadow-xs border border-alpha-black-25 p-4\">\
         <h4 class=\"text-secondary text-sm\">{}</h4>\
         <p class=\"text-xl font-medium text-primary privacy-sensitive\">{content}</p>\
         </div>",
        escape(title)
    )
}

/// Rails' `number_to_percentage(value, precision:)`: halves away from zero, with the decimals kept,
/// or without its trailing zeros when `strip_insignificant_zeros` is set.
pub fn number_to_percentage(
    value: Decimal,
    precision: u32,
    strip_insignificant_zeros: bool,
) -> String {
    let rounded = value.round_dp_with_strategy(precision, RoundingStrategy::MidpointAwayFromZero);
    let mut text = format!("{:.*}", precision as usize, rounded);
    if strip_insignificant_zeros && text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    format!("{text}%")
}

/// [`number_to_percentage`] for a float ratio, as the engine's ratios are.
pub fn percentage_of(value: f64, precision: u32) -> String {
    number_to_percentage(
        Decimal::from_f64_retain(value).unwrap_or_default(),
        precision,
        false,
    )
}

/// `format_money(money)` for an optional money: empty when there is none.
pub fn money_text(money: Option<Money>) -> String {
    money.map(|money| money.format()).unwrap_or_default()
}

/// Rails' `pluralize(count, word)` for the regular plurals the tabs use.
pub fn pluralize(count: i64, word: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {word}{plural}")
}

/// `Loan::LEVERAGE_BANDS`' translation key suffix for a band.
pub fn leverage_band_key(band: crate::loan::LeverageBand) -> &'static str {
    match band {
        crate::loan::LeverageBand::Conservative => "conservative",
        crate::loan::LeverageBand::Moderate => "moderate",
        crate::loan::LeverageBand::High => "high",
    }
}
