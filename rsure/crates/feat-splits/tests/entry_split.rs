//! Port of Sure's `test/models/entry_split_test.rb`, through the service functions.

mod common;

use common::*;
use feat_splits::service::{self, SplitError, SplitPart};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

async fn setup() -> (SignedIn, Created) {
    let app = SignedIn::new().await;
    let entry = create_transaction(&app.db, "depository", "Grocery Store", 100).await;
    (app, entry)
}

async fn split_once(app: &SignedIn, entry: Uuid, parts: &[SplitPart]) -> Result<bool, SplitError> {
    service::split_once(&app.state, family_id(), entry, parts, false).await
}

async fn is_split_parent(app: &SignedIn, entry: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM entries WHERE parent_entry_id = $1)")
        .bind(entry)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn names(app: &SignedIn, entry: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM entries WHERE parent_entry_id = $1 ORDER BY name")
        .bind(entry)
        .fetch_all(&*app.db)
        .await
        .unwrap()
}

async fn splittable(app: &SignedIn, entry: Uuid) -> bool {
    let mut conn = app.db.acquire().await.unwrap();
    service::state_of(&mut conn, family_id(), entry)
        .await
        .unwrap()
        .splittable
}

#[tokio::test]
async fn split_creates_child_entries_with_correct_amounts_and_marks_parent_excluded() {
    let (app, entry) = setup().await;
    let mut groceries = part("Groceries", 70);
    groceries.category_id = Some(identify("food_and_drink"));

    let children = split(&app, entry.entry_id, &[groceries, part("Household", 30)]).await;

    assert_eq!(children.len(), 2);
    let amounts: Vec<Decimal> = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE parent_entry_id = $1 ORDER BY created_at, id",
    )
    .bind(entry.entry_id)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(amounts, [Decimal::from(70), Decimal::from(30)]);
    assert!(excluded(&app.db, entry.entry_id).await);
    assert!(is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn split_gives_each_part_the_parents_activity_label() {
    let (app, entry) = setup().await;
    sqlx::query("UPDATE transactions SET investment_activity_label = 'Dividend' WHERE id = $1")
        .bind(entry.transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();

    let children = split(
        &app,
        entry.entry_id,
        &[part("Net", 70), part("Withholding", 30)],
    )
    .await;

    let labels: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT t.investment_activity_label FROM transactions t \
         JOIN entries e ON e.entryable_id = t.id WHERE e.id = ANY($1)",
    )
    .bind(&children)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(labels, [Some("Dividend".into()), Some("Dividend".into())]);
}

#[tokio::test]
async fn split_leaves_the_parts_unlabelled_when_the_parent_has_no_activity_label() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Groceries", 70), part("Household", 30)],
    )
    .await;
    let labelled: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM transactions t JOIN entries e ON e.entryable_id = t.id \
         WHERE e.id = ANY($1) AND t.investment_activity_label IS NOT NULL",
    )
    .bind(&children)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(labelled, 0);
}

