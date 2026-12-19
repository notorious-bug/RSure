//! Port of the parts of `test/models/user_test.rb` that are about the user row and its
//! `preferences` jsonb. The fixture user is `family_admin`, as in Sure's `setup`.

use chrono::NaiveDate;
use kernel::models::*;
use kernel::test_support::{self, TestDb, identify};
use serde_json::{Value, json};

async fn fixture_db() -> TestDb {
    let db = test_support::test_db().await;
    let now = NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_opt(10, 30, 0)
        .unwrap();
    test_support::fixtures_at(&db, now).await.unwrap();
    db
}

fn admin_id() -> uuid::Uuid {
    identify("family_admin")
}

async fn admin(db: &TestDb) -> User {
    User::find(db, identify("dylan_family"), admin_id())
        .await
        .unwrap()
        .unwrap()
}

/// `@user.update!(preferences: ...)` / `update_columns`.
async fn set_preferences(db: &TestDb, preferences: Value) {
    sqlx::query("UPDATE users SET preferences = $1 WHERE id = $2")
        .bind(preferences)
        .bind(admin_id())
        .execute(&**db)
        .await
        .unwrap();
}

#[tokio::test]
async fn has_email_address() {
    let db = fixture_db().await;

    assert_eq!(admin(&db).await.email.as_deref(), Some("bob@bobdylan.com"));
}

#[tokio::test]
async fn can_update_email_and_it_is_normalized() {
    let db = fixture_db().await;

    User::update_email(&db, admin_id(), " UNIQUE-User@ExAMPle.CoM ")
        .await
        .unwrap();

    assert_eq!(
        admin(&db).await.email.as_deref(),
        Some("unique-user@example.com")
    );
}

#[tokio::test]
async fn email_must_be_present() {
    let db = fixture_db().await;

    assert!(User::update_email(&db, admin_id(), "     ").await.is_err());
    assert_eq!(admin(&db).await.email.as_deref(), Some("bob@bobdylan.com"));
}

#[tokio::test]
async fn email_addresses_must_be_unique() {
    let db = fixture_db().await;

    let result = User::update_email(&db, identify("family_member"), "BOB@bobdylan.com").await;

    assert!(result.is_err());
}

#[tokio::test]
async fn find_by_email_matches_the_normalized_address() {
    let db = fixture_db().await;

    let user = User::find_by_email(&db, "  Bob@BobDylan.com ")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(user.id, admin_id());
    assert!(
        User::find_by_email(&db, "nobody@example.com")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn display_name() {
    let db = fixture_db().await;
    let mut user = admin(&db).await;
    user.email = Some("user@example.com".into());
    user.first_name = None;
    user.last_name = None;
    assert_eq!(user.display_name(), "user@example.com");

    user.first_name = Some("Bob".into());
    assert_eq!(user.display_name(), "Bob");

    user.last_name = Some("Dylan".into());
    assert_eq!(user.display_name(), "Bob Dylan");
}

#[tokio::test]
async fn initial() {
    let db = fixture_db().await;
    let mut user = admin(&db).await;
    user.email = Some("user@example.com".into());
    user.first_name = None;
    user.last_name = None;
    assert_eq!(user.initial(), "U");

    user.first_name = Some("Bob".into());
    assert_eq!(user.initial(), "B");

    user.first_name = None;
    user.last_name = Some("Dylan".into());
    assert_eq!(user.initial(), "D");
}

#[tokio::test]
async fn initials_use_both_names_when_both_are_present() {
    let db = fixture_db().await;
    let mut user = admin(&db).await;

    assert_eq!(user.initials(), "BD");

    user.last_name = None;
    assert_eq!(user.initials(), "B");
}

#[tokio::test]
async fn names_are_normalized() {
    let db = fixture_db().await;

    User::update_names(&db, admin_id(), Some(""), Some(""))
        .await
        .unwrap();
    let user = admin(&db).await;
    assert_eq!(user.first_name, None);
    assert_eq!(user.last_name, None);

    User::update_names(&db, admin_id(), Some(" Bob "), Some(" Dylan "))
        .await
        .unwrap();
    let user = admin(&db).await;
    assert_eq!(user.first_name.as_deref(), Some("Bob"));
    assert_eq!(user.last_name.as_deref(), Some("Dylan"));
}

#[tokio::test]
async fn update_dashboard_preferences_handles_concurrent_updates_atomically() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    let sections = [
        "net_worth_chart",
        "outflows_donut",
        "cashflow_sankey",
        "balance_sheet",
    ];

    let mut tasks = Vec::new();
    for section in sections {
        let pool = (*db).clone();
        tasks.push(tokio::spawn(async move {
            User::update_dashboard_preferences(
                &pool,
                admin_id(),
                &json!({ "collapsed_sections": { section: true } }),
                None,
            )
            .await
            .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }

    let user = admin(&db).await;
    for section in sections {
        assert!(
            user.preferences().dashboard_section_collapsed(section),
            "{section}"
        );
    }
    let mut stored: Vec<&str> = user.preferences["collapsed_sections"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    stored.sort();
    let mut expected = sections.to_vec();
    expected.sort();
    assert_eq!(stored, expected);
}

#[tokio::test]
async fn update_dashboard_preferences_merges_nested_hashes_correctly() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"collapsed_sections": {"net_worth_chart": true}}),
        None,
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert!(
        user.preferences()
            .dashboard_section_collapsed("net_worth_chart")
    );
    assert!(
        !user
            .preferences()
            .dashboard_section_collapsed("outflows_donut")
    );

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"collapsed_sections": {"outflows_donut": true}}),
        None,
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert!(
        user.preferences()
            .dashboard_section_collapsed("net_worth_chart")
    );
    assert!(
        user.preferences()
            .dashboard_section_collapsed("outflows_donut")
    );
}

