//! Port of `test/controllers/recurring_occurrences_controller_test.rb`: the occurrence drawer, its
//! finder and the payment actions, through the HTTP routes.

#[path = "common/p3.rs"]
mod p3;

use axum::http::StatusCode;
use feat_recurring::web::occurrences::controller::drawer_data;
use feat_recurring::web::occurrences::views::Drawer;
use kernel::db::Db;
use kernel::models::{
    AllocationSource, AllocationState, Entry, OccurrenceStatus, RecurringOccurrence,
};
use p3::*;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use uuid::Uuid;

/// The candidate scan limit the controller uses by default.
const SCAN: i64 = 200;

/// Sure's `setup`: `family_admin` with the preview flag, a bill the test creates its occurrence on.
struct Ctx {
    app: App,
    family: Uuid,
    series: Uuid,
    occurrence: RecurringOccurrence,
}

async fn setup() -> Ctx {
    let app = App::new().await;
    enable_preview(&app.db, "family_admin").await;
    let family = family_of(&app.db, "family_admin").await;
    let series = label("netflix_subscription");
    let occurrence = insert_occurrence(
        &app.db,
        family,
        series,
        days_from_now(5),
        days_from_now(5),
        "USD",
    )
    .await;
    Ctx {
        app,
        family,
        series,
        occurrence,
    }
}

/// `get recurring_occurrence_url(occurrence), headers: { "Turbo-Frame" => "drawer" }`, as HTML.
async fn drawer_html(client: &Client, id: Uuid) -> String {
    let response = client
        .get_frame(&format!("/recurring_occurrences/{id}"))
        .await;
    assert_eq!(status(&response), StatusCode::OK);
    body(response).await
}

/// The drawer's data for an occurrence, as Sure's `view_assigns`.
async fn view(db: &Db, family: Uuid, id: Uuid, search: &str) -> Drawer {
    drawer_data(db, family, clock(), id, search, SCAN)
        .await
        .expect("the drawer loads")
        .expect("the occurrence is the family's")
}

/// `family.recurring_transactions.create!` with the picker tests' dates (today, manual) and the
/// given matcher hints and dedup scope. Returns the series' first occurrence.
async fn picker_bill(
    db: &Db,
    family: Uuid,
    name: &str,
    account: Option<Uuid>,
    amount: Decimal,
    scope: &str,
    hints: Option<Value>,
) -> RecurringOccurrence {
    let series = bill(db, family, name, account, amount, |row| {
        row.next_expected_date = today();
        row.last_occurrence_date = today();
        row.anchor_date = Some(today());
        row.dedup_scope = scope.to_owned();
        if let Some(hints) = hints {
            row.matcher_hints = hints;
        }
    })
    .await;
    first_occurrence(db, series.id).await
}

/// `accounts(:depository).entries.create!(date:, amount:, currency: "USD", name:, entryable: Transaction.new)`.
async fn plain_entry(db: &Db, date: chrono::NaiveDate, amount: Decimal, name: &str) -> Entry {
    entry(db, label("depository"), date, amount, name, None, None).await
}

/// The netflix charge the allocation tests pay with.
async fn netflix_charge(db: &Db, date: chrono::NaiveDate, amount: Decimal) -> Entry {
    entry(
        db,
        label("depository"),
        date,
        amount,
        "Netflix charge",
        None,
        Some(label("netflix")),
    )
    .await
}

/// An earlier occurrence of the netflix series, 25 days back, that a test pays from.
async fn earlier_netflix(ctx: &Ctx) -> Uuid {
    insert_occurrence(
        &ctx.app.db,
        ctx.family,
        ctx.series,
        days_ago(25),
        days_ago(25),
        "USD",
    )
    .await
    .id
}

/// The credit card bill of a test's family, `accounts(:credit_card)`.
async fn credit_card_occurrence(db: &Db, family: Uuid) -> RecurringOccurrence {
    let series = bill(
        db,
        family,
        "Card Annual Fee",
        Some(label("credit_card")),
        d("95"),
        |_| {},
    )
    .await;
    first_occurrence(db, series.id).await
}

/// The number of match rejections recorded for a series and entry.
async fn rejection_count(db: &Db, series: Uuid, entry: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM recurring_match_rejections WHERE recurring_transaction_id = $1 AND entry_id = $2",
    )
    .bind(series)
    .bind(entry)
    .fetch_one(db)
    .await
    .expect("rejections counted")
}

