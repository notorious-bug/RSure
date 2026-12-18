//! Exchange-rate notes shared by financial pages.

use crate::{
    ds::alert::Alert,
    html::{Attrs, Html, content_tag},
    i18n::{t, t_with},
};
use chrono::NaiveDate;
use kernel::{db::Db, fx, i18n::l_date, models::Family};

/// Render the missing and stale exchange-rate notes for active family accounts.
///
/// # Errors
///
/// Returns a database error if account currencies or rate dates cannot be queried.
pub async fn render(db: &Db, family: &Family, today: NaiveDate) -> sqlx::Result<Html> {
    let target = family.currency.as_deref().unwrap_or("USD");
    let currencies: Vec<(String, bool)> = sqlx::query_as(
        "WITH visible_accounts AS (
             SELECT id, currency FROM accounts
             WHERE family_id = $1 AND status IN ('draft', 'active')
         ), account_holdings AS (
             SELECT h.account_id, h.currency, h.date
             FROM holdings h JOIN visible_accounts a ON a.id = h.account_id
         ), latest_holding_dates AS (
             SELECT account_id, MAX(date) AS date FROM account_holdings GROUP BY account_id
         ), used_currencies AS (
             SELECT currency, TRUE AS held_now FROM visible_accounts
             UNION
             SELECT e.currency, FALSE FROM entries e JOIN visible_accounts a ON a.id = e.account_id
             UNION
             SELECT t.currency, FALSE FROM trades t
             JOIN entries e ON e.entryable_type = 'Trade' AND e.entryable_id = t.id
             JOIN visible_accounts a ON a.id = e.account_id
             UNION
             SELECT h.currency, h.date = latest.date FROM account_holdings h
             JOIN latest_holding_dates latest ON latest.account_id = h.account_id
         )
         SELECT currency, bool_or(held_now) FROM used_currencies
         WHERE currency <> $2
         GROUP BY currency",
    )
    .bind(family.id)
    .bind(target)
    .fetch_all(db)
    .await?;

    let all: Vec<_> = currencies
        .iter()
        .map(|(code, _)| Some(code.as_str()))
        .collect();
    let current: Vec<_> = currencies
        .iter()
        .filter_map(|(code, held_now)| held_now.then_some(code.as_str()))
        .collect();
    let mut missing = fx::currencies_without_rate(db, &all, target).await?;
    let mut stale: Vec<_> = fx::stale_rate_dates(db, &current, target, today)
        .await?
        .into_iter()
        .collect();
    if missing.is_empty() && stale.is_empty() {
        return Ok(Html::default());
    }

    missing.sort_unstable();
    stale.sort_unstable();
    let missing_note = if missing.is_empty() {
        Html::default()
    } else {
        let message = t_with(
            "shared.exchange_rate_notes.missing",
            &[
                ("count", &missing.len()),
                ("currencies", &localized_sentence(&missing)),
                ("currency", &target),
            ],
        );
        note("missing-exchange-rates", "warning", &message)
    };
    let stale_note = if stale.is_empty() {
        Html::default()
    } else {
        let rates: Vec<_> = stale
            .iter()
            .map(|(code, date)| {
                t_with(
                    "shared.exchange_rate_notes.stale_rate",
                    &[("from", code), ("date", &l_date(*date, "long"))],
                )
            })
            .collect();
        let message = t_with(
            "shared.exchange_rate_notes.stale",
            &[
                ("count", &rates.len()),
                ("rates", &localized_sentence(&rates)),
                ("currency", &target),
            ],
        );
        note("stale-exchange-rates", "info", &message)
    };
    Ok(content_tag(
        "div",
        &Attrs::new().set("class", "space-y-2 mb-4"),
        &Html::raw(format!("{missing_note}{stale_note}")),
    ))
}

fn note(test_id: &str, variant: &str, message: &str) -> Html {
    content_tag(
        "div",
        &Attrs::new().set("data-testid", test_id),
        &Alert::new().variant(variant).message(message).render(),
    )
}

fn localized_sentence(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a}{}{b}", t("support.array.two_words_connector")),
        [rest @ .., last] => format!(
            "{}{}{last}",
            rest.join(&t("support.array.words_connector")),
            t("support.array.last_word_connector")
        ),
    }
}
