//! Advisory locks as Sure takes them (`pg_advisory_xact_lock` with Sure's namespaces and keys).

use kernel::db::{self, lock_namespace};
use kernel::test_support;

#[test]
fn digest_keys_equal_the_ones_ruby_computes() {
    // Digest::SHA1.hexdigest(text).to_i(16) % (2**63), computed by Ruby 3.4 in the reference container.
    assert_eq!(
        db::digest_lock_key("goal_accounts:whole_account:7f2c"),
        1_444_590_553_027_531_382
    );
    assert_eq!(
        db::digest_lock_key("auto_match_transfers:abc"),
        1_930_477_601_253_969_986
    );
}

#[tokio::test]
async fn a_text_lock_is_held_until_the_transaction_ends() {
    let db = test_support::test_db().await;
    let mut holder = db.begin().await.unwrap();
    db::advisory_xact_lock(&mut holder, lock_namespace::RULE_POSITION, "family-1")
        .await
        .unwrap();

    let mut other = db.begin().await.unwrap();
    let while_held =
        db::try_advisory_xact_lock(&mut other, lock_namespace::RULE_POSITION, "family-1")
            .await
            .unwrap();
    let another_key =
        db::try_advisory_xact_lock(&mut other, lock_namespace::RULE_POSITION, "family-2")
            .await
            .unwrap();
    let another_namespace =
        db::try_advisory_xact_lock(&mut other, lock_namespace::PAGE_CACHE, "family-1")
            .await
            .unwrap();
    other.rollback().await.unwrap();
    holder.commit().await.unwrap();
    let mut after = db.begin().await.unwrap();
    let after_release =
        db::try_advisory_xact_lock(&mut after, lock_namespace::RULE_POSITION, "family-1")
            .await
            .unwrap();

    assert!(!while_held);
    assert!(another_key);
    assert!(another_namespace);
    assert!(after_release);
}

#[tokio::test]
async fn a_bigint_lock_excludes_the_same_key_only() {
    let db = test_support::test_db().await;
    let key = db::digest_lock_key("auto_match_transfers:abc");
    let mut holder = db.begin().await.unwrap();
    assert!(
        db::try_advisory_xact_lock_bigint(&mut holder, key)
            .await
            .unwrap()
    );

    let mut other = db.begin().await.unwrap();
    let same = db::try_advisory_xact_lock_bigint(&mut other, key)
        .await
        .unwrap();
    let different = db::try_advisory_xact_lock_bigint(&mut other, db::FIRST_USER_ROLE_LOCK_KEY)
        .await
        .unwrap();

    assert!(!same);
    assert!(different);
}

#[tokio::test]
async fn locks_taken_the_blocking_way_succeed_and_conflict_with_the_try_form() {
    let db = test_support::test_db().await;
    let mut holder = db.begin().await.unwrap();
    db::advisory_xact_lock_bigint(&mut holder, db::FIRST_USER_ROLE_LOCK_KEY)
        .await
        .unwrap();
    db::advisory_xact_lock_ints(&mut holder, lock_namespace::RECURRING_ENTRY, 7)
        .await
        .unwrap();

    let mut other = db.begin().await.unwrap();

    assert!(
        !db::try_advisory_xact_lock_bigint(&mut other, db::FIRST_USER_ROLE_LOCK_KEY)
            .await
            .unwrap()
    );
}