#[tokio::test]
async fn update_dashboard_preferences_handles_section_order_updates() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    let new_order = [
        "outflows_donut",
        "net_worth_chart",
        "cashflow_sankey",
        "balance_sheet",
    ];

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({ "section_order": new_order }),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db).await.preferences().dashboard_section_order(),
        new_order
    );
}

#[tokio::test]
async fn update_dashboard_section_hidden_hides_and_re_adds_a_section_without_touching_other_preferences()
 {
    let db = fixture_db().await;
    set_preferences(
        &db,
        json!({"section_order": ["balance_sheet", "net_worth_chart"]}),
    )
    .await;
    assert!(
        admin(&db)
            .await
            .preferences()
            .dashboard_hidden_sections()
            .is_empty()
    );

    User::update_dashboard_section_hidden(&db, admin_id(), "net_worth_chart", true)
        .await
        .unwrap();
    User::update_dashboard_section_hidden(&db, admin_id(), "net_worth_chart", true)
        .await
        .unwrap();
    User::update_dashboard_section_hidden(&db, admin_id(), "balance_sheet", true)
        .await
        .unwrap();
    assert_eq!(
        admin(&db).await.preferences().dashboard_hidden_sections(),
        ["net_worth_chart", "balance_sheet"]
    );

    User::update_dashboard_section_hidden(&db, admin_id(), "net_worth_chart", false)
        .await
        .unwrap();
    let user = admin(&db).await;
    assert_eq!(
        user.preferences().dashboard_hidden_sections(),
        ["balance_sheet"]
    );
    assert_eq!(
        user.preferences().dashboard_section_order(),
        ["balance_sheet", "net_worth_chart"]
    );
}

#[tokio::test]
async fn update_dashboard_preferences_keeps_a_hidden_sections_place_when_the_rest_are_reordered() {
    let db = fixture_db().await;
    set_preferences(&db, json!({
        "section_order": ["cashflow_sankey", "net_worth_chart", "balance_sheet", "outflows_donut"],
        "hidden_sections": ["net_worth_chart"]
    })).await;

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"section_order": ["outflows_donut", "cashflow_sankey", "balance_sheet"]}),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db).await.preferences().dashboard_section_order(),
        [
            "outflows_donut",
            "cashflow_sankey",
            "net_worth_chart",
            "balance_sheet"
        ]
    );
}

#[tokio::test]
async fn dashboard_section_height_returns_stored_preset_or_nil() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .dashboard_section_height("net_worth_chart"),
        None
    );

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"dashboard_section_layout": {"net_worth_chart": {"height": "tall"}}}),
        None,
    )
    .await
    .unwrap();

    let user = admin(&db).await;
    assert_eq!(
        user.preferences()
            .dashboard_section_height("net_worth_chart"),
        Some("tall".into())
    );
    assert_eq!(
        user.preferences().dashboard_section_height("balance_sheet"),
        None
    );
}