/// The amount-left line `I18n.t("recurring_occurrences.show.amount_left", amount:)`.
fn amount_left(amount: &str) -> String {
    kernel::i18n::t_with(
        "recurring_occurrences.show.amount_left",
        &[("amount", &amount)],
    )
}

// ------------------------------------------------------------------------------------------------

#[tokio::test]
async fn show_renders_the_occurrence_dialog_in_a_single_drawer_frame() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert_eq!(count(&html, "turbo-frame#drawer"), 1);
}

#[tokio::test]
async fn the_manual_payment_form_uses_the_app_s_money_and_date_fields() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    let form = format!(
        "form[action='/recurring_occurrences/{}/allocations']",
        ctx.occurrence.id
    );
    assert!(
        count(
            &html,
            &format!(
                "{form} .form-field[data-controller~='money-field'] input[name=amount][value='15.99']"
            )
        ) >= 1
    );
    assert!(
        count(
            &html,
            &format!("{form} input.privacy-sensitive.privacy-sensitive-interactive[name=amount]")
        ) >= 1
    );
    assert!(
        count(
            &html,
            &format!("{form} select[name=currency][disabled] option[selected][value='USD']")
        ) >= 1
    );
    assert!(
        count(
            &html,
            &format!("{form} .form-field input[type=date][name=paid_on]")
        ) >= 1
    );
}

#[tokio::test]
async fn record_payment_submits_the_manual_payment_form() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    let selector = format!(
        "form[action='/recurring_occurrences/{}/allocations'] button[type=submit]",
        ctx.occurrence.id
    );
    assert!(contains_text(&html, &selector, "Record payment"));
}

#[tokio::test]
async fn the_manual_payment_steps_from_its_minimum_in_the_bill_s_currency() {
    let ctx = setup().await;
    sqlx::query("UPDATE recurring_occurrences SET currency = 'JPY' WHERE id = $1")
        .bind(ctx.occurrence.id)
        .execute(&*ctx.app.db)
        .await
        .expect("currency set");
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(
        count(
            &html,
            ".form-field[data-money-field-min-value='1.0'] input[name=amount][step='1.0']"
        ) >= 1
    );
}

#[tokio::test]
async fn the_dialog_is_left_out_of_turbo_s_page_cache_in_the_drawer_not_on_a_direct_visit() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;
    assert_eq!(
        count(&html, "turbo-frame#drawer > dialog[data-turbo-temporary]"),
        1
    );

    let response = client
        .get(&format!("/recurring_occurrences/{}", ctx.occurrence.id))
        .await;
    let html = body(response).await;
    assert_eq!(count(&html, "turbo-frame#drawer > dialog"), 1);
    assert_eq!(
        count(&html, "turbo-frame#drawer > dialog[data-turbo-temporary]"),
        0
    );
}

#[tokio::test]
async fn the_dialog_s_pause_submits_to_the_whole_page() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(
        count(
            &html,
            &format!(
                "form[action='/recurring_transactions/{}/toggle_status'] button[data-turbo-frame=_top]",
                ctx.series
            )
        ) >= 1
    );
}

#[tokio::test]
async fn view_bill_swaps_to_the_bill_s_drawer_without_a_hover_prefetch() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(
        count(
            &html,
            &format!(
                "a[href='/bills/{}?occurrence={}'][data-turbo-frame=drawer][data-turbo-prefetch=false]",
                ctx.series, ctx.occurrence.id
            )
        ) >= 1
    );
}

#[tokio::test]
async fn recurring_occurrence_feedback_is_localized_in_german() {
    let ctx = setup().await;
    set_locale(&ctx.app.db, "family_admin", "de").await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    for key in [
        "history_status.paid",
        "history_status.skipped",
        "show.paid_of",
        "show.remaining",
        "show.payments",
        "show.manual_payment",
        "show.review_heading",
        "show.find_heading",
        "show.search_all",
        "show.search_placeholder",
        "show.cant_find",
        "show.mark_paid",
        "show.mark_paid_hint",
        "show.view_bill",
        "mark_paid.success",
        "snooze.invalid_date",
        "override_amount.success",
    ] {
        let text = kernel::i18n::t_in("de", &format!("recurring_occurrences.{key}"));
        assert!(!text.is_empty(), "{key} is translated");
    }
    assert!(contains_text(&html, "p", "ausstehend"));
    assert!(contains_text(
        &html,
        "summary",
        &kernel::i18n::t_in("de", "recurring_occurrences.show.search_all")
    ));
    assert!(contains_text(
        &html,
        "a",
        &kernel::i18n::t_in("de", "recurring_occurrences.show.mark_paid")
    ));
}

