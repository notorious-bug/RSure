//! The trade rows of the account activity feed (Sure's `trades/_trade.html.erb`). The feed is
//! feat-entries', which cannot read trades, so it asks for each `Trade` entry's markup through the
//! activity-row hook this crate fills.

use chrono::NaiveDate;
use kernel::AppState;
use kernel::hooks::ActivityRowContext;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::pill::Pill;
use ui::ds::simple::FilledIcon;
use ui::html::{Html, escape};
use ui::i18n::t;

/// The entry's name, date, amount, currency and exclusion, with the trade's activity label and the
/// security's ticker.
type TradeRow = (
    String,
    NaiveDate,
    Decimal,
    String,
    bool,
    Option<String>,
    String,
);

pub async fn render(state: AppState, context: ActivityRowContext) -> anyhow::Result<String> {
    let row: Option<TradeRow> = sqlx::query_as(
        "SELECT e.name, e.date, e.amount, e.currency, e.excluded, tr.investment_activity_label, \
           s.ticker \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN trades tr ON tr.id = e.entryable_id \
         JOIN securities s ON s.id = tr.security_id \
         WHERE e.id = $1 AND e.account_id = $2 AND a.family_id = $3 AND e.entryable_type = 'Trade'",
    )
    .bind(context.entry_id)
    .bind(context.account_id)
    .bind(context.family_id)
    .fetch_optional(&state.db)
    .await?;
    let Some((name, date, amount, currency, excluded, activity_label, ticker)) = row else {
        return Ok(String::new());
    };

    let scheduled = date > context.today;
    let state_class = if excluded {
        "text-secondary bg-surface-inset"
    } else {
        "text-primary"
    };
    // Sure's `entry.amount.negative?` is green: money in reads positive on the row.
    let amount_class = if amount < Decimal::ZERO {
        " text-success"
    } else {
        ""
    };
    let entry = context.entry_id;
    let trade = context.entryable_id;

    let icon = FilledIcon::new()
        .variant("text")
        .text(&ticker)
        .size("lg")
        .rounded()
        .render();
    let badge = activity_badge(activity_label.as_deref());
    let link = format!(
        "<a href=\"/entries/{entry}\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" \
         data-clickable-row-target=\"link\" class=\"hover:underline\">{}</a>",
        escape(&name)
    );
    let scheduled_pill = if scheduled {
        let pill = Pill::new()
            .label(&t("trades.trade.scheduled"))
            .tone("gray")
            .marker(false)
            .icon("calendar")
            .title(&t("trades.trade.scheduled_tooltip"))
            .render();
        format!(
            "<div class=\"flex items-center gap-1 flex-shrink-0\">{}</div>",
            pill.0
        )
    } else {
        String::new()
    };
    let amount_text = Money::try_new(-amount, &currency)
        .map(|money| money.format())
        .unwrap_or_else(|_| (-amount).to_string());

    Ok(format!(
        "<turbo-frame id=\"entry_{entry}\"><turbo-frame id=\"trade_{trade}\">\
         <div class=\"group grid grid-cols-12 items-center {state_class} text-sm font-medium p-4\" \
         data-controller=\"clickable-row\" data-action=\"click->clickable-row#open\">\
         <div class=\"col-span-8 flex items-center gap-4\"><div class=\"max-w-full\">\
         <div class=\"flex items-center gap-3 lg:gap-4 min-w-0\">\
         <div class=\"hidden lg:flex\">{}</div>\
         <div class=\"flex lg:hidden\">{}</div>\
         <div class=\"truncate flex-shrink\">{link}</div>{scheduled_pill}\
         </div></div></div>\
         <div class=\"hidden lg:flex col-span-2 items-center\">{}</div>\
         <div class=\"shrink-0 col-span-4 lg:col-span-2 ml-auto flex items-center justify-end gap-2\">\
         <p class=\"privacy-sensitive{amount_class}\">{}</p>\
         </div></div></turbo-frame></turbo-frame>",
        icon.0,
        badge.0,
        badge.0,
        escape(&amount_text),
    ))
}

/// The activity label as a non-interactive pill, toned as Sure's `investment_activity/_badge`. The
/// label's wording comes from the locale when it has one.
fn activity_badge(label: Option<&str>) -> Html {
    let Some(label) = label.filter(|label| !label.is_empty()) else {
        return Pill::new()
            .label(&t("transactions.show.activity_type"))
            .tone("gray")
            .marker(false)
            .show_dot(false)
            .icon("tag")
            .render();
    };
    let key = label
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_");
    let wording = kernel::i18n::t_or(&format!("transactions.activity_labels.{key}"), label);
    let tone = match label {
        "Buy" | "Reinvestment" => "indigo",
        "Sell" => "red",
        "Dividend" | "Interest" => "green",
        "Contribution" => "violet",
        "Withdrawal" => "amber",
        _ => "gray",
    };
    Pill::new()
        .label(&wording)
        .tone(tone)
        .marker(false)
        .show_dot(false)
        .render()
}
