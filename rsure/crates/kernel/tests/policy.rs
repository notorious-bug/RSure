//! Ported from Sure's `test/policies/family_policy_test.rb` and `user_policy_test.rb`.
//! The account-sharing and SSO policy tests are not ported: neither feature is in RSure.

use kernel::models::User;
use kernel::policy::{FamilyPolicy, UserPolicy, same_family};
use kernel::test_support::{self, identify};

async fn user(db: &kernel::db::Db, label: &str) -> User {
    sqlx::query_as("SELECT * FROM users WHERE id = $1")
        .bind(identify(label))
        .fetch_one(db)
        .await
        .unwrap()
}

async fn make(db: &kernel::db::Db, label: &str, role: &str) -> User {
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(identify(label))
        .bind(role)
        .execute(db)
        .await
        .unwrap();
    user(db, label).await
}

#[tokio::test]
async fn family_policy_only_a_super_admin_can_destroy_a_family() {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let super_admin = user(&db, "sure_support_staff").await;
    let regular = make(&db, "family_member", "member").await;

    assert!(FamilyPolicy::destroy(Some(&super_admin)));
    assert!(!FamilyPolicy::destroy(Some(&regular)));
    assert!(!FamilyPolicy::destroy(None));
}

#[tokio::test]
async fn user_policy_is_for_super_admins_and_never_lets_one_destroy_themselves() {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let super_admin = make(&db, "family_admin", "super_admin").await;
    let regular = make(&db, "family_member", "member").await;
    let other = make(&db, "sure_support_staff", "member").await;

    assert!(UserPolicy::index(Some(&super_admin)));
    assert!(!UserPolicy::index(Some(&regular)));
    assert!(!UserPolicy::index(None));
    assert!(UserPolicy::update(Some(&super_admin)));
    assert!(!UserPolicy::update(Some(&regular)));
    assert!(!UserPolicy::update(None));
    assert!(UserPolicy::destroy(Some(&super_admin), &regular));
    assert!(!UserPolicy::destroy(Some(&super_admin), &super_admin));
    assert!(!UserPolicy::destroy(Some(&regular), &other));
    assert!(!UserPolicy::destroy(None, &regular));
}

#[tokio::test]
async fn a_user_belongs_to_their_own_family_only() {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let member = user(&db, "family_member").await;
    let outsider = user(&db, "sure_support_staff").await;

    assert!(same_family(&member, member.family_id));
    assert!(!same_family(&member, outsider.family_id));
}