#[tokio::test]
async fn the_transaction_list_leads_with_the_closest_amount_not_the_most_recent() {
    let ctx = setup().await;
    let due = ctx.occurrence.due_on;
    let exact = plain_entry(
        &ctx.app.db,
        due - chrono::Duration::days(35),
        d("15.99"),
        "Netflix charge",
    )
    .await;
    for i in 0..20 {
        plain_entry(
            &ctx.app.db,
            due - chrono::Duration::days(6 + i),
            Decimal::from(500 + i),
            &format!("Unrelated big charge {i}"),
        )
        .await;
    }
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(
        html.contains(&exact.name),
        "the transaction matching the bill amount must survive the fifteen-row cut"
    );
}

#[tokio::test]
async fn the_picker_ranks_a_payment_carrying_the_bill_s_reference_whatever_its_name_or_date() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "Strom",
        Some(label("depository")),
        d("80"),
        "ref-picker",
        Some(json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let far = entry(
        &ctx.app.db,
        label("depository"),
        days_ago(70),
        d("131.4"),
        "Example Energy",
        Some("VN 4711 Abschlag"),
        None,
    )
    .await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;

    assert!(
        drawer
            .ranked
            .iter()
            .any(|(candidate, _)| candidate.entry.id == far.id)
    );
}

#[tokio::test]
async fn searching_the_fallback_list_finds_a_payment_by_its_note() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "Strom",
        Some(label("depository")),
        d("80"),
        "ref-search",
        None,
    )
    .await;
    let entry = entry(
        &ctx.app.db,
        label("depository"),
        today(),
        d("55"),
        "Example Energy",
        Some("contract 998877"),
        None,
    )
    .await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "998877").await;

    assert!(
        drawer
            .other
            .iter()
            .any(|candidate| candidate.entry.id == entry.id)
    );
}

#[tokio::test]
async fn the_picker_s_reference_candidates_are_the_ones_nearest_the_occurrence_when_there_are_more_than_it_scans()
 {
    let ctx = App::with_scan_limit(2).await;
    enable_preview(&ctx.db, "family_admin").await;
    let family = family_of(&ctx.db, "family_admin").await;
    let occurrence = picker_bill(
        &ctx.db,
        family,
        "Strom",
        Some(label("depository")),
        d("80"),
        "ref-limit",
        Some(json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    let due = occurrence.due_on;
    entry(
        &ctx.db,
        label("depository"),
        due - chrono::Duration::days(300),
        d("80"),
        "old a",
        Some("VN 4711"),
        None,
    )
    .await;
    entry(
        &ctx.db,
        label("depository"),
        due - chrono::Duration::days(280),
        d("80"),
        "old b",
        Some("VN 4711"),
        None,
    )
    .await;
    let near = entry(
        &ctx.db,
        label("depository"),
        due.min(today()),
        d("80"),
        "near",
        Some("VN 4711"),
        None,
    )
    .await;

    let drawer = view(&ctx.db, family, occurrence.id, "").await;
    assert!(
        drawer
            .ranked
            .iter()
            .any(|(candidate, _)| candidate.entry.id == near.id)
    );

    let client = ctx.sign_in("family_admin").await;
    let html = drawer_html(&client, occurrence.id).await;
    assert!(html.contains(&near.name));
}

#[tokio::test]
async fn the_ranked_list_shows_a_reference_payment_ahead_of_better_scoring_ordinary_matches() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "Strom",
        Some(label("depository")),
        d("80"),
        "ref-rank",
        Some(json!({ "bank_reference": "VN 4711" })),
    )
    .await;
    for _ in 0..8 {
        entry(
            &ctx.app.db,
            label("depository"),
            occurrence.due_on.min(today()),
            d("80"),
            "Strom",
            None,
            None,
        )
        .await;
    }
    let reference = entry(
        &ctx.app.db,
        label("depository"),
        days_ago(60),
        d("131.4"),
        "Example Energy",
        Some("VN 4711"),
        None,
    )
    .await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;

    assert_eq!(
        drawer.ranked.first().map(|(c, _)| c.entry.id),
        Some(reference.id)
    );
}

