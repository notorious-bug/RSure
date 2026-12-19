//! `RulesControllerTest`.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use feat_rules::layout;
use uuid::Uuid;

fn category(name: &str) -> String {
    label(name).to_string()
}

async fn rule_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM rules")
        .fetch_one(&*app.db)
        .await
        .expect("count")
}

async fn count(app: &SignedIn, table: &'static str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(&*app.db)
        .await
        .expect("count")
}

async fn page(app: &SignedIn, path: &str) -> scraper::Html {
    let response = app.get(path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    document(&body(response).await)
}

#[tokio::test]
async fn should_get_new() {
    let app = SignedIn::admin().await;
    let response = app.get("/rules/new?resource_type=transaction").await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn should_get_new_with_pre_filled_name_and_action() {
    let app = SignedIn::admin().await;
    let food = category("food_and_drink");

    let html = page(
        &app,
        &format!(
            "/rules/new?resource_type=transaction&name=Starbucks&action_type=set_transaction_category&action_value={food}"
        ),
    )
    .await;

    assert_eq!(
        select_count(&html, "input[name='rule[name]'][value='Starbucks']"),
        1
    );
    assert_eq!(
        select_count(&html, "input[name*='[value]'][value='Starbucks']"),
        1
    );
    // The form's templates repeat the default selections, so a prefill is "at least one".
    assert!(
        select_count(
            &html,
            "select[name*='[condition_type]'] option[selected][value='transaction_name']"
        ) > 0
    );
    assert!(
        select_count(
            &html,
            "select[name*='[action_type]'] option[selected][value='set_transaction_category']"
        ) > 0
    );
    assert_eq!(
        select_count(
            &html,
            &format!("select[name*='[value]'] option[selected][value='{food}']")
        ),
        1
    );
}

#[tokio::test]
async fn should_get_new_with_merchant_id_prefilling_a_merchant_condition() {
    let app = SignedIn::admin().await;
    let netflix = label("netflix");

    let html = page(
        &app,
        &format!("/rules/new?resource_type=transaction&name=Netflix&merchant_id={netflix}"),
    )
    .await;

    assert_eq!(
        select_count(&html, "input[name='rule[name]'][value='Netflix']"),
        1
    );
    assert_eq!(
        select_count(
            &html,
            "select[name*='[condition_type]'] option[selected][value='transaction_merchant']"
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            &format!("select[name*='[value]'] option[selected][value='{netflix}']")
        ),
        1
    );
}

#[tokio::test]
async fn should_get_new_with_malformed_merchant_id_falling_back_to_name_only_prefill() {
    let app = SignedIn::admin().await;

    let html = page(
        &app,
        "/rules/new?resource_type=transaction&name=Starbucks&merchant_id=not-a-uuid",
    )
    .await;

    assert!(
        select_count(
            &html,
            "select[name*='[condition_type]'] option[selected][value='transaction_name']"
        ) > 0
    );
}

#[tokio::test]
async fn new_ignores_an_unknown_resource_type_or_action_type() {
    let app = SignedIn::admin().await;

    let html = page(&app, "/rules/new?resource_type=account").await;
    assert_eq!(
        select_count(
            &html,
            "input[name='rule[resource_type]'][value='transaction']"
        ),
        1
    );

    let html = page(
        &app,
        "/rules/new?resource_type=transaction&action_type=garbage&action_value=x",
    )
    .await;
    assert_eq!(
        select_count(&html, "ul[data-rules-target='actionsList'] li"),
        0
    );
}

#[tokio::test]
async fn should_get_edit() {
    let app = SignedIn::admin().await;
    let response = app.get(&format!("/rules/{}/edit", label("one"))).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn creates_rule_with_nested_conditions() {
    let app = SignedIn::admin().await;
    let food = category("food_and_drink");
    let form_body = form(&[
        ("rule[effective_date]", "2026-11-07"),
        ("rule[resource_type]", "transaction"),
        (
            "rule[conditions_attributes][0][condition_type]",
            "transaction_name",
        ),
        ("rule[conditions_attributes][0][operator]", "like"),
        ("rule[conditions_attributes][0][value]", "starbucks"),
        ("rule[conditions_attributes][1][condition_type]", "compound"),
        ("rule[conditions_attributes][1][operator]", "and"),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][0][condition_type]",
            "transaction_amount",
        ),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][0][operator]",
            ">",
        ),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][0][value]",
            "20",
        ),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][1][condition_type]",
            "transaction_amount",
        ),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][1][operator]",
            "<",
        ),
        (
            "rule[conditions_attributes][1][sub_conditions_attributes][1][value]",
            "40",
        ),
        (
            "rule[actions_attributes][0][action_type]",
            "set_transaction_category",
        ),
        ("rule[actions_attributes][0][value]", &food),
    ]);

    let response = app.send(Method::POST, "/rules", &form_body).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let (id, resource, active, date): (Uuid, String, bool, Option<chrono::NaiveDate>) = sqlx::query_as(
        "SELECT id, resource_type, active, effective_date FROM rules WHERE family_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(dylan_family())
    .fetch_one(&*app.db)
    .await
    .expect("rule");
    assert_eq!(
        location(&response),
        format!("/rules/{id}/confirm?reload_on_close=true")
    );
    assert_eq!(resource, "transaction");
    assert!(!active);
    assert_eq!(date, chrono::NaiveDate::from_ymd_opt(2026, 11, 7));
    let conditions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rule_conditions WHERE rule_id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .expect("count");
    assert_eq!(conditions, 2);
    let subs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM rule_conditions WHERE parent_id IN (SELECT id FROM rule_conditions WHERE rule_id = $1)",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .expect("count");
    assert_eq!(subs, 2);
    let (action_type, value): (String, Option<String>) =
        sqlx::query_as("SELECT action_type, value FROM rule_actions WHERE rule_id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .expect("action");
    assert_eq!(action_type, "set_transaction_category");
    assert_eq!(value, Some(food));
}

#[tokio::test]
async fn rejects_unknown_action_and_resource_types_on_create_without_saving_or_failing_to_render() {
    let app = SignedIn::admin().await;
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        (
            "one unknown action",
            vec![
                ("rule[resource_type]", "transaction"),
                ("rule[actions_attributes][0][action_type]", "garbage"),
            ],
        ),
        (
            "two unknown actions",
            vec![
                ("rule[resource_type]", "transaction"),
                ("rule[actions_attributes][0][action_type]", "garbage"),
                ("rule[actions_attributes][1][action_type]", "garbage"),
            ],
        ),
        (
            "unknown resource type",
            vec![
                ("rule[resource_type]", "account"),
                (
                    "rule[actions_attributes][0][action_type]",
                    "exclude_transaction",
                ),
            ],
        ),
        (
            "unknown resource type, no action",
            vec![("rule[resource_type]", "account")],
        ),
    ];
    for (name, fields) in cases {
        let rules = rule_count(&app).await;
        let actions = count(&app, "rule_actions").await;

        let response = app.send(Method::POST, "/rules", &form(&fields)).await;

        assert_eq!(rule_count(&app).await, rules, "{name}");
        assert_eq!(count(&app, "rule_actions").await, actions, "{name}");
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}"
        );
        let content_type = response.headers()[axum::http::header::CONTENT_TYPE]
            .to_str()
            .expect("type")
            .to_string();
        assert!(content_type.starts_with("text/plain"), "{name}");
        assert!(
            body(response)
                .await
                .to_lowercase()
                .contains("type is not included in the list"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn rejects_an_unknown_action_type_on_update() {
    let app = SignedIn::admin().await;
    let action: Uuid = sqlx::query_scalar("SELECT id FROM rule_actions WHERE rule_id = $1")
        .bind(label("one"))
        .fetch_one(&*app.db)
        .await
        .expect("action");

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{}", label("one")),
            &form(&[
                ("rule[actions_attributes][0][id]", &action.to_string()),
                ("rule[actions_attributes][0][action_type]", "garbage"),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let kind: String = sqlx::query_scalar("SELECT action_type FROM rule_actions WHERE id = $1")
        .bind(action)
        .fetch_one(&*app.db)
        .await
        .expect("type");
    assert_eq!(kind, "set_transaction_category");
}

#[tokio::test]
async fn rejects_an_unknown_resource_type_on_update() {
    let app = SignedIn::admin().await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{}", label("one")),
            &form(&[("rule[resource_type]", "account")]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let kind: String = sqlx::query_scalar("SELECT resource_type FROM rules WHERE id = $1")
        .bind(label("one"))
        .fetch_one(&*app.db)
        .await
        .expect("type");
    assert_eq!(kind, "transaction");
}

#[tokio::test]
async fn can_update_rule() {
    let app = SignedIn::admin().await;
    let rule = label("one");
    let condition: Uuid = sqlx::query_scalar("SELECT id FROM rule_conditions WHERE rule_id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("condition");
    let action: Uuid = sqlx::query_scalar("SELECT id FROM rule_actions WHERE rule_id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("action");
    let conditions = count(&app, "rule_conditions").await;
    let actions = count(&app, "rule_actions").await;
    let tag = category("one");

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{rule}"),
            &form(&[
                ("rule[active]", "false"),
                ("rule[conditions_attributes][0][id]", &condition.to_string()),
                ("rule[conditions_attributes][0][value]", "new_value"),
                (
                    "rule[conditions_attributes][1][condition_type]",
                    "transaction_amount",
                ),
                ("rule[conditions_attributes][1][operator]", ">"),
                ("rule[conditions_attributes][1][value]", "100"),
                ("rule[actions_attributes][0][id]", &action.to_string()),
                ("rule[actions_attributes][0][value]", "new_value"),
                (
                    "rule[actions_attributes][1][action_type]",
                    "set_transaction_tags",
                ),
                ("rule[actions_attributes][1][value]", &tag),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    assert_eq!(count(&app, "rule_conditions").await, conditions + 1);
    assert_eq!(count(&app, "rule_actions").await, actions + 1);
    let values: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT value FROM rule_conditions WHERE rule_id = $1 ORDER BY created_at, id",
    )
    .bind(rule)
    .fetch_all(&*app.db)
    .await
    .expect("values");
    assert_eq!(
        values,
        vec![Some("new_value".to_string()), Some("100".to_string())]
    );
    let values: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT value FROM rule_actions WHERE rule_id = $1 ORDER BY created_at, id",
    )
    .bind(rule)
    .fetch_all(&*app.db)
    .await
    .expect("values");
    assert_eq!(values, vec![Some("new_value".to_string()), Some(tag)]);
}

#[tokio::test]
async fn saves_stop_processing_and_apply_immediately() {
    let app = SignedIn::admin().await;
    let rule = label("one");

    app.send(
        Method::PATCH,
        &format!("/rules/{rule}"),
        &form(&[
            ("rule[stop_processing]", "1"),
            ("rule[apply_immediately]", "1"),
        ]),
    )
    .await;

    let (stop, immediately): (bool, bool) =
        sqlx::query_as("SELECT stop_processing, apply_immediately FROM rules WHERE id = $1")
            .bind(rule)
            .fetch_one(&*app.db)
            .await
            .expect("rule");
    assert!(stop);
    assert!(immediately);
}

#[tokio::test]
async fn index_lists_rules_in_run_order() {
    let app = SignedIn::admin().await;
    let newest = simple_rule(&app.db, dylan_family(), "Newest", None).await;
    let others: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE family_id = $1 AND id <> $2 ORDER BY position, created_at, id",
    )
    .bind(dylan_family())
    .bind(newest.id)
    .fetch_all(&*app.db)
    .await
    .expect("ids");
    let mut keys = vec![format!("rule:{}", newest.id)];
    keys.extend(others.iter().map(|id| format!("rule:{id}")));
    layout::reorder(&app.db, dylan_family(), &keys)
        .await
        .expect("reordered");

    let html = page(&app, "/rules").await;

    let listed: Vec<String> = html
        .select(&scraper::Selector::parse("[data-sortable-list-target='item']").expect("selector"))
        .filter_map(|item| {
            item.value()
                .attr("data-sortable-list-id")
                .map(str::to_string)
        })
        .collect();
    assert_eq!(listed, keys);
}

#[tokio::test]
async fn index_shows_groups_with_their_rules_in_run_order() {
    let app = SignedIn::admin().await;
    let group = feat_rules::groups::create(&app.db, dylan_family(), "Groceries")
        .await
        .expect("group");
    let grouped = simple_rule(&app.db, dylan_family(), "Grouped rule", Some(group.id)).await;

    let html = page(&app, "/rules").await;

    assert_eq!(
        select_count(
            &html,
            &format!(
                "[data-sortable-list-id='group:{}'] [data-sortable-list-id='{}'][data-rule-group='{}']",
                group.id, grouped.id, group.id
            )
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            &format!(
                "input[type='radio'][name='group'][value='{}'][data-filter-label='Groceries']",
                group.id
            )
        ),
        1
    );
}

#[tokio::test]
async fn index_keeps_the_filters_of_the_url_and_ignores_values_it_does_not_offer() {
    let app = SignedIn::admin().await;

    let html = page(&app, "/rules?q=rent&status=inactive").await;
    assert_eq!(select_count(&html, "input[name='q'][value='rent']"), 1);
    assert_eq!(
        select_count(
            &html,
            "input[type='radio'][name='status'][value='inactive'][checked]"
        ),
        1
    );
    assert_eq!(
        select_texts(&html, "label[for='rule_filter_status_inactive']"),
        vec!["Inactive"]
    );
    assert_eq!(
        select_texts(
            &html,
            "[data-rules-filter-target='badge'][data-filter-param='status']:not(.hidden) [data-badge-value]"
        ),
        vec!["Inactive"]
    );

    let html = page(&app, "/rules?status=bogus").await;
    assert_eq!(
        select_count(
            &html,
            "input[type='radio'][name='status'][value=''][checked]"
        ),
        1
    );
    assert_eq!(
        select_count(&html, "input[type='radio'][name='status'][checked]"),
        1
    );
    assert_eq!(
        select_count(&html, "[data-rules-filter-target='badges'].hidden"),
        1
    );
}

#[tokio::test]
async fn index_renders_search_and_filter_data_for_each_rule() {
    let app = SignedIn::admin().await;
    let food = category("food_and_drink");
    for index in 0..3 {
        let input = feat_rules::save::RuleInput {
            name: Some(format!("Rule {index}")),
            resource_type: Some("transaction".into()),
            conditions: vec![condition("transaction_category", "=", Some(&food))],
            actions: vec![action("set_transaction_category", Some(&food))],
            ..Default::default()
        };
        save_rule(&app.db, dylan_family(), &input).await;
    }

    let html = page(&app, "/rules").await;

    assert!(select_count(&html, "[data-rule-search*='Food & Drink']") >= 3);
    assert_eq!(
        select_count(
            &html,
            "input[type='radio'][name='action_type'][value='set_transaction_category'][data-filter-param='action_type']"
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            "[data-rules-filter-target='badge'][data-filter-param='action_type']"
        ),
        1
    );
}

#[tokio::test]
async fn reorder_saves_the_new_order() {
    let app = SignedIn::admin().await;
    let second = simple_rule(&app.db, dylan_family(), "Second", None).await;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(dylan_family())
    .fetch_all(&*app.db)
    .await
    .expect("ids");
    let reversed: Vec<Uuid> = ids.iter().rev().copied().collect();
    let items: Vec<String> = reversed.iter().map(|id| format!("\"rule:{id}\"")).collect();

    let response = app
        .send_json(
            Method::PATCH,
            "/rules/reorder",
            &format!("{{\"items\":[{}]}}", items.join(",")),
        )
        .await;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let now: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(dylan_family())
    .fetch_all(&*app.db)
    .await
    .expect("ids");
    assert_eq!(now, reversed);
    assert_eq!(now[0], second.id);
}

#[tokio::test]
async fn reorder_rejects_rules_of_another_family() {
    let app = SignedIn::admin().await;
    let other = simple_rule(&app.db, empty_family(), "Other", None).await;
    let mut keys: Vec<String> =
        sqlx::query_scalar("SELECT 'rule:' || id::text FROM rules WHERE family_id = $1")
            .bind(dylan_family())
            .fetch_all(&*app.db)
            .await
            .expect("keys");
    keys.push(format!("rule:{}", other.id));
    let before = ordered_names(&app.db, dylan_family()).await;
    let items: Vec<String> = keys.iter().map(|key| format!("\"{key}\"")).collect();

    let response = app
        .send_json(
            Method::PATCH,
            "/rules/reorder",
            &format!("{{\"items\":[{}]}}", items.join(",")),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ordered_names(&app.db, dylan_family()).await, before);
    let position: i32 = sqlx::query_scalar("SELECT position FROM rules WHERE id = $1")
        .bind(other.id)
        .fetch_one(&*app.db)
        .await
        .expect("position");
    assert_eq!(position, 1);
}

#[tokio::test]
async fn creates_a_rule_in_a_new_group() {
    let app = SignedIn::admin().await;
    let rules = rule_count(&app).await;
    let groups = count(&app, "rule_groups").await;

    app.send(
        Method::POST,
        "/rules",
        &form(&[
            ("rule[resource_type]", "transaction"),
            ("rule[new_rule_group_name]", "  Subscriptions "),
            (
                "rule[conditions_attributes][0][condition_type]",
                "transaction_name",
            ),
            ("rule[conditions_attributes][0][operator]", "like"),
            ("rule[conditions_attributes][0][value]", "netflix"),
            (
                "rule[actions_attributes][0][action_type]",
                "exclude_transaction",
            ),
        ]),
    )
    .await;

    assert_eq!(rule_count(&app).await, rules + 1);
    assert_eq!(count(&app, "rule_groups").await, groups + 1);
    let name: String = sqlx::query_scalar(
        "SELECT g.name FROM rules r JOIN rule_groups g ON g.id = r.rule_group_id ORDER BY r.created_at DESC LIMIT 1",
    )
    .fetch_one(&*app.db)
    .await
    .expect("group");
    assert_eq!(name, "Subscriptions");
}

#[tokio::test]
async fn shows_the_error_of_an_invalid_new_group_name() {
    let app = SignedIn::admin().await;
    let rule = label("one");

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{rule}"),
            &form(&[("rule[new_rule_group_name]", &"x".repeat(101))]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let group: Option<Uuid> = sqlx::query_scalar("SELECT rule_group_id FROM rules WHERE id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("group");
    assert_eq!(group, None);
    assert!(body(response).await.contains("New group"));
}

#[tokio::test]
async fn rejects_a_group_id_that_does_not_exist_or_belongs_to_another_family() {
    let app = SignedIn::admin().await;
    let rule = label("one");
    let foreign = feat_rules::groups::create(&app.db, empty_family(), "Foreign")
        .await
        .expect("group");

    for group in [Uuid::new_v4(), foreign.id] {
        let response = app
            .send(
                Method::PATCH,
                &format!("/rules/{rule}"),
                &form(&[("rule[rule_group_id]", &group.to_string())]),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let current: Option<Uuid> =
            sqlx::query_scalar("SELECT rule_group_id FROM rules WHERE id = $1")
                .bind(rule)
                .fetch_one(&*app.db)
                .await
                .expect("group");
        assert_eq!(current, None);
    }
}

#[tokio::test]
async fn deleting_all_rules_deletes_their_groups_too() {
    let app = SignedIn::admin().await;
    feat_rules::groups::create(&app.db, dylan_family(), "Bills")
        .await
        .expect("group");

    let response = app.send(Method::DELETE, "/rules/destroy_all", "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    let rules: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rules WHERE family_id = $1")
        .bind(dylan_family())
        .fetch_one(&*app.db)
        .await
        .expect("count");
    let groups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rule_groups WHERE family_id = $1")
        .bind(dylan_family())
        .fetch_one(&*app.db)
        .await
        .expect("count");
    assert_eq!((rules, groups), (0, 0));
}

#[tokio::test]
async fn can_destroy_conditions_and_actions_while_editing() {
    let app = SignedIn::admin().await;
    let rule = label("one");
    let condition: Uuid = sqlx::query_scalar("SELECT id FROM rule_conditions WHERE rule_id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("condition");
    let action: Uuid = sqlx::query_scalar("SELECT id FROM rule_actions WHERE rule_id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("action");

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{rule}"),
            &form(&[
                ("rule[conditions_attributes][0][id]", &condition.to_string()),
                ("rule[conditions_attributes][0][_destroy]", "true"),
                (
                    "rule[conditions_attributes][1][condition_type]",
                    "transaction_name",
                ),
                ("rule[conditions_attributes][1][operator]", "like"),
                ("rule[conditions_attributes][1][value]", "new_condition"),
                ("rule[actions_attributes][0][id]", &action.to_string()),
                ("rule[actions_attributes][0][_destroy]", "true"),
                (
                    "rule[actions_attributes][1][action_type]",
                    "set_transaction_tags",
                ),
                ("rule[actions_attributes][1][value]", &category("one")),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let conditions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rule_conditions WHERE rule_id = $1")
            .bind(rule)
            .fetch_one(&*app.db)
            .await
            .expect("count");
    let actions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rule_actions WHERE rule_id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("count");
    assert_eq!((conditions, actions), (1, 1));
}

#[tokio::test]
async fn can_destroy_rule() {
    let app = SignedIn::admin().await;
    let rules = rule_count(&app).await;
    let conditions = count(&app, "rule_conditions").await;
    let actions = count(&app, "rule_actions").await;

    let response = app
        .send(Method::DELETE, &format!("/rules/{}", label("one")), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    assert_eq!(rule_count(&app).await, rules - 1);
    assert_eq!(count(&app, "rule_conditions").await, conditions - 1);
    assert_eq!(count(&app, "rule_actions").await, actions - 1);
}

#[tokio::test]
async fn should_get_confirm_and_confirm_all() {
    let app = SignedIn::admin().await;
    assert_eq!(app.get("/rules/confirm_all").await.status(), StatusCode::OK);
    assert_eq!(
        app.get(&format!("/rules/{}/confirm", label("one")))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn confirm_says_the_active_rules_above_run_first() {
    let app = SignedIn::admin().await;
    let input = feat_rules::save::RuleInput {
        name: Some("Below".into()),
        resource_type: Some("transaction".into()),
        active: Some(false),
        conditions: vec![condition("transaction_name", "like", Some("starbucks"))],
        actions: vec![action("exclude_transaction", None)],
        ..Default::default()
    };
    let below = save_rule(&app.db, dylan_family(), &input).await;
    sqlx::query("UPDATE rules SET active = TRUE WHERE id = $1")
        .bind(label("one"))
        .execute(&*app.db)
        .await
        .expect("activated");

    let html = body(app.get(&format!("/rules/{}/confirm", below.id)).await).await;

    assert!(html.contains("active rule above it runs first"));
}

#[tokio::test]
async fn apply_activates_the_rule_and_queues_the_run() {
    let app = SignedIn::admin().await;
    let rule = label("one");

    let response = app
        .send(Method::POST, &format!("/rules/{rule}/apply"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    let active: bool = sqlx::query_scalar("SELECT active FROM rules WHERE id = $1")
        .bind(rule)
        .fetch_one(&*app.db)
        .await
        .expect("active");
    assert!(active);
    let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rsure_jobs WHERE name = 'RuleJob'")
        .fetch_one(&*app.db)
        .await
        .expect("count");
    assert_eq!(queued, 1);
}

#[tokio::test]
async fn apply_all_enqueues_job_and_redirects() {
    let app = SignedIn::admin().await;

    let response = app.send(Method::POST, "/rules/apply_all", "").await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    let queued: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM rsure_jobs WHERE name = 'ApplyAllRulesJob'")
            .fetch_one(&*app.db)
            .await
            .expect("count");
    assert_eq!(queued, 1);
}

#[tokio::test]
async fn update_destroys_a_condition_group_marked_for_destruction_with_its_sub_conditions() {
    let app = SignedIn::admin().await;
    let input = feat_rules::save::RuleInput {
        name: Some("Grouped rule".into()),
        resource_type: Some("transaction".into()),
        conditions: vec![
            condition("transaction_name", "like", Some("Groceries")),
            feat_rules::save::ConditionInput {
                condition_type: Some("compound".into()),
                operator: Some("or".into()),
                subs: vec![condition("transaction_name", "like", Some("Coffee"))],
                ..Default::default()
            },
        ],
        actions: vec![action("exclude_transaction", None)],
        ..Default::default()
    };
    let rule = save_rule(&app.db, dylan_family(), &input).await;
    let plain: Uuid = sqlx::query_scalar(
        "SELECT id FROM rule_conditions WHERE rule_id = $1 AND condition_type = 'transaction_name'",
    )
    .bind(rule.id)
    .fetch_one(&*app.db)
    .await
    .expect("plain");
    let group: Uuid = sqlx::query_scalar(
        "SELECT id FROM rule_conditions WHERE rule_id = $1 AND condition_type = 'compound'",
    )
    .bind(rule.id)
    .fetch_one(&*app.db)
    .await
    .expect("group");
    let sub: Uuid = sqlx::query_scalar("SELECT id FROM rule_conditions WHERE parent_id = $1")
        .bind(group)
        .fetch_one(&*app.db)
        .await
        .expect("sub");
    let before = count(&app, "rule_conditions").await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/rules/{}", rule.id),
            &form(&[
                ("rule[conditions_attributes][0][id]", &plain.to_string()),
                (
                    "rule[conditions_attributes][0][condition_type]",
                    "transaction_name",
                ),
                ("rule[conditions_attributes][0][operator]", "like"),
                ("rule[conditions_attributes][0][value]", "Groceries"),
                ("rule[conditions_attributes][0][_destroy]", "false"),
                ("rule[conditions_attributes][1][id]", &group.to_string()),
                ("rule[conditions_attributes][1][condition_type]", "compound"),
                ("rule[conditions_attributes][1][operator]", "or"),
                ("rule[conditions_attributes][1][_destroy]", "1"),
                (
                    "rule[conditions_attributes][1][sub_conditions_attributes][0][id]",
                    &sub.to_string(),
                ),
                (
                    "rule[conditions_attributes][1][sub_conditions_attributes][0][condition_type]",
                    "transaction_name",
                ),
                (
                    "rule[conditions_attributes][1][sub_conditions_attributes][0][operator]",
                    "like",
                ),
                (
                    "rule[conditions_attributes][1][sub_conditions_attributes][0][value]",
                    "Coffee",
                ),
                (
                    "rule[conditions_attributes][1][sub_conditions_attributes][0][_destroy]",
                    "false",
                ),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(count(&app, "rule_conditions").await, before - 2);
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM rule_conditions WHERE rule_id = $1")
        .bind(rule.id)
        .fetch_all(&*app.db)
        .await
        .expect("ids");
    assert_eq!(left, vec![plain]);
}

#[tokio::test]
async fn rejects_a_null_byte_in_a_condition_instead_of_returning_a_server_error() {
    let app = SignedIn::admin().await;
    let rules = rule_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rules",
            &form(&[
                ("rule[resource_type]", "transaction"),
                (
                    "rule[conditions_attributes][0][condition_type]",
                    "transaction_name",
                ),
                ("rule[conditions_attributes][0][operator]", "like"),
                ("rule[conditions_attributes][0][value]", "bad\0value"),
                (
                    "rule[actions_attributes][0][action_type]",
                    "exclude_transaction",
                ),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(rule_count(&app).await, rules);
}

#[tokio::test]
async fn index_shows_recent_runs() {
    let app = SignedIn::admin().await;
    sqlx::query(
        "INSERT INTO rule_runs (rule_id, rule_name, execution_type, status, transactions_queued, \
         transactions_processed, transactions_modified, executed_at, created_at, updated_at) \
         VALUES ($1, 'Rule one', 'manual', 'success', 3, 3, 2, $2, $2, $2)",
    )
    .bind(label("one"))
    .bind(now())
    .execute(&*app.db)
    .await
    .expect("run");

    let html = page(&app, "/rules").await;

    let cells = select_texts(&html, "table tbody tr td");
    assert!(cells.contains(&"Rule one".to_string()));
    assert!(cells.contains(&"3 / 3 / 2 / 1".to_string()));
}

#[tokio::test]
async fn member_can_create_rule() {
    let app = SignedIn::as_user(MEMBER).await;
    let rules = rule_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rules",
            &form(&[
                ("rule[resource_type]", "transaction"),
                (
                    "rule[conditions_attributes][0][condition_type]",
                    "transaction_name",
                ),
                ("rule[conditions_attributes][0][operator]", "like"),
                ("rule[conditions_attributes][0][value]", "netflix"),
                (
                    "rule[actions_attributes][0][action_type]",
                    "exclude_transaction",
                ),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(rule_count(&app).await, rules + 1);
}

#[ignore = "roles: single-user RSure has no guest role, so the guest is not refused (see WS-43)"]
#[tokio::test]
async fn guest_cannot_create_rule() {
    let app = SignedIn::as_user(GUEST).await;
    let rules = rule_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rules",
            &form(&[("rule[resource_type]", "transaction")]),
        )
        .await;

    assert_eq!(rule_count(&app).await, rules);
    assert_eq!(location(&response), "/accounts");
}