async fn locks(app: &SignedIn, entry: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT t.locked_attributes FROM transactions t JOIN entries e ON e.entryable_id = t.id \
         WHERE e.id = $1",
    )
    .bind(entry)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn split_locks_only_the_fields_a_split_sets_when_asked_to() {
    let (app, entry) = setup().await;
    let merchant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) \
         VALUES ($1, $2, 'Lock merchant', 'FamilyMerchant', now(), now())",
    )
    .bind(merchant)
    .bind(family_id())
    .execute(&*app.db)
    .await
    .unwrap();
    let mut groceries = part("Groceries", 70);
    groceries.category_id = Some(identify("food_and_drink"));
    groceries.merchant_id = Some(merchant);

    assert!(
        service::split_once(
            &app.state,
            family_id(),
            entry.entry_id,
            &[groceries, part("Household", 30)],
            true
        )
        .await
        .unwrap()
    );
    let children = children(&app.db, entry.entry_id).await;

    let mut keys: Vec<String> = locks(&app, children[0])
        .await
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(keys, ["category_id", "merchant_id"]);
    assert!(
        locks(&app, children[1])
            .await
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn split_locks_nothing_by_default() {
    let (app, entry) = setup().await;
    let mut groceries = part("Groceries", 70);
    groceries.category_id = Some(identify("food_and_drink"));
    let children = split(&app, entry.entry_id, &[groceries, part("Household", 30)]).await;
    for child in children {
        assert!(locks(&app, child).await.as_object().unwrap().is_empty());
    }
}

#[tokio::test]
async fn split_supports_a_per_split_merchant_override_falling_back_to_the_parents_merchant() {
    let (app, entry) = setup().await;
    let (parent_merchant, split_merchant) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [
        (parent_merchant, "Parent merchant"),
        (split_merchant, "Split merchant"),
    ] {
        sqlx::query(
            "INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) \
             VALUES ($1, $2, $3, 'FamilyMerchant', now(), now())",
        )
        .bind(id)
        .bind(family_id())
        .bind(name)
        .execute(&*app.db)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE transactions SET merchant_id = $2 WHERE id = $1")
        .bind(entry.transaction_id)
        .bind(parent_merchant)
        .execute(&*app.db)
        .await
        .unwrap();
    let mut groceries = part("Groceries", 70);
    groceries.merchant_id = Some(split_merchant);

    let children = split(&app, entry.entry_id, &[groceries, part("Household", 30)]).await;

    let merchants: Vec<Option<Uuid>> = futures_merchants(&app, &children).await;
    assert_eq!(merchants, [Some(split_merchant), Some(parent_merchant)]);
}

async fn futures_merchants(app: &SignedIn, entries: &[Uuid]) -> Vec<Option<Uuid>> {
    let mut merchants = Vec::new();
    for entry in entries {
        merchants.push(
            sqlx::query_scalar(
                "SELECT t.merchant_id FROM transactions t JOIN entries e ON e.entryable_id = t.id \
                 WHERE e.id = $1",
            )
            .bind(entry)
            .fetch_one(&*app.db)
            .await
            .unwrap(),
        );
    }
    merchants
}

#[tokio::test]
async fn split_supports_per_split_tags() {
    let (app, entry) = setup().await;
    let (one, two) = (identify("one"), identify("two"));
    let mut groceries = part("Groceries", 70);
    groceries.tag_ids = vec![one, two];

    let children = split(&app, entry.entry_id, &[groceries, part("Household", 30)]).await;

    let tags = |entry: Uuid| {
        let db = app.db.clone();
        async move {
            let mut tags: Vec<Uuid> = sqlx::query_scalar(
                "SELECT g.tag_id FROM taggings g JOIN entries e ON e.entryable_id = g.taggable_id \
                 WHERE g.taggable_type = 'Transaction' AND e.id = $1",
            )
            .bind(entry)
            .fetch_all(&db)
            .await
            .unwrap();
            tags.sort();
            tags
        }
    };
    let mut expected = vec![one, two];
    expected.sort();
    assert_eq!(tags(children[0]).await, expected);
    assert!(tags(children[1]).await.is_empty());
}

#[tokio::test]
async fn split_rejects_when_amounts_dont_sum_to_parent() {
    let (app, entry) = setup().await;
    let result = split_once(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 30)],
    )
    .await;
    assert!(matches!(result, Err(SplitError::Invalid(_))));
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn split_allows_mixed_positive_and_negative_amounts_that_sum_to_parent() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Main expense", 130), part("Refund", -30)],
    )
    .await;
    assert_eq!(children.len(), 2);
    let amounts: Vec<Decimal> = sqlx::query_scalar(
        "SELECT amount FROM entries WHERE parent_entry_id = $1 ORDER BY created_at, id",
    )
    .bind(entry.entry_id)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(amounts, [Decimal::from(130), Decimal::from(-30)]);
}

#[tokio::test]
async fn cannot_split_transfers() {
    let (app, entry) = setup().await;
    sqlx::query("UPDATE transactions SET kind = 'funds_movement' WHERE id = $1")
        .bind(entry.transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    assert!(!splittable(&app, entry.entry_id).await);
}

#[tokio::test]
async fn cannot_split_already_split_parent() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    assert!(!splittable(&app, entry.entry_id).await);
}

#[tokio::test]
async fn cannot_split_child_entry() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    assert!(!splittable(&app, children[0]).await);
}

#[tokio::test]
async fn unsplit_removes_children_and_restores_parent() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    assert!(excluded(&app.db, entry.entry_id).await);
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);

    assert!(
        service::unsplit_once(&app.state, family_id(), entry.entry_id)
            .await
            .unwrap()
    );

    assert!(!excluded(&app.db, entry.entry_id).await);
    assert!(children(&app.db, entry.entry_id).await.is_empty());
}

#[tokio::test]
async fn unsplit_removes_the_parts_transactions_too() {
    let (app, entry) = setup().await;
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transactions")
        .fetch_one(&*app.db)
        .await
        .unwrap();
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    service::unsplit_once(&app.state, family_id(), entry.entry_id)
        .await
        .unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transactions")
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn parent_deletion_cascades_to_children() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;

    let mut conn = app.db.acquire().await.unwrap();
    service::delete_parts_of(&mut conn, entry.entry_id)
        .await
        .unwrap();
    drop(conn);
    sqlx::query("DELETE FROM entries WHERE id = $1")
        .bind(entry.entry_id)
        .execute(&*app.db)
        .await
        .unwrap();

    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM entries WHERE id = ANY($1)")
        .bind(&children)
        .fetch_one(&*app.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn excluding_split_parents_scope_excludes_parents_with_children() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entries e WHERE e.account_id = $1 \
           AND NOT EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = e.id)",
    )
    .bind(identify("depository"))
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert!(!ids.contains(&entry.entry_id));
    assert!(ids.contains(&children[0]));
}

