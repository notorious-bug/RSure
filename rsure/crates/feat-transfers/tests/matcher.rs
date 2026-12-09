//! Port of Sure's `test/models/transfer/matcher_test.rb`.
//!
//! Tests marked `#[ignore = "needs model.rs from task A"]` save a transfer through `model.rs`, which
//! is `todo!()` in this worktree; the lead un-ignores them after the merge.

mod common_b;

use common_b::*;
use feat_transfers::matcher::{ErrorCode, Link, Matcher};
use kernel::db::Db;
use uuid::Uuid;

struct Accounts {
    checking: Uuid,
    card: Uuid,
    loan: Uuid,
    investment: Uuid,
}

fn accounts() -> Accounts {
    Accounts {
        checking: label("depository"),
        card: label("credit_card"),
        loan: label("loan"),
        investment: label("investment"),
    }
}

async fn code_of<T: std::fmt::Debug>(
    result: Result<T, feat_transfers::matcher::MatcherError>,
) -> ErrorCode {
    result.expect_err("the match is refused").code
}

#[tokio::test]
#[ignore = "needs model.rs from task A"]
async fn matches_an_outflow_with_an_existing_opposite_transaction() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "250").await;
    let inflow = tx(&db, a.card, days_ago(2), "-250").await;

    let link = Matcher::new(outflow.transaction)
        .match_with(&db, inflow.transaction, false)
        .await
        .expect("matched");
    let Link::Saved(transfer) = link else {
        panic!("a saved transfer")
    };

    assert_eq!(transfer.outflow_transaction_id, outflow.transaction);
    assert_eq!(transfer.inflow_transaction_id, inflow.transaction);
    assert_eq!(transfer.amount, rust_decimal::Decimal::from(250));
    assert_eq!(kind_of(&db, outflow.transaction).await, "cc_payment");
    assert_eq!(kind_of(&db, inflow.transaction).await, "funds_movement");
}

#[tokio::test]
#[ignore = "needs model.rs from task A"]
async fn matches_from_the_inflow_side_too() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "80").await;
    let inflow = tx(&db, a.card, today(), "-80").await;

    let Link::Saved(transfer) = Matcher::new(inflow.transaction)
        .match_with(&db, outflow.transaction, false)
        .await
        .expect("matched")
    else {
        panic!("a saved transfer")
    };
    assert_eq!(transfer.outflow_transaction_id, outflow.transaction);
    assert_eq!(transfer.inflow_transaction_id, inflow.transaction);
}

#[tokio::test]
#[ignore = "needs model.rs from task A"]
async fn creates_the_missing_counterpart_in_a_target_account() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, days_ago(3), "289.60").await;

    let Link::Saved(transfer) = Matcher::new(outflow.transaction)
        .match_to_account(&db, a.loan, false)
        .await
        .expect("matched")
    else {
        panic!("a saved transfer")
    };

    let counterpart: (Uuid, rust_decimal::Decimal, Option<chrono::NaiveDate>, Option<String>, bool) =
        sqlx::query_as(
            "SELECT entries.account_id, entries.amount, entries.date, entries.name, entries.user_modified \
             FROM entries WHERE entries.entryable_id = $1",
        )
        .bind(transfer.inflow_transaction_id)
        .fetch_one(&*db)
        .await
        .expect("counterpart");
    let (account_id, amount, date, name, user_modified) = counterpart;
    assert_eq!(account_id, a.loan);
    assert_eq!(amount, rust_decimal::Decimal::new(-28960, 2));
    assert_eq!(date, Some(days_ago(3)));
    let loan_name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(a.loan)
        .fetch_one(&*db)
        .await
        .expect("loan name");
    assert_eq!(
        name.as_deref(),
        Some(format!("Transfer to {loan_name}").as_str())
    );
    assert!(user_modified);
    assert_eq!(kind_of(&db, outflow.transaction).await, "loan_payment");
}

