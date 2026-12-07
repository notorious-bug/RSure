//! Port of `test/models/setting_test.rb`: the dynamic fields and the page cache values.
//! The OpenAI, Brandfetch, Plaid and encrypted-key tests belong to backlog features and are
//! skipped; `auto_sync_time` stands in where Sure's tests use the declared `openai_model`.

use kernel::models::{PageCacheSetting, Settings};
use kernel::test_support;
use serde_json::{Value, json};

#[tokio::test]
async fn can_set_and_get_dynamic_fields() {
    let db = test_support::test_db().await;

    Settings::set(&db, "custom_key", json!("custom_value"))
        .await
        .unwrap();

    assert_eq!(
        Settings::get(&db, "custom_key").await.unwrap(),
        Some(json!("custom_value"))
    );
}

#[tokio::test]
async fn can_set_and_get_multiple_dynamic_fields_independently() {
    let db = test_support::test_db().await;

    for (key, value) in [("key1", "value1"), ("key2", "value2"), ("key3", "value3")] {
        Settings::set(&db, key, json!(value)).await.unwrap();
    }

    assert_eq!(
        Settings::get(&db, "key1").await.unwrap(),
        Some(json!("value1"))
    );
    assert_eq!(
        Settings::get(&db, "key2").await.unwrap(),
        Some(json!("value2"))
    );
    assert_eq!(
        Settings::get(&db, "key3").await.unwrap(),
        Some(json!("value3"))
    );
}

#[tokio::test]
async fn setting_nil_value_deletes_dynamic_field() {
    let db = test_support::test_db().await;
    Settings::set(&db, "temp_key", json!("temp_value"))
        .await
        .unwrap();

    Settings::set(&db, "temp_key", Value::Null).await.unwrap();

    assert_eq!(Settings::get(&db, "temp_key").await.unwrap(), None);
}

#[tokio::test]
async fn can_delete_dynamic_field() {
    let db = test_support::test_db().await;
    Settings::set(&db, "delete_key", json!("delete_value"))
        .await
        .unwrap();

    let value = Settings::delete(&db, "delete_key").await.unwrap();

    assert_eq!(value, Some(json!("delete_value")));
    assert_eq!(Settings::get(&db, "delete_key").await.unwrap(), None);
}

#[tokio::test]
async fn key_is_true_for_existing_dynamic_field_and_false_for_missing_one() {
    let db = test_support::test_db().await;
    Settings::set(&db, "exists_key", json!("exists_value"))
        .await
        .unwrap();

    assert!(Settings::key_exists(&db, "exists_key").await.unwrap());
    assert!(!Settings::key_exists(&db, "nonexistent_key").await.unwrap());
}

#[tokio::test]
async fn dynamic_keys_returns_all_dynamic_field_keys() {
    let db = test_support::test_db().await;
    Settings::set(&db, "dynamic1", json!("value1"))
        .await
        .unwrap();
    Settings::set(&db, "dynamic2", json!("value2"))
        .await
        .unwrap();
    Settings::set(&db, "auto_sync_time", json!("03:00"))
        .await
        .unwrap();

    let keys = Settings::dynamic_keys(&db).await.unwrap();

    assert!(keys.contains(&"dynamic1".to_string()));
    assert!(keys.contains(&"dynamic2".to_string()));
    assert!(
        !keys.contains(&"auto_sync_time".to_string()),
        "declared fields are not dynamic"
    );
}

#[tokio::test]
async fn declared_fields_take_precedence_over_dynamic_fields() {
    let db = test_support::test_db().await;

    Settings::set(&db, "auto_sync_time", json!("03:30"))
        .await
        .unwrap();

    assert_eq!(
        Settings::get(&db, "auto_sync_time").await.unwrap(),
        Some(json!("03:30"))
    );
    assert_eq!(Settings::auto_sync_time(&db).await.unwrap(), "03:30");
}

#[tokio::test]
async fn cannot_delete_declared_fields() {
    let db = test_support::test_db().await;
    Settings::set(&db, "auto_sync_time", json!("03:30"))
        .await
        .unwrap();

    let result = Settings::delete(&db, "auto_sync_time").await.unwrap();

    assert_eq!(result, None);
    assert_eq!(Settings::auto_sync_time(&db).await.unwrap(), "03:30");
}

