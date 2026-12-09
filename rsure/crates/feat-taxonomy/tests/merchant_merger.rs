//! Port of Sure's `test/models/merchant/merger_test.rb`.
//!
//! Skipped: "merge! points the family's rules at the target merchant" and "merge! re-takes the
//! notification baseline of an email rule matching the source merchant". Rules and notification
//! deliveries are outside WS-13 (backlog); the merge itself is covered by the other two tests.

mod common;

use common::*;
use feat_taxonomy::models::merchant_merger;

// Regression: issue #1977. Merging merchants reassigns merchant_id via update_all; without
// flagging the entries as user_modified, the next provider sync reverts the merge.
#[tokio::test]
async fn merge_flags_reassigned_transactions_as_user_modified() {
    let db = fixture_db().await;
    let family = dylan_family();
    let target = label("netflix");
    let source = label("amazon");
    let account = label("depository");
    let transaction = insert_transaction(&db, account, None, Some(source)).await;
    assert!(!entry_user_modified(&db, transaction).await);

    let merged = merchant_merger::merge(&db, family, target, &[source])
        .await
        .expect("merged");

    assert_eq!(merged, 1);
    assert_eq!(transaction_merchant(&db, transaction).await, Some(target));
    assert!(
        entry_user_modified(&db, transaction).await,
        "merged transaction's entry must be flagged so provider sync won't revert it"
    );
}

#[tokio::test]
async fn merge_does_not_touch_entries_of_unrelated_merchants() {
    let db = fixture_db().await;
    let target = label("netflix");
    let other = insert_transaction(&db, label("depository"), None, Some(target)).await;
    assert!(!entry_user_modified(&db, other).await);

    merchant_merger::merge(&db, dylan_family(), target, &[label("amazon")])
        .await
        .expect("merged");

    assert!(
        !entry_user_modified(&db, other).await,
        "transactions already on the target are untouched"
    );
}