#[tokio::test]
async fn the_suggested_payment_is_the_one_the_matcher_would_have_picked() {
    let ctx = setup().await;
    let seven_eleven = label("netflix");
    let occurrence = bill(
        &ctx.app.db,
        ctx.family,
        "7-Eleven Gold Pass",
        Some(label("depository")),
        d("6.44"),
        |row| {
            row.merchant_id = Some(seven_eleven);
            row.next_expected_date = today();
            row.dedup_scope = "gold-pass".to_owned();
        },
    )
    .await;
    let occurrence = first_occurrence(&ctx.app.db, occurrence.id).await;
    let matched = entry(
        &ctx.app.db,
        label("depository"),
        occurrence.due_on,
        d("6.44"),
        "7-ELEVEN GOLD PASS TM",
        None,
        Some(seven_eleven),
    )
    .await;
    let mut decoys = Vec::new();
    for name in ["Twitch", "Grok", "Steam"] {
        decoys.push(
            plain_entry(
                &ctx.app.db,
                occurrence.due_on,
                d("6.44"),
                &format!("{name} subscription"),
            )
            .await,
        );
    }

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;

    let ranked: Vec<Uuid> = drawer.ranked.iter().map(|(c, _)| c.entry.id).collect();
    assert_eq!(
        ranked,
        vec![matched.id],
        "only the 7-Eleven charge belongs to a 7-Eleven bill"
    );
    for decoy in &decoys {
        assert!(
            drawer.other.iter().any(|c| c.entry.id == decoy.id),
            "unrelated charges stay browsable, just not suggested"
        );
    }

    let client = ctx.app.sign_in("family_admin").await;
    let html = drawer_html(&client, occurrence.id).await;
    assert!(html.contains(&kernel::i18n::t("bills.match.same_merchant")));
    assert!(html.contains(&kernel::i18n::t("bills.match.exact_amount")));
}

#[tokio::test]
async fn a_rejected_pairing_never_returns_as_a_suggestion() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "CITY WATER",
        Some(label("depository")),
        d("80"),
        "city-water",
        None,
    )
    .await;
    let series = occurrence.recurring_transaction_id;
    let entry = entry(
        &ctx.app.db,
        label("depository"),
        occurrence.due_on,
        d("80"),
        "CITY WATER",
        None,
        None,
    )
    .await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;
    assert_eq!(
        drawer
            .ranked
            .iter()
            .map(|(c, _)| c.entry.id)
            .collect::<Vec<_>>(),
        vec![entry.id]
    );

    reject_pairing(&ctx.app.db, series, entry.id).await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;
    assert!(drawer.ranked.is_empty());
}

#[tokio::test]
async fn a_split_charge_is_still_offered_an_excluded_one_is_not() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "MORTGAGE",
        Some(label("depository")),
        d("1000"),
        "mortgage",
        None,
    )
    .await;
    let split_entry = plain_entry(&ctx.app.db, occurrence.due_on, d("1000"), "MORTGAGE").await;
    let excluded = plain_entry(&ctx.app.db, occurrence.due_on, d("1000"), "MORTGAGE").await;
    split(
        &ctx.app.db,
        &split_entry,
        &[("Interest", d("400")), ("Principal", d("600"))],
    )
    .await;
    exclude(&ctx.app.db, excluded.id).await;

    let drawer = view(&ctx.app.db, ctx.family, occurrence.id, "").await;

    assert_eq!(
        drawer
            .ranked
            .iter()
            .map(|(c, _)| c.entry.id)
            .collect::<Vec<_>>(),
        vec![split_entry.id]
    );
}

