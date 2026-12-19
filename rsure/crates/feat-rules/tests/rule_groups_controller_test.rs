//! `RuleGroupsControllerTest`.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use uuid::Uuid;

async fn create_group(app: &SignedIn, family: Uuid, name: &str) -> Uuid {
    feat_rules::groups::create(&app.db, family, name)
        .await
        .expect("group")
        .id
}

async fn group_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM rule_groups")
        .fetch_one(&*app.db)
        .await
        .expect("count")
}

async fn rule_in_group(app: &SignedIn, group: Option<Uuid>, active: bool) -> Uuid {
    let input = feat_rules::save::RuleInput {
        resource_type: Some("transaction".into()),
        active: Some(active),
        rule_group_id: group.map(Some),
        actions: vec![action("exclude_transaction", None)],
        ..Default::default()
    };
    save_rule(&app.db, dylan_family(), &input).await.id
}

async fn flash_after(app: &SignedIn, response: axum::response::Response) -> String {
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    body(app.get("/rules").await).await
}

#[tokio::test]
async fn new_renders_the_form() {
    let app = SignedIn::admin().await;
    let response = app.get("/rule_groups/new").await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("rule_group[name]"));
}

#[tokio::test]
async fn creates_a_group_at_the_end_of_the_list() {
    let app = SignedIn::admin().await;
    let before = group_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rule_groups",
            &form(&[("rule_group[name]", "Subscriptions")]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    assert_eq!(group_count(&app).await, before + 1);
    let last = feat_rules::layout::items(&app.db, dylan_family())
        .await
        .expect("items")
        .last()
        .map(feat_rules::layout::Item::key)
        .expect("an item");
    let id: Uuid = sqlx::query_scalar("SELECT id FROM rule_groups WHERE name = 'Subscriptions'")
        .fetch_one(&*app.db)
        .await
        .expect("group");
    assert_eq!(last, format!("group:{id}"));
}

#[tokio::test]
async fn rejects_a_duplicate_name() {
    let app = SignedIn::admin().await;
    create_group(&app, dylan_family(), "Food").await;
    let before = group_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rule_groups",
            &form(&[("rule_group[name]", "Food")]),
        )
        .await;

    assert_eq!(group_count(&app).await, before);
    let page = flash_after(&app, response).await;
    assert!(page.contains("already been taken"));
}

#[tokio::test]
async fn keeps_the_name_when_renaming_to_a_taken_one() {
    let app = SignedIn::admin().await;
    create_group(&app, dylan_family(), "Food").await;
    let other = create_group(&app, dylan_family(), "Housing").await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/rule_groups/{other}"),
            &form(&[("rule_group[name]", "Food")]),
        )
        .await;

    let page = flash_after(&app, response).await;
    assert!(page.contains("already been taken"));
    let name: String = sqlx::query_scalar("SELECT name FROM rule_groups WHERE id = $1")
        .bind(other)
        .fetch_one(&*app.db)
        .await
        .expect("name");
    assert_eq!(name, "Housing");
}

