//! Port of `test/controllers/recurring_allocations_controller_test.rb`: recording, linking and
//! removing payments, and the suggestion queue, through the HTTP routes.

#[path = "common/p3.rs"]
mod p3;

use axum::http::StatusCode;
use kernel::models::{AllocationState, RecurringOccurrence};
use p3::*;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Sure's `setup`: `family_admin` with the preview flag, and the card's annual fee bill.
struct Ctx {
    app: App,
    family: Uuid,
    occurrence: RecurringOccurrence,
}

async fn setup() -> Ctx {
    let app = App::new().await;
    enable_preview(&app.db, "family_admin").await;
    let family = family_of(&app.db, "family_admin").await;
    // credit_card is shared read-only with family_member in the fixtures, so this series is
    // visible to them but must never be mutable by them.
    let series = bill(
        &app.db,
        family,
        "Card Annual Fee",
        Some(label("credit_card")),
        d("95"),
        |row| {
            row.next_expected_date = today();
            row.last_occurrence_date = today();
            row.anchor_date = Some(today());
        },
    )
    .await;
    let occurrence = first_occurrence(&app.db, series.id).await;
    Ctx {
        app,
        family,
        occurrence,
    }
}

/// The card's bill of a test, due today, under the family.
async fn card_bill(
    db: &kernel::db::Db,
    family: Uuid,
    name: &str,
    amount: Decimal,
) -> RecurringOccurrence {
    let series = bill(
        db,
        family,
        name,
        Some(label("credit_card")),
        amount,
        |row| {
            row.next_expected_date = today();
            row.last_occurrence_date = today();
            row.anchor_date = Some(today());
        },
    )
    .await;
    first_occurrence(db, series.id).await
}

#[tokio::test]
async fn allocation_writes_redirect_when_the_family_has_turned_recurring_transactions_off() {
    let ctx = setup().await;
    set_recurring_disabled(&ctx.app.db, ctx.family, true).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00")]),
        )
        .await;

    assert_eq!(location(&response), "/");
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
}

#[tokio::test]
#[ignore = "per-account sharing is not part of single-user RSure: read-only shares do not exist here"]
async fn a_read_only_account_share_cannot_record_a_payment() {
    let ctx = setup().await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let response = member
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00")]),
        )
        .await;

    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0
    );
}

#[tokio::test]
#[ignore = "per-account sharing is not part of single-user RSure: read-only shares do not exist here"]
async fn a_read_only_account_share_cannot_unlink_confirm_or_reject_an_allocation() {
    let ctx = setup().await;
    let charge = entry(
        &ctx.app.db,
        label("credit_card"),
        today(),
        d("95"),
        "ANNUAL FEE",
        None,
        None,
    )
    .await;
    let suggestion = suggest(&ctx.app.db, ctx.family, ctx.occurrence.id, charge.id).await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    let response = member
        .post(
            &format!("/recurring_allocations/{}/confirm", suggestion.id),
            "",
        )
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert_eq!(
        allocation_state(&ctx.app.db, suggestion.id).await,
        AllocationState::Suggested
    );

    let response = member
        .post(
            &format!("/recurring_allocations/{}/reject", suggestion.id),
            "",
        )
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert!(row_exists(&ctx.app.db, "recurring_allocations", suggestion.id).await);

    let response = member
        .delete(&format!("/recurring_allocations/{}", suggestion.id))
        .await;
    assert_eq!(status(&response), StatusCode::NOT_FOUND);
    assert!(row_exists(&ctx.app.db, "recurring_allocations", suggestion.id).await);
}

#[tokio::test]
async fn the_account_owner_records_the_same_payment() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00")]),
        )
        .await;

    assert_eq!(location(&response), "/bills");
    assert_eq!(
        sole_allocation(&ctx.app.db, ctx.occurrence.id)
            .await
            .allocated_amount,
        d("5")
    );
}

#[tokio::test]
async fn a_valid_paid_on_records_the_payment_on_that_date() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;
    let paid = days_ago(3);

    let response = client
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00"), ("paid_on", &paid.to_string())]),
        )
        .await;

    assert_eq!(location(&response), "/bills");
    assert_eq!(
        sole_allocation(&ctx.app.db, ctx.occurrence.id)
            .await
            .paid_on,
        Some(paid)
    );
}

#[tokio::test]
async fn a_malformed_paid_on_is_rejected_instead_of_being_recorded_as_today() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .post(
            &format!("/recurring_occurrences/{}/allocations", ctx.occurrence.id),
            &form(&[("amount", "5.00"), ("paid_on", "not-a-date")]),
        )
        .await;

    assert_eq!(location(&response), "/bills");
    assert!(client.alert().is_some(), "the refusal says why");
    assert_eq!(
        allocations_of(&ctx.app.db, ctx.occurrence.id).await.len(),
        0,
        "a nil-cast date would have silently defaulted the payment to today"
    );
}