#[tokio::test]
async fn an_entry_already_allocated_to_another_bill_is_still_offered_here() {
    let ctx = setup().await;
    let first = picker_bill(
        &ctx.app.db,
        ctx.family,
        "WATSON PROPERTY",
        Some(label("depository")),
        d("500"),
        "a",
        None,
    )
    .await;
    let second = picker_bill(
        &ctx.app.db,
        ctx.family,
        "WATSON PROPERTY",
        Some(label("depository")),
        d("500"),
        "b",
        None,
    )
    .await;
    let charge = entry(
        &ctx.app.db,
        label("depository"),
        first.due_on,
        d("500"),
        "WATSON PROPERTY",
        None,
        None,
    )
    .await;
    allocate(
        &ctx.app.db,
        ctx.family,
        first.id,
        Some(charge.id),
        Some(d("200")),
        None,
    )
    .await
    .expect("the first bill takes 200");

    let drawer = view(&ctx.app.db, ctx.family, second.id, "").await;

    assert!(
        drawer.ranked.iter().any(|(c, _)| c.entry.id == charge.id),
        "the rest of that charge can still pay another bill; over-allocation is refused when it is written"
    );
}

#[tokio::test]
async fn a_transaction_another_bill_partly_uses_shows_what_is_left_of_it() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("25")).await;
    let earlier = earlier_netflix(&ctx).await;
    allocate(
        &ctx.app.db,
        ctx.family,
        earlier,
        Some(charge.id),
        Some(d("10")),
        None,
    )
    .await
    .expect("the earlier cycle takes 10");
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(has_text(&html, "span", &amount_left("$15.00")));
    assert!(
        count(
            &html,
            &format!(
                "form[action='/recurring_occurrences/{}/allocations?entry_id={}'] button:not([disabled])",
                ctx.occurrence.id, charge.id
            )
        ) >= 1
    );
}

#[tokio::test]
async fn a_transaction_other_bills_use_in_full_is_shown_but_cannot_be_linked() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("10")).await;
    let earlier = earlier_netflix(&ctx).await;
    allocate(
        &ctx.app.db,
        ctx.family,
        earlier,
        Some(charge.id),
        Some(d("10")),
        None,
    )
    .await
    .expect("the earlier cycle takes 10");
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert!(
        count(
            &html,
            &format!(
                "form[action='/recurring_occurrences/{}/allocations?entry_id={}'] button[disabled]",
                ctx.occurrence.id, charge.id
            )
        ) >= 1
    );
    assert!(has_text(
        &html,
        "span",
        &kernel::i18n::t("recurring_occurrences.show.used_up")
    ));
}

#[tokio::test]
async fn searching_looks_past_the_date_window() {
    let ctx = setup().await;
    let old = plain_entry(
        &ctx.app.db,
        ctx.occurrence.due_on - chrono::Duration::days(300),
        d("15.99"),
        "Ancient Netflix charge",
    )
    .await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = drawer_html(&client, ctx.occurrence.id).await;
    assert!(
        !html.contains(&old.name),
        "outside the window it is not offered by default"
    );

    let html = body(
        client
            .get_frame(&format!(
                "/recurring_occurrences/{}?q=Ancient",
                ctx.occurrence.id
            ))
            .await,
    )
    .await;
    assert!(
        html.contains(&old.name),
        "a search must be able to reach it"
    );
}

#[tokio::test]
async fn mark_paid_settles_the_occurrence() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .post(
            &format!("/recurring_occurrences/{}/mark_paid", ctx.occurrence.id),
            "",
        )
        .await;

    assert_eq!(location(&response), "/bills");
    let occurrence = occurrence(&ctx.app.db, ctx.occurrence.id).await;
    assert_eq!(occurrence.status, OccurrenceStatus::Paid);
    let sum: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(allocated_amount), 0) FROM recurring_allocations WHERE recurring_occurrence_id = $1",
    )
    .bind(ctx.occurrence.id)
    .fetch_one(&*ctx.app.db)
    .await
    .expect("sum");
    assert_eq!(Some(sum), occurrence.expected_amount);
}

#[tokio::test]
async fn skip_and_reopen_round_trip() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!("/recurring_occurrences/{}/skip", ctx.occurrence.id),
            "",
        )
        .await;
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Skipped
    );

    client
        .post(
            &format!("/recurring_occurrences/{}/reopen", ctx.occurrence.id),
            "",
        )
        .await;
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Scheduled
    );
}

#[tokio::test]
async fn snooze_postpones_the_effective_due_date() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &format!(
                "/recurring_occurrences/{}/snooze?until={}",
                ctx.occurrence.id,
                days_from_now(12)
            ),
            "",
        )
        .await;

    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id)
            .await
            .snoozed_until,
        Some(days_from_now(12))
    );
}