#[tokio::test]
async fn dashboard_section_width_returns_stored_col_span_or_nil() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .dashboard_section_width("cashflow_sankey"),
        None
    );

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"dashboard_section_layout": {"cashflow_sankey": {"col_span": "single"}}}),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .dashboard_section_width("cashflow_sankey"),
        Some("single".into())
    );
}

#[tokio::test]
async fn dashboard_section_layout_merges_width_and_height_without_clobbering() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"dashboard_section_layout": {"net_worth_chart": {"height": "tall"}}}),
        None,
    )
    .await
    .unwrap();
    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"dashboard_section_layout": {"net_worth_chart": {"col_span": "full"}}}),
        None,
    )
    .await
    .unwrap();

    let user = admin(&db).await;
    assert_eq!(
        user.preferences()
            .dashboard_section_height("net_worth_chart"),
        Some("tall".into())
    );
    assert_eq!(
        user.preferences()
            .dashboard_section_width("net_worth_chart"),
        Some("full".into())
    );
}

#[tokio::test]
async fn handles_empty_preferences_gracefully_for_dashboard_methods() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    let user = admin(&db).await;

    assert!(
        !user
            .preferences()
            .dashboard_section_collapsed("net_worth_chart")
    );
    assert_eq!(
        user.preferences().dashboard_section_order(),
        [
            "insights_feed",
            "cashflow_sankey",
            "outflows_donut",
            "net_worth_chart",
            "balance_sheet"
        ]
    );

    User::update_dashboard_preferences(
        &db,
        admin_id(),
        &json!({"section_order": ["balance_sheet"]}),
        None,
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db).await.preferences["section_order"],
        json!(["balance_sheet"])
    );
}

#[tokio::test]
async fn handles_empty_preferences_gracefully_for_reports_methods() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    let user = admin(&db).await;

    assert!(
        !user
            .preferences()
            .reports_section_collapsed("trends_insights")
    );
    assert_eq!(
        user.preferences().reports_section_order(),
        ["trends_insights", "transactions_breakdown"]
    );

    User::update_reports_preferences(
        &db,
        admin_id(),
        &json!({"reports_section_order": ["transactions_breakdown"]}),
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db).await.preferences["reports_section_order"],
        json!(["transactions_breakdown"])
    );
}

#[tokio::test]
async fn reports_reads_the_order_and_collapsed_set_already_stored_under_its_original_keys() {
    let db = fixture_db().await;
    set_preferences(
        &db,
        json!({
            "reports_section_order": ["transactions_breakdown", "net_worth", "trends_insights"],
            "reports_collapsed_sections": {"net_worth": true, "trends_insights": false}
        }),
    )
    .await;
    let user = admin(&db).await;
    let prefs = user.preferences();

    assert_eq!(
        prefs.reports_section_order(),
        ["transactions_breakdown", "net_worth", "trends_insights"]
    );
    assert_eq!(
        prefs.reports_section_order(),
        prefs.section_order(SectionNamespace::Reports)
    );
    assert!(prefs.reports_section_collapsed("net_worth"));
    assert!(prefs.section_collapsed(SectionNamespace::Reports, "net_worth"));
    assert!(!prefs.reports_section_collapsed("trends_insights"));
    assert!(!prefs.reports_section_collapsed("transactions_breakdown"));
}