#[tokio::test]
async fn paying_with_a_part_of_a_split_whose_original_charge_already_pays_a_bill_says_why() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;
    let parent = entry(
        &ctx.app.db,
        label("credit_card"),
        today(),
        d("95"),
        "Card Annual Fee",
        None,
        None,
    )
    .await;
    let children = split(
        &ctx.app.db,
        &parent,
        &[("Fee", d("60")), ("Insurance", d("35"))],
    )
    .await;
    let child = &children[0];
    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                ctx.occurrence.id, parent.id
            ),
            "",
        )
        .await;

    let other = card_bill(&ctx.app.db, ctx.family, "Card Insurance", d("35")).await;
    client
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                other.id, child.id
            ),
            "",
        )
        .await;

    assert_eq!(
        client.alert().as_deref(),
        Some(kernel::i18n::t("recurring_allocations.split_counterpart_allocated").as_str())
    );
    assert!(allocations_of(&ctx.app.db, other.id).await.is_empty());
}

#[tokio::test]
async fn allocation_feedback_is_available_in_german() {
    kernel::i18n::ensure_loaded();
    let expected = [
        (
            "recurring_allocations.over_allocation",
            "Damit würdest du mehr als den Transaktionsbetrag zuordnen.",
        ),
        (
            "recurring_allocations.missing_rate",
            "Kein Wechselkurs verfügbar. Gib den Betrag manuell ein.",
        ),
        (
            "recurring_allocations.already_allocated",
            "Diese Transaktion ist dieser Rechnung bereits zugeordnet",
        ),
        (
            "recurring_allocations.invalid",
            "Die Zahlung konnte nicht erfasst werden",
        ),
        ("recurring_allocations.create.success", "Zahlung zugeordnet"),
        (
            "recurring_allocations.destroy.success",
            "Zahlungszuordnung entfernt",
        ),
        (
            "recurring_allocations.confirm.success",
            "Zahlung der Rechnung zugeordnet",
        ),
        (
            "recurring_allocations.reject.success",
            "Vorschlag abgelehnt. Diese Transaktion wird für diese Rechnung nicht mehr vorgeschlagen.",
        ),
    ];

    for (key, translation) in expected {
        assert_eq!(kernel::i18n::t_in("de", key), translation, "{key}");
    }
}

#[tokio::test]
#[ignore = "per-account annotate permission is not part of single-user RSure: the categorize-on-confirm check for a read-only member is dropped"]
async fn confirming_a_suggestion_on_an_account_less_bill_categorizes_the_transaction_only_for_someone_who_may_annotate_it()
 {
    let ctx = setup().await;
    let category = insert_category(&ctx.app.db, ctx.family, "Card fees").await;
    let series = bill(
        &ctx.app.db,
        ctx.family,
        "Card Annual Fee",
        None,
        d("95"),
        |row| {
            row.category_id = Some(category);
            row.next_expected_date = today();
            row.last_occurrence_date = today();
            row.anchor_date = Some(today());
        },
    )
    .await;
    let occurrence = first_occurrence(&ctx.app.db, series.id).await;
    let charge = entry(
        &ctx.app.db,
        label("credit_card"),
        today(),
        d("95"),
        "ANNUAL FEE",
        None,
        None,
    )
    .await;
    let suggestion = suggest(&ctx.app.db, ctx.family, occurrence.id, charge.id).await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    member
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
        transaction_category(&ctx.app.db, charge.entryable_id.expect("a transaction")).await,
        None
    );
}

#[tokio::test]
#[ignore = "per-account annotate permission is not part of single-user RSure: linking a read-only member's payment does not skip categorize"]
async fn linking_a_payment_categorizes_the_transaction_only_for_someone_who_may_annotate_it() {
    let ctx = setup().await;
    let category = insert_category(&ctx.app.db, ctx.family, "Card fees").await;
    let series = bill(
        &ctx.app.db,
        ctx.family,
        "Card Annual Fee",
        None,
        d("95"),
        |row| {
            row.category_id = Some(category);
            row.next_expected_date = today();
            row.last_occurrence_date = today();
            row.anchor_date = Some(today());
        },
    )
    .await;
    let occurrence = first_occurrence(&ctx.app.db, series.id).await;
    let charge = entry(
        &ctx.app.db,
        label("credit_card"),
        today(),
        d("95"),
        "ANNUAL FEE",
        None,
        None,
    )
    .await;
    enable_preview(&ctx.app.db, "family_member").await;
    let member = ctx.app.sign_in("family_member").await;

    member
        .post(
            &format!(
                "/recurring_occurrences/{}/allocations?entry_id={}",
                occurrence.id, charge.id
            ),
            "",
        )
        .await;

    assert_eq!(allocations_of(&ctx.app.db, occurrence.id).await.len(), 1);
    assert_eq!(
        transaction_category(&ctx.app.db, charge.entryable_id.expect("a transaction")).await,
        None
    );
}

/// The stored state of an allocation.
async fn allocation_state(db: &kernel::db::Db, id: Uuid) -> AllocationState {
    sqlx::query_scalar("SELECT state FROM recurring_allocations WHERE id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .expect("allocation found")
}

/// The category a transaction holds.
async fn transaction_category(db: &kernel::db::Db, transaction: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(transaction)
        .fetch_one(db)
        .await
        .expect("transaction found")
}

/// `family.categories.create!(name:, color:, lucide_icon:)`: returns the category id.
async fn insert_category(db: &kernel::db::Db, family: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (id, family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, $2, $3, '#e99537', 'shapes', now(), now()) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(family)
    .bind(name)
    .fetch_one(db)
    .await
    .expect("category inserted")
}