#[tokio::test]
async fn a_non_scalar_until_parameter_is_an_invalid_date_not_a_500() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .send(
            axum::http::Method::PATCH,
            &format!("/recurring_occurrences/{}/snooze", ctx.occurrence.id),
            &form(&[("until[]", &days_from_now(12).to_string())]),
            &[],
        )
        .await;

    assert!(status(&response).is_redirection());
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id)
            .await
            .snoozed_until,
        None
    );
}

#[tokio::test]
async fn override_amount_sets_and_clears_the_per_occurrence_expectation() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &format!(
                "/recurring_occurrences/{}/override_amount?amount=42.50",
                ctx.occurrence.id
            ),
            "",
        )
        .await;
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id)
            .await
            .expected_amount,
        Some(d("42.50"))
    );

    client
        .patch(
            &format!(
                "/recurring_occurrences/{}/override_amount?amount=",
                ctx.occurrence.id
            ),
            "",
        )
        .await;
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id)
            .await
            .expected_amount,
        None
    );
}

#[tokio::test]
async fn another_family_s_occurrence_is_unreachable() {
    let ctx = setup().await;
    let other_family = label("empty");
    let other_series = bill(
        &ctx.app.db,
        other_family,
        "Foreign bill",
        None,
        d("10"),
        |row| {
            row.manual = true;
        },
    )
    .await;
    let foreign = match occurrences_of(&ctx.app.db, other_series.id).await.pop() {
        Some(occurrence) => occurrence,
        None => {
            insert_occurrence(
                &ctx.app.db,
                other_family,
                other_series.id,
                today(),
                today(),
                "USD",
            )
            .await
        }
    };
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .get(&format!("/recurring_occurrences/{}", foreign.id))
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn allocating_an_entry_applies_its_amount_toward_the_occurrence() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("10")).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, charge.id
            ),
            "",
        )
        .await;

    let allocation = sole_allocation(&ctx.app.db, ctx.occurrence.id).await;
    assert_eq!(allocation.entry_id, Some(charge.id));
    assert_eq!(allocation.allocated_amount, d("10"));
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Scheduled
    );
}

#[tokio::test]
async fn a_custom_amount_records_an_entry_less_payment() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00")]),
        )
        .await;

    let allocation = sole_allocation(&ctx.app.db, ctx.occurrence.id).await;
    assert_eq!(allocation.entry_id, None);
    assert_eq!(allocation.source, AllocationSource::UserCreated);
    assert_eq!(allocation.allocated_amount, d("5"));
}

#[tokio::test]
async fn over_allocating_an_entry_is_refused_with_an_explanation() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("10")).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, charge.id
            ),
            &form(&[("amount", "25")]),
        )
        .await;

    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
    assert_eq!(
        client.alert().as_deref(),
        Some(kernel::i18n::t("recurring_allocations.over_allocation").as_str())
    );
}

#[tokio::test]
async fn linking_a_transaction_another_cycle_already_used_up_says_so() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("10")).await;
    let earlier = earlier_netflix(&ctx).await;
    allocate(
        &ctx.app.db,
        ctx.family,
        earlier,
        Some(charge.id),
        Some(d("10")),
        None,
    )
    .await
    .expect("the earlier cycle takes 10");
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, charge.id
            ),
            "",
        )
        .await;

    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
    assert_eq!(
        client.alert().as_deref(),
        Some(kernel::i18n::t("recurring_allocations.entry_exhausted").as_str())
    );
}

#[tokio::test]
async fn linking_again_a_transaction_this_cycle_already_used_up_says_it_is_on_this_bill() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("10")).await;
    let client = ctx.app.sign_in("family_admin").await;
    let path = format!(
        "/recurring_occurrences/{}/allocations?entry_id={}",
        ctx.occurrence.id, charge.id
    );
    client.post(&path, "").await;
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        1
    );

    client.post(&path, "").await;

    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        1
    );
    assert_eq!(
        client.alert().as_deref(),
        Some(kernel::i18n::t("recurring_allocations.already_allocated").as_str())
    );
}