#[tokio::test]
async fn children_inherit_parents_account_date_and_currency() {
    let (app, entry) = setup().await;
    let children = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    let parent: (Uuid, Option<chrono::NaiveDate>, Option<String>) =
        sqlx::query_as("SELECT account_id, date, currency FROM entries WHERE id = $1")
            .bind(entry.entry_id)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    for child in children {
        let row: (Uuid, Option<chrono::NaiveDate>, Option<String>) =
            sqlx::query_as("SELECT account_id, date, currency FROM entries WHERE id = $1")
                .bind(child)
                .fetch_one(&*app.db)
                .await
                .unwrap();
        assert_eq!(row, parent);
    }
}

#[tokio::test]
async fn split_parent_and_split_child_predicates() {
    let (app, entry) = setup().await;
    let mut conn = app.db.acquire().await.unwrap();
    let before = service::state_of(&mut conn, family_id(), entry.entry_id)
        .await
        .unwrap();
    assert!(!before.parent && !before.child);
    drop(conn);

    let children = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;

    let mut conn = app.db.acquire().await.unwrap();
    let parent = service::state_of(&mut conn, family_id(), entry.entry_id)
        .await
        .unwrap();
    let child = service::state_of(&mut conn, family_id(), children[0])
        .await
        .unwrap();
    assert!(parent.parent && !parent.child);
    assert!(child.child && !child.parent);
}

#[tokio::test]
async fn split_creates_child_entries_with_excluded_true_when_specified() {
    let (app, entry) = setup().await;
    let mut first = part("Part 1", 50);
    first.excluded = true;
    let children = split(&app, entry.entry_id, &[first, part("Part 2", 50)]).await;
    assert!(excluded(&app.db, children[0]).await);
    assert!(!excluded(&app.db, children[1]).await);
}

#[tokio::test]
async fn split_once_splits_an_entry_that_is_not_yet_split() {
    let (app, entry) = setup().await;
    assert!(
        split_once(&app, entry.entry_id, &[part("A", 60), part("B", 40)])
            .await
            .unwrap()
    );
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
}

#[tokio::test]
async fn split_once_skips_an_entry_another_caller_split_in_the_meantime() {
    let (app, entry) = setup().await;
    split(&app, entry.entry_id, &[part("First", 50), part("Run", 50)]).await;

    assert!(
        !split_once(&app, entry.entry_id, &[part("Second", 100)])
            .await
            .unwrap()
    );
    assert_eq!(names(&app, entry.entry_id).await, ["First", "Run"]);
}