#[tokio::test]
async fn update_reports_preferences_keeps_writing_the_original_keys_and_merges_each_toggle() {
    let db = fixture_db().await;
    set_preferences(&db, json!({"reports_section_order": ["net_worth"], "reports_collapsed_sections": {"net_worth": true}})).await;

    User::update_reports_preferences(
        &db,
        admin_id(),
        &json!({"reports_collapsed_sections": {"trends_insights": true}}),
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert_eq!(
        user.preferences["reports_section_order"],
        json!(["net_worth"]),
        "a toggle must not write an order"
    );
    assert_eq!(
        user.preferences["reports_collapsed_sections"],
        json!({"net_worth": true, "trends_insights": true})
    );

    User::update_reports_preferences(
        &db,
        admin_id(),
        &json!({"reports_section_order": ["trends_insights", "net_worth"]}),
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert_eq!(
        user.preferences["reports_section_order"],
        json!(["trends_insights", "net_worth"])
    );
    assert_eq!(
        user.preferences["reports_collapsed_sections"],
        json!({"net_worth": true, "trends_insights": true})
    );
    let mut keys: Vec<&String> = user.preferences.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["reports_collapsed_sections", "reports_section_order"]
    );
}

#[tokio::test]
async fn section_preferences_are_namespaced_so_two_pages_never_touch_each_others_keys() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;

    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Reports,
        Some(&json!(["transactions_breakdown"])),
        Some(&json!({"trends_insights": true})),
    )
    .await
    .unwrap();
    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Portfolio,
        Some(&json!(["accounts"])),
        Some(&json!({"accounts": true})),
    )
    .await
    .unwrap();

    let user = admin(&db).await;
    let prefs = user.preferences();
    assert_eq!(
        prefs.section_order(SectionNamespace::Reports),
        ["transactions_breakdown"]
    );
    assert_eq!(
        prefs.section_order(SectionNamespace::Portfolio),
        ["accounts"]
    );
    assert!(prefs.section_collapsed(SectionNamespace::Reports, "trends_insights"));
    assert!(!prefs.section_collapsed(SectionNamespace::Reports, "accounts"));
    assert!(prefs.section_collapsed(SectionNamespace::Portfolio, "accounts"));
    assert!(!prefs.section_collapsed(SectionNamespace::Portfolio, "trends_insights"));
    assert_eq!(prefs.reports_section_order(), ["transactions_breakdown"]);
    assert!(prefs.reports_section_collapsed("trends_insights"));
    let mut keys: Vec<&String> = user.preferences.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "portfolio_collapsed_sections",
            "portfolio_section_order",
            "reports_collapsed_sections",
            "reports_section_order"
        ]
    );
}

#[tokio::test]
async fn the_portfolio_order_defaults_to_the_registrys_keys_and_collapsing_writes_no_order() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    let user = admin(&db).await;
    assert_eq!(
        user.preferences()
            .section_order(SectionNamespace::Portfolio),
        [
            "kpis",
            "performance",
            "index_chart",
            "value_chart",
            "holdings",
            "accounts"
        ]
    );
    assert!(
        !user
            .preferences()
            .section_collapsed(SectionNamespace::Portfolio, "accounts")
    );

    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Portfolio,
        None,
        Some(&json!({"accounts": true})),
    )
    .await
    .unwrap();

    let user = admin(&db).await;
    assert!(
        user.preferences()
            .section_collapsed(SectionNamespace::Portfolio, "accounts")
    );
    assert!(
        user.preferences.get("portfolio_section_order").is_none(),
        "collapsing must not write an order"
    );
    assert_eq!(
        user.preferences()
            .section_order(SectionNamespace::Portfolio),
        [
            "kpis",
            "performance",
            "index_chart",
            "value_chart",
            "holdings",
            "accounts"
        ]
    );
}

#[test]
fn section_preferences_reject_an_unknown_namespace() {
    assert!(SectionNamespace::parse("dashboard").is_err());
    assert!(SectionNamespace::parse("settings").is_err());
    assert_eq!(
        SectionNamespace::parse("reports"),
        Ok(SectionNamespace::Reports)
    );
}

#[tokio::test]
async fn section_preferences_store_only_an_array_of_keys_and_a_hash_of_flags() {
    let db = fixture_db().await;
    set_preferences(&db, json!({"reports_section_order": ["net_worth"], "reports_collapsed_sections": {"net_worth": true}})).await;

    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Reports,
        Some(&json!("net_worth")),
        Some(&json!("net_worth")),
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert_eq!(
        user.preferences["reports_section_order"],
        json!(["net_worth"]),
        "a scalar order must not replace the stored one"
    );
    assert_eq!(
        user.preferences["reports_collapsed_sections"],
        json!({"net_worth": true}),
        "a scalar collapsed set must not be stored"
    );

    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Reports,
        Some(&json!(["trends_insights", "net_worth", "trends_insights"])),
        Some(&json!({"trends_insights": "true", "net_worth": "0"})),
    )
    .await
    .unwrap();
    let user = admin(&db).await;
    assert_eq!(
        user.preferences["reports_section_order"],
        json!(["trends_insights", "net_worth"])
    );
    assert_eq!(
        user.preferences["reports_collapsed_sections"],
        json!({"net_worth": false, "trends_insights": true})
    );
}