#[tokio::test]
#[ignore = "per-account sharing (member roles and account shares) is not part of single-user RSure"]
async fn a_member_cannot_pay_a_bill_with_a_transaction_from_an_account_they_were_never_given() {
    let ctx = setup().await;
    let hidden = entry(
        &ctx.app.db,
        label("investment"),
        today(),
        d("15.99"),
        "PRIVATE BROKERAGE FEE",
        None,
        None,
    )
    .await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let response = member
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, hidden.id
            ),
            &form(&[("amount", "15.99")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
}

#[tokio::test]
async fn confirming_and_rejecting_suggestions_from_the_queue() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("15.99")).await;
    let suggestion = suggest(&ctx.app.db, ctx.family, ctx.occurrence.id, charge.id).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!("/recurring_allocations/{}/confirm", suggestion.id),
            "",
        )
        .await;
    assert_eq!(
        allocation_state(&ctx.app.db, suggestion.id).await,
        AllocationState::Confirmed
    );
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Paid
    );

    // Removed without a rejection (Unlink would record one), so the rejection asserted below comes
    // from rejecting the suggestion.
    feat_recurring::engine::allocator::Allocator::new(ctx.family, ctx.occurrence.id, clock())
        .unallocate(&ctx.app.db, suggestion.id)
        .await
        .expect("unallocated");
    let other = suggest(&ctx.app.db, ctx.family, ctx.occurrence.id, charge.id).await;
    client
        .post(&format!("/recurring_allocations/{}/reject", other.id), "")
        .await;

    assert!(!row_exists(&ctx.app.db, "recurring_allocations", other.id).await);
    assert!(rejection_count(&ctx.app.db, ctx.series, charge.id).await > 0);
}

#[tokio::test]
async fn unlinking_a_payment_reopens_an_auto_closed_occurrence() {
    let ctx = setup().await;
    let charge = netflix_charge(&ctx.app.db, today(), d("15.99")).await;
    let client = ctx.app.sign_in("family_admin").await;
    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, charge.id
            ),
            "",
        )
        .await;
    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Paid
    );

    let allocation = sole_allocation(&ctx.app.db, ctx.occurrence.id).await;
    client
        .delete(&format!("/recurring_allocations/{}", allocation.id))
        .await;

    assert_eq!(
        occurrence(&ctx.app.db, ctx.occurrence.id).await.status,
        OccurrenceStatus::Scheduled
    );
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
}

#[tokio::test]
async fn the_drawer_redirects_when_the_family_has_turned_recurring_transactions_off() {
    let ctx = setup().await;
    set_recurring_disabled(&ctx.app.db, ctx.family, true).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .get(&format!("/recurring_occurrences/{}", ctx.occurrence.id))
        .await;

    assert_eq!(location(&response), "/");
}

#[tokio::test]
#[ignore = "per-account sharing is not part of single-user RSure: an accountless bill's candidates are not narrowed by share"]
async fn an_accountless_bill_s_candidates_exclude_entries_from_unshared_accounts() {
    let ctx = setup().await;
    let occurrence = picker_bill(
        &ctx.app.db,
        ctx.family,
        "Water Utility",
        None,
        d("60"),
        "water",
        None,
    )
    .await;
    let hidden = entry(
        &ctx.app.db,
        label("investment"),
        occurrence.due_on,
        d("60"),
        "Broker service fee",
        None,
        None,
    )
    .await;
    let visible = entry(
        &ctx.app.db,
        label("depository"),
        occurrence.due_on,
        d("60"),
        "Shared checking charge",
        None,
        None,
    )
    .await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let html = drawer_html(&member, occurrence.id).await;

    assert!(
        !html.contains(&hidden.name),
        "an entry on an account never shared with the viewer must not render"
    );
    assert!(
        html.contains(&visible.name),
        "positive control: the same-shaped entry on a shared account must render"
    );
}