#[tokio::test]
async fn split_once_skips_an_entry_excluded_in_the_meantime() {
    let (app, entry) = setup().await;
    sqlx::query("UPDATE entries SET excluded = TRUE WHERE id = $1")
        .bind(entry.entry_id)
        .execute(&*app.db)
        .await
        .unwrap();
    assert!(
        !split_once(&app, entry.entry_id, &[part("A", 60), part("B", 40)])
            .await
            .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn split_once_skips_a_transaction_that_became_pending_in_the_meantime() {
    let (app, entry) = setup().await;
    sqlx::query("UPDATE transactions SET extra = '{\"plaid\": {\"pending\": true}}' WHERE id = $1")
        .bind(entry.transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    assert!(
        !split_once(&app, entry.entry_id, &[part("A", 60), part("B", 40)])
            .await
            .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn split_once_skips_a_transaction_that_became_a_transfer_in_the_meantime() {
    let (app, entry) = setup().await;
    sqlx::query("UPDATE transactions SET kind = 'funds_movement' WHERE id = $1")
        .bind(entry.transaction_id)
        .execute(&*app.db)
        .await
        .unwrap();
    assert!(
        !split_once(&app, entry.entry_id, &[part("A", 60), part("B", 40)])
            .await
            .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn resplit_replaces_the_children_of_a_split() {
    let (app, entry) = setup().await;
    split(&app, entry.entry_id, &[part("A", 60), part("B", 40)]).await;

    assert!(
        service::resplit(
            &app.state,
            family_id(),
            entry.entry_id,
            &[part("C", 30), part("D", 70)]
        )
        .await
        .unwrap()
    );
    assert_eq!(names(&app, entry.entry_id).await, ["C", "D"]);
    assert!(excluded(&app.db, entry.entry_id).await);
}

#[tokio::test]
async fn resplit_does_not_resurrect_a_split_another_caller_removed() {
    let (app, entry) = setup().await;
    split(&app, entry.entry_id, &[part("A", 60), part("B", 40)]).await;
    service::unsplit_once(&app.state, family_id(), entry.entry_id)
        .await
        .unwrap();

    assert!(
        !service::resplit(
            &app.state,
            family_id(),
            entry.entry_id,
            &[part("C", 30), part("D", 70)]
        )
        .await
        .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
    assert!(!excluded(&app.db, entry.entry_id).await);
}

#[tokio::test]
async fn unsplit_once_unsplits_once_and_then_reports_nothing_to_do() {
    let (app, entry) = setup().await;
    split(&app, entry.entry_id, &[part("A", 60), part("B", 40)]).await;

    assert!(
        service::unsplit_once(&app.state, family_id(), entry.entry_id)
            .await
            .unwrap()
    );
    assert!(
        !service::unsplit_once(&app.state, family_id(), entry.entry_id)
            .await
            .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn unsplit_once_refuses_while_a_part_is_a_confirmed_transfer_leg() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    let (transfer, _) = link_split_part_to_loan(&app.db, parts[0], "confirmed").await;

    let result = service::unsplit_once(&app.state, family_id(), entry.entry_id).await;

    assert!(matches!(result, Err(SplitError::PartTransferred)));
    assert!(is_split_parent(&app, entry.entry_id).await);
    assert!(transfer_exists(&app, transfer).await);
}

async fn transfer_exists(app: &SignedIn, transfer: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM transfers WHERE id = $1)")
        .bind(transfer)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn resplit_refuses_while_a_part_is_a_confirmed_transfer_leg() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    link_split_part_to_loan(&app.db, parts[0], "confirmed").await;

    let result = service::resplit(
        &app.state,
        family_id(),
        entry.entry_id,
        &[part("C", 30), part("D", 70)],
    )
    .await;

    assert!(matches!(result, Err(SplitError::PartTransferred)));
    assert_eq!(names(&app, entry.entry_id).await, ["Interest", "Principal"]);
}

#[tokio::test]
async fn unsplit_once_refuses_while_a_part_is_the_receiving_leg_of_a_confirmed_transfer() {
    let (app, _) = setup().await;
    let income = create_transaction(&app.db, "depository", "Refund", -100).await;
    let parts = split(&app, income.entry_id, &[part("A", -60), part("B", -40)]).await;
    let savings = create_transaction(&app.db, "investment", "Transfer out", 60).await;
    let part_transaction = transaction_of(&app.db, parts[0]).await;
    sqlx::query(
        "INSERT INTO transfers (id, inflow_transaction_id, outflow_transaction_id, status, amount, \
           created_at, updated_at) VALUES (gen_random_uuid(), $1, $2, 'confirmed', 60, now(), now())",
    )
    .bind(part_transaction)
    .bind(savings.transaction_id)
    .execute(&*app.db)
    .await
    .unwrap();

    let result = service::unsplit_once(&app.state, family_id(), income.entry_id).await;

    assert!(matches!(result, Err(SplitError::PartTransferred)));
    assert!(is_split_parent(&app, income.entry_id).await);
}

#[tokio::test]
async fn a_pending_transfer_suggestion_on_a_part_does_not_block_unsplitting() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    link_split_part_to_loan(&app.db, parts[0], "pending").await;

    assert!(
        service::unsplit_once(&app.state, family_id(), entry.entry_id)
            .await
            .unwrap()
    );
    assert!(!is_split_parent(&app, entry.entry_id).await);
}

#[tokio::test]
async fn deleting_a_split_is_refused_while_a_part_is_a_confirmed_transfer_leg() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    let (transfer, _) = link_split_part_to_loan(&app.db, parts[0], "confirmed").await;

    let mut conn = app.db.acquire().await.unwrap();
    let result = service::delete_parts_of(&mut conn, entry.entry_id).await;

    assert!(matches!(result, Err(SplitError::PartTransferred)));
    assert!(transfer_exists(&app, transfer).await);
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
}

#[tokio::test]
async fn deleting_a_split_with_only_a_pending_transfer_suggestion_on_a_part_removes_it() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    link_split_part_to_loan(&app.db, parts[0], "pending").await;

    let mut conn = app.db.acquire().await.unwrap();
    service::delete_parts_of(&mut conn, entry.entry_id)
        .await
        .unwrap();
    drop(conn);

    assert!(children(&app.db, entry.entry_id).await.is_empty());
}