#[tokio::test]
#[ignore = "needs model.rs from task A"]
async fn sets_the_investment_contributions_category_on_an_uncategorized_outflow() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "500").await;

    Matcher::new(outflow.transaction)
        .match_to_account(&db, a.investment, false)
        .await
        .expect("matched");

    assert_eq!(
        kind_of(&db, outflow.transaction).await,
        "investment_contribution"
    );
    let category: Option<Uuid> =
        sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
            .bind(outflow.transaction)
            .fetch_one(&*db)
            .await
            .expect("category");
    assert!(
        category.is_some(),
        "the investment contributions category is set"
    );
}

#[tokio::test]
#[ignore = "needs model.rs from task A"]
async fn keeps_a_category_the_user_already_set() {
    let db = fixture_db().await;
    let a = accounts();
    let category = label("food_and_drink");
    let outflow = tx_cat(&db, a.checking, today(), "500", category).await;

    Matcher::new(outflow.transaction)
        .match_to_account(&db, a.investment, false)
        .await
        .expect("matched");

    let after: Option<Uuid> =
        sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
            .bind(outflow.transaction)
            .fetch_one(&*db)
            .await
            .expect("category");
    assert_eq!(after, Some(category));
}

#[tokio::test]
async fn dry_run_validates_without_saving() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "40").await;
    let transfers_before = transfer_count(&db).await;
    let entries_before = entry_count(&db).await;

    let link = Matcher::new(outflow.transaction)
        .match_to_account(&db, a.loan, true)
        .await
        .expect("the dry run passes");

    assert!(
        matches!(link, Link::Draft(_)),
        "a draft, not a saved transfer"
    );
    assert_eq!(transfer_count(&db).await, transfers_before);
    assert_eq!(entry_count(&db).await, entries_before);
    assert_eq!(kind_of(&db, outflow.transaction).await, "standard");
}

async fn entry_count(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM entries")
        .fetch_one(db)
        .await
        .expect("count")
}

#[tokio::test]
async fn rejects_a_counterpart_that_is_not_a_match_candidate() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;
    let wrong_amount = tx(&db, a.card, today(), "-99").await;
    let too_far = tx(&db, a.card, days_ago(40), "-100").await;

    for counterpart in [wrong_amount, too_far] {
        let error = code_of(
            Matcher::new(outflow.transaction)
                .match_with(&db, counterpart.transaction, false)
                .await,
        )
        .await;
        assert_eq!(error, ErrorCode::NotACandidate);
    }
    assert!(
        transfer_id_for_outflow(&db, outflow.transaction)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn refuses_a_transaction_that_is_already_in_a_transfer_including_a_pending_auto_match() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;
    let inflow = tx(&db, a.card, today(), "-100").await;
    insert_transfer(&db, inflow.transaction, outflow.transaction, "pending").await;

    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_to_account(&db, a.loan, false)
            .await,
    )
    .await;
    assert_eq!(error, ErrorCode::AlreadyLinked);
}

#[tokio::test]
async fn refuses_a_transaction_another_match_linked_after_it_was_loaded() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;
    let inflow = tx(&db, a.card, today(), "-100").await;
    // Another match linked the pair after this one was chosen.
    insert_transfer(&db, inflow.transaction, outflow.transaction, "confirmed").await;
    let transfers_before = transfer_count(&db).await;

    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_to_account(&db, a.loan, false)
            .await,
    )
    .await;

    assert_eq!(error, ErrorCode::AlreadyLinked);
    assert_eq!(transfer_count(&db).await, transfers_before);
}

#[tokio::test]
#[ignore = "Ruby query instrumentation (ActiveSupport notifications); the lock order is fixed in lock_and_reload"]
async fn locks_both_transactions_before_saving_the_transfer() {}

#[tokio::test]
async fn checks_the_transaction_as_committed_not_as_it_was_loaded() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;
    exclude(&db, outflow).await;
    let transfers_before = transfer_count(&db).await;

    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_to_account(&db, a.loan, false)
            .await,
    )
    .await;

    assert_eq!(error, ErrorCode::ExcludedTransaction);
    assert_eq!(transfer_count(&db).await, transfers_before);
}