#[tokio::test]
#[ignore = "per-account sharing is not part of single-user RSure: usage by a bill the viewer cannot see is not hidden"]
async fn usage_by_a_bill_the_viewer_cannot_see_does_not_badge_the_transaction() {
    let ctx = setup().await;
    let visible = picker_bill(
        &ctx.app.db,
        ctx.family,
        "Gym",
        Some(label("depository")),
        d("30"),
        "visible",
        None,
    )
    .await;
    let hidden = picker_bill(
        &ctx.app.db,
        ctx.family,
        "To brokerage",
        Some(label("depository")),
        d("20"),
        "hidden",
        None,
    )
    .await;
    let charge = entry(
        &ctx.app.db,
        label("depository"),
        today(),
        d("50"),
        "Gym and brokerage",
        None,
        None,
    )
    .await;
    allocate(
        &ctx.app.db,
        ctx.family,
        hidden.id,
        Some(charge.id),
        Some(d("20")),
        None,
    )
    .await
    .expect("the hidden bill takes 20");
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let html = body(
        member
            .get_frame(&format!(
                "/recurring_occurrences/{}?q=Gym+and+brokerage",
                visible.id
            ))
            .await,
    )
    .await;

    assert!(html.contains(&charge.name));
    assert!(!has_text(&html, "span", &amount_left("$30.00")));
}

#[tokio::test]
#[ignore = "per-account sharing is not part of single-user RSure: read-only shares do not exist here"]
async fn a_read_only_account_share_cannot_mutate_an_occurrence() {
    let ctx = setup().await;
    let card = credit_card_occurrence(&ctx.app.db, ctx.family).await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let response = member
        .post(&format!("/recurring_occurrences/{}/mark_paid", card.id), "")
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(
        occurrence_status(&ctx.app.db, card.id).await,
        OccurrenceStatus::Scheduled
    );

    let response = member
        .post(&format!("/recurring_occurrences/{}/skip", card.id), "")
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);

    let response = member
        .patch(
            &format!(
                "/recurring_occurrences/{}/override_amount?amount=1",
                card.id
            ),
            "",
        )
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(occurrence(&ctx.app.db, card.id).await.expected_amount, None);

    let response = member
        .get_frame(&format!("/recurring_occurrences/{}", card.id))
        .await;
    assert_eq!(
        status(&response),
        StatusCode::OK,
        "reading the shared bill stays allowed"
    );
}

#[tokio::test]
async fn the_account_owner_still_settles_the_same_occurrence() {
    let ctx = setup().await;
    let occurrence = credit_card_occurrence(&ctx.app.db, ctx.family).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .post(
            &format!("/recurring_occurrences/{}/mark_paid", occurrence.id),
            "",
        )
        .await;

    assert_eq!(
        occurrence_status(&ctx.app.db, occurrence.id).await,
        OccurrenceStatus::Paid
    );
}

/// The stored state of an allocation.
async fn allocation_state(db: &Db, id: Uuid) -> AllocationState {
    sqlx::query_scalar("SELECT state FROM recurring_allocations WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("allocation found")
}

/// The stored status of an occurrence.
async fn occurrence_status(db: &Db, id: Uuid) -> OccurrenceStatus {
    occurrence(db, id).await.status
}

// --- The drawer's pay action (`recurring_transactions/_pay_action`) ---------------------------------

const PAY_URL: &str = "https://pay.example.com/netflix";

async fn set_series_payment(db: &Db, series: Uuid, url: Option<&str>, autopay: bool) {
    sqlx::query("UPDATE recurring_transactions SET payment_url = $2, autopay = $3 WHERE id = $1")
        .bind(series)
        .bind(url)
        .bind(autopay)
        .execute(db)
        .await
        .expect("payment set");
}

#[tokio::test]
async fn a_saved_payment_link_is_the_drawers_pay_control() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;
    set_series_payment(&ctx.app.db, ctx.series, Some(PAY_URL), false).await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert_eq!(
        count(&html, &format!("a[href='{PAY_URL}'][target='_blank']")),
        1
    );
    assert!(html.contains(&ui::i18n::t("recurring_transactions.pay_action.pay")));
}

// Autopay is information, so the saved link is a quiet control rather than the call to action.
#[tokio::test]
async fn autopay_demotes_the_saved_link_to_a_quiet_control() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;
    set_series_payment(&ctx.app.db, ctx.series, Some(PAY_URL), true).await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert_eq!(
        count(&html, &format!("a[href='{PAY_URL}'][target='_blank']")),
        1
    );
    assert!(html.contains(&ui::i18n::t("recurring_transactions.pay_action.autopay")));
}

#[tokio::test]
async fn without_a_saved_link_the_drawer_offers_no_pay_control() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;
    set_series_payment(&ctx.app.db, ctx.series, None, false).await;

    let html = drawer_html(&client, ctx.occurrence.id).await;

    assert_eq!(count(&html, "a[target='_blank']"), 0);
}