#[tokio::test]
async fn a_stored_section_order_that_repeats_a_key_reads_each_key_once() {
    let db = fixture_db().await;
    set_preferences(
        &db,
        json!({"reports_section_order": ["net_worth", "trends_insights", "net_worth"]}),
    )
    .await;

    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .section_order(SectionNamespace::Reports),
        ["net_worth", "trends_insights"]
    );
}

#[tokio::test]
async fn a_stored_section_order_that_is_not_an_array_reads_as_the_default() {
    let db = fixture_db().await;
    set_preferences(
        &db,
        json!({"reports_section_order": "net_worth", "portfolio_section_order": {"a": 1}}),
    )
    .await;
    let user = admin(&db).await;

    assert_eq!(
        user.preferences().section_order(SectionNamespace::Reports),
        ["trends_insights", "transactions_breakdown"]
    );
    assert_eq!(
        user.preferences()
            .section_order(SectionNamespace::Portfolio),
        [
            "kpis",
            "performance",
            "index_chart",
            "value_chart",
            "holdings",
            "accounts"
        ]
    );
}

#[tokio::test]
async fn a_stored_collapsed_set_that_is_not_a_hash_reads_as_nothing_collapsed_and_is_replaced_by_a_toggle()
 {
    let db = fixture_db().await;
    set_preferences(&db, json!({"reports_collapsed_sections": "net_worth"})).await;
    assert!(
        !admin(&db)
            .await
            .preferences()
            .section_collapsed(SectionNamespace::Reports, "net_worth")
    );

    User::update_section_preferences(
        &db,
        admin_id(),
        SectionNamespace::Reports,
        None,
        Some(&json!({"net_worth": true})),
    )
    .await
    .unwrap();

    assert_eq!(
        admin(&db).await.preferences["reports_collapsed_sections"],
        json!({"net_worth": true})
    );
}

#[tokio::test]
async fn handles_missing_nested_keys_in_preferences_for_collapsed_sections() {
    let db = fixture_db().await;
    set_preferences(&db, json!({"section_order": ["cashflow"]})).await;
    assert!(
        !admin(&db)
            .await
            .preferences()
            .dashboard_section_collapsed("net_worth_chart")
    );

    set_preferences(&db, json!({"collapsed_sections": {}})).await;
    assert!(
        !admin(&db)
            .await
            .preferences()
            .dashboard_section_collapsed("net_worth_chart")
    );
}

#[tokio::test]
async fn reports_biggest_expenses_limit_defaults_to_10_and_only_returns_an_offered_choice() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .reports_biggest_expenses_limit(),
        10
    );

    set_preferences(&db, json!({"reports_biggest_expenses_limit": 25})).await;
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .reports_biggest_expenses_limit(),
        25
    );

    set_preferences(&db, json!({"reports_biggest_expenses_limit": 7})).await;
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .reports_biggest_expenses_limit(),
        10
    );
}

#[tokio::test]
async fn update_reports_preferences_stores_an_offered_biggest_expenses_limit_alongside_the_section_keys()
 {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;

    User::update_reports_preferences(
        &db,
        admin_id(),
        &json!({"reports_biggest_expenses_limit": "5"}),
    )
    .await
    .unwrap();
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .reports_biggest_expenses_limit(),
        5
    );

    User::update_reports_preferences(
        &db,
        admin_id(),
        &json!({"reports_biggest_expenses_limit": "999"}),
    )
    .await
    .unwrap();
    assert_eq!(
        admin(&db)
            .await
            .preferences()
            .reports_biggest_expenses_limit(),
        5
    );
}

#[tokio::test]
async fn preview_features_enabled_defaults_to_false_and_is_true_only_when_explicitly_true() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    assert!(!admin(&db).await.preferences().preview_features_enabled());

    set_preferences(&db, json!({"preview_features_enabled": true})).await;
    assert!(admin(&db).await.preferences().preview_features_enabled());

    for not_true in [json!("true"), json!(1), json!("yes"), json!(false)] {
        set_preferences(&db, json!({"preview_features_enabled": not_true})).await;
        assert!(!admin(&db).await.preferences().preview_features_enabled());
    }
}

#[tokio::test]
async fn show_balance_updates_is_written_through_the_locked_update() {
    let db = fixture_db().await;
    set_preferences(&db, json!({})).await;
    assert!(!admin(&db).await.preferences().show_balance_updates());

    User::update_show_balance_updates(&db, admin_id(), "true")
        .await
        .unwrap();

    assert!(admin(&db).await.preferences().show_balance_updates());
}