#[tokio::test]
async fn re_checks_the_pair_against_the_counterparts_committed_amount() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;
    let inflow = tx(&db, a.card, today(), "-100").await;
    // The counterpart's amount changed after the pair was chosen.
    sqlx::query("UPDATE entries SET amount = -250 WHERE entryable_id = $1")
        .bind(inflow.transaction)
        .execute(&*db)
        .await
        .expect("amount changed");
    let transfers_before = transfer_count(&db).await;

    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_with(&db, inflow.transaction, false)
            .await,
    )
    .await;

    assert_eq!(error, ErrorCode::NotACandidate);
    assert_eq!(transfer_count(&db).await, transfers_before);
}

#[tokio::test]
async fn refuses_excluded_and_split_transactions() {
    let db = fixture_db().await;
    let a = accounts();
    let excluded = tx(&db, a.checking, today(), "100").await;
    exclude(&db, excluded).await;
    let error = code_of(
        Matcher::new(excluded.transaction)
            .match_to_account(&db, a.loan, false)
            .await,
    )
    .await;
    assert_eq!(error, ErrorCode::ExcludedTransaction);

    let split = tx(&db, a.checking, today(), "100").await;
    let child = tx(&db, a.checking, today(), "40").await;
    sqlx::query("UPDATE entries SET parent_entry_id = $2 WHERE id = $1")
        .bind(child.entry)
        .bind(split.entry)
        .execute(&*db)
        .await
        .expect("split child");
    let error = code_of(
        Matcher::new(split.transaction)
            .match_to_account(&db, a.loan, false)
            .await,
    )
    .await;
    assert_eq!(error, ErrorCode::SplitTransaction);
}

#[tokio::test]
async fn refuses_the_transactions_own_account_and_another_familys_account() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "100").await;

    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_to_account(&db, a.checking, false)
            .await,
    )
    .await;
    assert_eq!(error, ErrorCode::SameAccount);

    let elsewhere: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, balance, currency, created_at, updated_at) \
         VALUES ($1, 'Elsewhere', 0, 'USD', now(), now()) RETURNING id",
    )
    .bind(label("empty"))
    .fetch_one(&*db)
    .await
    .expect("other family's account");
    let error = code_of(
        Matcher::new(outflow.transaction)
            .match_to_account(&db, elsewhere, false)
            .await,
    )
    .await;
    assert_eq!(error, ErrorCode::AccountNotFound);
}

#[tokio::test]
async fn does_not_offer_split_children_as_candidates_or_candidates_for_one() {
    let db = fixture_db().await;
    let a = accounts();
    // The parent is excluded, as Sure's split! leaves it, and its two children carry it as parent.
    let parent = tx(&db, a.card, today(), "-100").await;
    exclude(&db, parent).await;
    let part_a = tx(&db, a.card, today(), "-60").await;
    let part_b = tx(&db, a.card, today(), "-40").await;
    for part in [part_a, part_b] {
        sqlx::query("UPDATE entries SET parent_entry_id = $2 WHERE id = $1")
            .bind(part.entry)
            .bind(parent.entry)
            .execute(&*db)
            .await
            .expect("split child");
    }
    let outflow = tx(&db, a.checking, today(), "60").await;

    let mut conn = conn(&db).await;
    assert!(
        Matcher::new(outflow.transaction)
            .candidates(&mut conn, 30)
            .await
            .expect("candidates")
            .is_empty()
    );
    assert!(
        Matcher::new(part_a.transaction)
            .candidates(&mut conn, 30)
            .await
            .expect("candidates")
            .is_empty()
    );
}

#[tokio::test]
async fn lists_candidates_with_the_manual_dialogs_30_day_window() {
    let db = fixture_db().await;
    let a = accounts();
    let outflow = tx(&db, a.checking, today(), "75").await;
    let near = tx(&db, a.card, days_ago(20), "-75").await;
    tx(&db, a.card, days_ago(45), "-75").await;

    let mut conn = conn(&db).await;
    let ids: Vec<Uuid> = Matcher::new(outflow.transaction)
        .candidates(&mut conn, 30)
        .await
        .expect("candidates")
        .into_iter()
        .map(|row| row.inflow_transaction_id)
        .collect();

    assert_eq!(ids, vec![near.transaction]);
}
