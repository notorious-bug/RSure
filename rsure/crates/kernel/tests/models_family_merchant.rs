//! Port of `test/models/family_merchant_test.rb`. The logo tests (uploads, variants, purge)
//! need file attachments, which are in the backlog.

use std::time::Duration;

use kernel::models::{FamilyMerchant, Merchant, MerchantType};
use kernel::test_support::{self, TestDb, identify};

const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    db
}

fn family() -> uuid::Uuid {
    identify("dylan_family")
}

#[tokio::test]
async fn preserves_user_selected_color_on_creation() {
    let db = fixture_db().await;

    let merchant = FamilyMerchant::create(
        &db,
        family(),
        "Custom Color Merchant",
        Some("#123456"),
        None,
    )
    .await
    .unwrap();

    assert_eq!(merchant.color.as_deref(), Some("#123456"));
    assert_eq!(merchant.merchant_type, MerchantType::FamilyMerchant);
}

#[tokio::test]
async fn sets_random_default_color_when_color_is_blank() {
    let db = fixture_db().await;

    let merchant = FamilyMerchant::create(&db, family(), "Default Color Merchant", None, None)
        .await
        .unwrap();

    assert!(COLORS.contains(&merchant.color.as_deref().unwrap()));
}

#[tokio::test]
async fn preserves_existing_color_on_update() {
    let db = fixture_db().await;
    let merchant =
        FamilyMerchant::create(&db, family(), "Original Merchant", Some("#123456"), None)
            .await
            .unwrap();

    FamilyMerchant::rename(&db, family(), merchant.id, "Renamed Merchant")
        .await
        .unwrap();

    let reloaded = Merchant::find_family_merchant(&db, family(), merchant.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.name, "Renamed Merchant");
    assert_eq!(reloaded.color.as_deref(), Some("#123456"));
}

#[tokio::test]
async fn replaces_invalid_hex_color_with_default_sample() {
    let db = fixture_db().await;

    let merchant = FamilyMerchant::create(
        &db,
        family(),
        "Invalid Color Merchant",
        Some("invalid-color"),
        None,
    )
    .await
    .unwrap();

    assert!(COLORS.contains(&merchant.color.as_deref().unwrap()));
}

#[tokio::test]
async fn names_are_unique_within_a_family_but_not_across_families() {
    let db = fixture_db().await;
    FamilyMerchant::create(&db, family(), "Shared Name", None, None)
        .await
        .unwrap();

    assert!(
        FamilyMerchant::create(&db, family(), "Shared Name", None, None)
            .await
            .is_err()
    );
    assert!(
        FamilyMerchant::create(&db, identify("empty"), "Shared Name", None, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn find_or_create_with_name_reuses_an_existing_merchant_instead_of_raising() {
    let db = fixture_db().await;
    let existing = FamilyMerchant::create(&db, family(), "Existing Merchant", None, None)
        .await
        .unwrap();

    let (merchant, created) = FamilyMerchant::find_or_create_with_name(
        &db,
        family(),
        "Existing Merchant",
        Some("https://ignored.example"),
    )
    .await
    .unwrap();

    assert_eq!(merchant.id, existing.id);
    assert!(!created);
    assert_eq!(merchant.website_url, None);
}

#[tokio::test]
async fn find_or_create_with_name_creates_a_new_merchant_when_none_exists() {
    let db = fixture_db().await;

    let (merchant, created) = FamilyMerchant::find_or_create_with_name(
        &db,
        family(),
        "Brand New Merchant",
        Some("https://new.example"),
    )
    .await
    .unwrap();

    assert!(created);
    assert_eq!(merchant.name, "Brand New Merchant");
    assert_eq!(merchant.website_url.as_deref(), Some("https://new.example"));
}

/// A second connection inserts the same name and has not committed yet, so the INSERT below
/// blocks on the unique index. Once the writer commits, `find_or_create_with_name` must return
/// the writer's merchant, and the caller's transaction must still be usable.
#[tokio::test]
async fn find_or_create_with_name_survives_a_real_unique_constraint_violation_without_aborting_the_callers_transaction()
 {
    let db = fixture_db().await;
    let name = "Race Merchant";

    let mut writer = db.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO merchants (type, name, family_id, color, created_at, updated_at) \
         VALUES ('FamilyMerchant', $1, $2, '#e99537', now(), now())",
    )
    .bind(name)
    .bind(family())
    .execute(&mut *writer)
    .await
    .unwrap();

    let reader_pool = (*db).clone();
    let reader = tokio::spawn(async move {
        let mut tx = reader_pool.begin().await.unwrap();
        let result = FamilyMerchant::find_or_create_with_name_in(&mut tx, family(), name, None)
            .await
            .unwrap();
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM merchants WHERE family_id = $1 AND name = $2")
                .bind(family())
                .bind(name)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        (result, count)
    });

    // Release the writer only once PostgreSQL reports the reader waiting on its row lock, so the
    // unique-violation path is the one exercised.
    let mut blocked = false;
    for _ in 0..1000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&*db)
        .await
        .unwrap();
        if waiting > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(blocked, "the reader never blocked on the unique index");
    writer.commit().await.unwrap();

    let ((merchant, created), count) = reader.await.unwrap();
    assert_eq!(merchant.name, name);
    assert!(!created);
    assert_eq!(count, 1);
}