#[tokio::test]
async fn declared_fields_read_their_defaults_until_set() {
    let db = test_support::test_db().await;

    assert!(Settings::auto_sync_enabled(&db).await.unwrap());
    assert_eq!(Settings::auto_sync_time(&db).await.unwrap(), "02:22");
    assert_eq!(Settings::auto_sync_timezone(&db).await.unwrap(), "UTC");
    assert!(Settings::market_data_sync_enabled(&db).await.unwrap());
    assert_eq!(Settings::market_data_sync_time(&db).await.unwrap(), "22:00");
    assert!(Settings::syncs_include_pending(&db).await.unwrap());
    assert_eq!(Settings::onboarding_state(&db).await.unwrap(), "open");
}

#[tokio::test]
async fn values_are_stored_as_the_yaml_rails_settings_cached_writes() {
    let db = test_support::test_db().await;

    Settings::set(&db, "auto_sync_enabled", json!(false))
        .await
        .unwrap();
    Settings::set(&db, "page_cache_max_mb", json!(250))
        .await
        .unwrap();

    let stored: Vec<(String, String)> =
        sqlx::query_as("SELECT var, btrim(value, E'\\n') FROM settings ORDER BY var")
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(
        stored,
        [
            ("auto_sync_enabled".to_string(), "--- false".to_string()),
            ("page_cache_max_mb".to_string(), "--- 250".to_string()),
        ]
    );
    assert!(!Settings::auto_sync_enabled(&db).await.unwrap());
}

#[tokio::test]
async fn a_row_written_by_sure_reads_back() {
    let db = test_support::test_db().await;
    sqlx::query(
        "INSERT INTO settings (var, value, created_at, updated_at) VALUES \
         ('auto_sync_time', E'--- ''04:15''\\n', now(), now())",
    )
    .execute(&*db)
    .await
    .unwrap();

    assert_eq!(Settings::auto_sync_time(&db).await.unwrap(), "04:15");
}

#[tokio::test]
async fn onboarding_state_is_validated_and_drives_require_invite_for_signup() {
    let db = test_support::test_db().await;

    assert!(
        Settings::set_onboarding_state(&db, "nonsense")
            .await
            .is_err()
    );

    Settings::set_onboarding_state(&db, "invite_only")
        .await
        .unwrap();
    assert_eq!(
        Settings::onboarding_state(&db).await.unwrap(),
        "invite_only"
    );
    assert!(Settings::require_invite_for_signup(&db).await.unwrap());

    Settings::set_onboarding_state(&db, "closed").await.unwrap();
    assert_eq!(Settings::onboarding_state(&db).await.unwrap(), "closed");
    assert!(!Settings::require_invite_for_signup(&db).await.unwrap());
}

#[tokio::test]
async fn a_page_cache_env_variable_wins_over_the_saved_value_and_bad_values_from_either_are_ignored()
 {
    let db = test_support::test_db().await;
    let no_env = |_: &str| None;
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    };
    Settings::set(&db, "page_cache_max_mb", json!(250))
        .await
        .unwrap();
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::MaxMb, &no_env)
            .await
            .unwrap(),
        250
    );

    let ten = env(&[("PAGE_CACHE_MAX_MB", "10")]);
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::MaxMb, &ten)
            .await
            .unwrap(),
        10
    );

    let bad = env(&[
        ("PAGE_CACHE_MAX_MB", "0"),
        ("PAGE_CACHE_DAYS", "lots"),
        ("PAGE_CACHE_COOLDOWN_MINUTES", "0"),
    ]);
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::MaxMb, &bad)
            .await
            .unwrap(),
        250,
        "0 MB is out of range, so the saved value stands"
    );
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::Days, &bad)
            .await
            .unwrap(),
        7
    );
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::CooldownMinutes, &bad)
            .await
            .unwrap(),
        0,
        "0 is a valid cooldown"
    );

    Settings::set(&db, "page_cache_max_mb", json!(999_999))
        .await
        .unwrap();
    assert_eq!(
        Settings::page_cache_value(&db, PageCacheSetting::MaxMb, &no_env)
            .await
            .unwrap(),
        100
    );
}