#[tokio::test]
async fn renames_a_group() {
    let app = SignedIn::admin().await;
    let group = create_group(&app, dylan_family(), "Food").await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/rule_groups/{group}"),
            &form(&[("rule_group[name]", "Groceries")]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    let name: String = sqlx::query_scalar("SELECT name FROM rule_groups WHERE id = $1")
        .bind(group)
        .fetch_one(&*app.db)
        .await
        .expect("name");
    assert_eq!(name, "Groceries");
}

#[tokio::test]
async fn deletes_a_group_and_keeps_its_rules() {
    let app = SignedIn::admin().await;
    let group = create_group(&app, dylan_family(), "Food").await;
    let rule = rule_in_group(&app, Some(group), true).await;
    let before = group_count(&app).await;

    let response = app
        .send(Method::DELETE, &format!("/rule_groups/{group}"), "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(group_count(&app).await, before - 1);
    let group_id: Option<Uuid> =
        sqlx::query_scalar("SELECT rule_group_id FROM rules WHERE id = $1")
            .bind(rule)
            .fetch_one(&*app.db)
            .await
            .expect("rule");
    assert_eq!(group_id, None);
}

#[tokio::test]
async fn reorders_the_rules_of_a_group() {
    let app = SignedIn::admin().await;
    let group = create_group(&app, dylan_family(), "Food").await;
    let first = rule_in_group(&app, Some(group), true).await;
    let second = rule_in_group(&app, Some(group), true).await;

    let json = format!("{{\"rule_ids\":[\"{second}\",\"{first}\"]}}");
    let response = app
        .send_json(
            Method::PATCH,
            &format!("/rule_groups/{group}/reorder"),
            &json,
        )
        .await;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let order: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM rules WHERE rule_group_id = $1 ORDER BY position, created_at, id",
    )
    .bind(group)
    .fetch_all(&*app.db)
    .await
    .expect("order");
    assert_eq!(order, vec![second, first]);
}

#[tokio::test]
async fn reorder_rejects_rules_outside_the_group() {
    let app = SignedIn::admin().await;
    let group = create_group(&app, dylan_family(), "Food").await;
    let first = rule_in_group(&app, Some(group), true).await;
    let outside = rule_in_group(&app, None, true).await;

    let json = format!("{{\"rule_ids\":[\"{first}\",\"{outside}\"]}}");
    let response = app
        .send_json(
            Method::PATCH,
            &format!("/rule_groups/{group}/reorder"),
            &json,
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn switches_all_rules_of_a_group_on_and_off() {
    let app = SignedIn::admin().await;
    let group = create_group(&app, dylan_family(), "Food").await;
    let rule = rule_in_group(&app, Some(group), false).await;
    let active = || async {
        sqlx::query_scalar::<_, bool>("SELECT active FROM rules WHERE id = $1")
            .bind(rule)
            .fetch_one(&*app.db)
            .await
            .expect("active")
    };

    let response = app
        .send(
            Method::PATCH,
            &format!("/rule_groups/{group}/activation?active=true"),
            "",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/rules");
    assert!(active().await);

    app.send(
        Method::PATCH,
        &format!("/rule_groups/{group}/activation?active=false"),
        "",
    )
    .await;
    assert!(!active().await);
}

#[tokio::test]
async fn groups_of_another_family_are_not_found() {
    let app = SignedIn::admin().await;
    let foreign = create_group(&app, empty_family(), "Foreign").await;

    let renamed = app
        .send(
            Method::PATCH,
            &format!("/rule_groups/{foreign}"),
            &form(&[("rule_group[name]", "Taken")]),
        )
        .await;
    assert_eq!(renamed.status(), StatusCode::NOT_FOUND);
    let activated = app
        .send(
            Method::PATCH,
            &format!("/rule_groups/{foreign}/activation?active=true"),
            "",
        )
        .await;
    assert_eq!(activated.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        app.get(&format!("/rule_groups/{foreign}/edit"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let reordered = app
        .send_json(
            Method::PATCH,
            &format!("/rule_groups/{foreign}/reorder"),
            "{\"rule_ids\":[]}",
        )
        .await;
    assert_eq!(reordered.status(), StatusCode::NOT_FOUND);
    let deleted = app
        .send(Method::DELETE, &format!("/rule_groups/{foreign}"), "")
        .await;
    assert_eq!(deleted.status(), StatusCode::NOT_FOUND);
    let name: String = sqlx::query_scalar("SELECT name FROM rule_groups WHERE id = $1")
        .bind(foreign)
        .fetch_one(&*app.db)
        .await
        .expect("name");
    assert_eq!(name, "Foreign");
}

#[ignore = "roles: single-user RSure has no guest role, so the guest is not refused (see WS-43)"]
#[tokio::test]
async fn guests_cannot_change_groups() {
    let app = SignedIn::as_user(GUEST).await;
    let before = group_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/rule_groups",
            &form(&[("rule_group[name]", "Guest group")]),
        )
        .await;

    assert_eq!(group_count(&app).await, before);
    assert_eq!(location(&response), "/accounts");
}
