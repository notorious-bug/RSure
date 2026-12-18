//! Sure's `categories_controller_test`: the categories pages, the JSON create used by the quick
//! create, merging, the lock and bootstrap.

mod common;

use axum::http::{Method, StatusCode};
use common::{GUEST, MEMBER, SignedIn, body, document, location, select_count, select_texts};
use feat_taxonomy::models::category::COLORS;
use kernel::test_support::{capture_sql, identify};
use uuid::Uuid;

/// `Category.count` for the family of the signed-in user.
async fn category_count(app: &SignedIn) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM categories WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// The newest category of the Dylan family with `name`, as `Category.order(:created_at).last`.
async fn category_named(app: &SignedIn, name: &str) -> (Uuid, String, Option<Uuid>) {
    sqlx::query_as(
        "SELECT id, color, parent_id FROM categories WHERE family_id = $1 AND name = $2 \
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(identify("dylan_family"))
    .bind(name)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

async fn transaction_category(app: &SignedIn, transaction: &str) -> Option<Uuid> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1")
        .bind(identify(transaction))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

async fn set_locked(app: &SignedIn, locked: bool) {
    sqlx::query("UPDATE families SET categories_locked = $1 WHERE id = $2")
        .bind(locked)
        .bind(identify("dylan_family"))
        .execute(&*app.db)
        .await
        .unwrap();
}

async fn categories_locked(app: &SignedIn) -> bool {
    sqlx::query_scalar("SELECT categories_locked FROM families WHERE id = $1")
        .bind(identify("dylan_family"))
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

/// `category[...]` form fields for a create or update request.
fn category_form(name: &str, color: &str) -> String {
    format!(
        "category[name]={}&category[color]={}",
        form_escape(name),
        form_escape(color)
    )
}

/// Percent-encodes a value for an urlencoded body, so `&` and `#` in a name stay in the value.
fn form_escape(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn index() {
    let app = SignedIn::admin().await;
    let food = identify("food_and_drink");

    let response = app.get("/categories").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(
            &html,
            &format!("#category_{food} > [data-testid='category-content']")
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            &format!("#category_{food} > [data-testid='category-actions']")
        ),
        1
    );
    assert_eq!(
        select_texts(
            &html,
            &format!("#category_{food} [data-testid='category-name']")
        ),
        vec!["Food & Drink".to_string()]
    );
}

#[tokio::test]
async fn index_avoids_per_category_subcategory_and_transaction_existence_queries() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let account = identify("depository");
    for idx in 0..4 {
        let parent: Uuid = sqlx::query_scalar(
            "INSERT INTO categories (name, color, lucide_icon, family_id, created_at, updated_at) \
             VALUES ($1, '#000000', 'folder', $2, now(), now()) RETURNING id",
        )
        .bind(format!("Performance Parent {idx}"))
        .bind(family)
        .fetch_one(&*app.db)
        .await
        .unwrap();
        let child: Uuid = sqlx::query_scalar(
            "INSERT INTO categories (name, color, lucide_icon, family_id, parent_id, created_at, updated_at) \
             VALUES ($1, '#111111', 'folder', $2, $3, now(), now()) RETURNING id",
        )
        .bind(format!("Performance Child {idx}"))
        .bind(family)
        .bind(parent)
        .fetch_one(&*app.db)
        .await
        .unwrap();
        common::insert_transaction(&app.db, account, Some(child), None).await;
    }

    let (response, queries) = capture_sql(app.get("/categories")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_texts(&html, "[data-testid='category-name']")
            .iter()
            .filter(|name| name.as_str() == "Performance Parent 0")
            .count(),
        1
    );
    assert!(
        queries
            .iter()
            .all(|query| !query.contains("FROM categories WHERE parent_id ="))
    );
    assert!(
        queries
            .iter()
            .all(|query| !query.contains("FROM transactions WHERE category_id ="))
    );
}

#[tokio::test]
async fn new() {
    let app = SignedIn::admin().await;

    let response = app.get("/categories/new").await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn create() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;
    let color = COLORS[3];

    let response = app
        .send(
            Method::POST,
            "/categories",
            &category_form("New Category", color),
        )
        .await;

    assert_eq!(category_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    let (_, created_color, _) = category_named(&app, "New Category").await;
    assert_eq!(created_color, color);
}

#[tokio::test]
async fn create_fails_if_name_is_not_unique() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &category_form("Food & Drink", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn create_as_json_returns_rendered_category_option() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;
    let color = COLORS[0];

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &category_form("JSON Category", color),
        )
        .await;

    assert_eq!(category_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    let (created_id, created_color, _) = category_named(&app, "JSON Category").await;
    assert_eq!(json["name"], "JSON Category");
    assert_eq!(json["color"], color);
    assert_eq!(json["id"], created_id.to_string());
    assert_eq!(created_color, color);
    let html = json["html"].as_str().unwrap();
    assert!(html.contains("JSON Category"));
    assert!(html.contains(&created_id.to_string()));
}

#[tokio::test]
async fn create_as_json_returns_errors_for_invalid_category() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &category_form("Food & Drink", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    assert!(!json["errors"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn create_as_json_with_a_parent_makes_a_subcategory() {
    let app = SignedIn::admin().await;
    let parent = identify("food_and_drink");
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &format!(
                "category[name]=JSON Subcategory&category[color]={}&category[parent_id]={parent}",
                COLORS[0]
            ),
        )
        .await;

    assert_eq!(category_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    let (created_id, _, created_parent) = category_named(&app, "JSON Subcategory").await;
    assert_eq!(created_id.to_string(), json["id"].as_str().unwrap());
    assert_eq!(created_parent, Some(parent));
    assert!(
        json["html"]
            .as_str()
            .unwrap()
            .contains("category-select-subcategory-indicator")
    );
}

#[tokio::test]
async fn create_as_json_rejects_a_parent_from_another_family() {
    let app = SignedIn::admin().await;
    let foreign_parent: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (name, color, lucide_icon, family_id, created_at, updated_at) \
         VALUES ('Foreign Parent', '#123456', 'folder', $1, now(), now()) RETURNING id",
    )
    .bind(identify("empty"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &format!(
                "category[name]=Sneaky Child&category[color]={}&category[parent_id]={foreign_parent}",
                COLORS[0]
            ),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    // The inline create reads `errors` first (then `error`, then `message`).
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    assert!(
        json["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e == "Parent is invalid")
    );
}

#[tokio::test]
async fn create_and_assign_to_transaction() {
    let app = SignedIn::admin().await;
    let transaction = identify("one");
    let before = category_count(&app).await;
    let color = COLORS[4];

    let response = app
        .send(
            Method::POST,
            "/categories",
            &format!(
                "transaction_id={transaction}&{}",
                category_form("New Category", color)
            ),
        )
        .await;

    assert_eq!(category_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    let (created_id, created_color, _) = category_named(&app, "New Category").await;
    assert_eq!(created_color, color);
    assert_eq!(transaction_category(&app, "one").await, Some(created_id));
}

#[tokio::test]
async fn edit() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!("/categories/{}/edit", identify("food_and_drink")))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn update() {
    let app = SignedIn::admin().await;
    let income = identify("income");
    let new_color = COLORS[0];

    let response = app
        .send(
            Method::PATCH,
            &format!("/categories/{income}"),
            &category_form("New Name", new_color),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    let (name, color): (String, String) =
        sqlx::query_as("SELECT name, color FROM categories WHERE id = $1")
            .bind(income)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(name, "New Name");
    assert_eq!(color, new_color);
}

#[ignore = "roles: single-user RSure has no guest role, so the guest is not refused (see brief)"]
#[tokio::test]
async fn guest_cannot_create_category() {
    let app = SignedIn::as_user(GUEST).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &category_form("Guest Category", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
}

#[ignore = "roles: single-user RSure has no guest role, so the guest is not refused (see brief)"]
#[tokio::test]
async fn guest_cannot_destroy_category() {
    let app = SignedIn::as_user(GUEST).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::DELETE,
            &format!("/categories/{}", identify("food_and_drink")),
            "",
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
}

#[ignore = "roles: single-user RSure has one user, always admin; there is no member role to test (see brief)"]
#[tokio::test]
async fn member_can_create_category() {
    let app = SignedIn::as_user(MEMBER).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &category_form("Member Category", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before + 1);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
}

#[tokio::test]
async fn create_refuses_a_parent_that_is_not_an_id() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &format!(
                "{}&category[parent_id]=not-an-id",
                category_form("Odd Parent", COLORS[0])
            ),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn create_for_a_transaction_of_another_family_creates_nothing() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &format!(
                "{}&transaction_id={}",
                category_form("Stray", COLORS[0]),
                Uuid::from_u128(0x0bad)
            ),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bootstrap() {
    let app = SignedIn::admin().await;
    let before = category_count(&app).await;

    // 22 default categories minus 2 that already exist in fixtures (Income, Food & Drink)
    let response = app.send(Method::POST, "/categories/bootstrap", "").await;

    assert_eq!(category_count(&app).await, before + 20);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
}

#[tokio::test]
async fn merge_renders_in_the_settings_layout() {
    let app = SignedIn::admin().await;

    let response = app.get("/categories/merge").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(
            &html,
            r#"nav[aria-label="Settings"] a[href="/categories"][aria-current="page"]"#
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            "form[action='/categories/perform_merge'] button[type='submit']"
        ),
        1
    );
}

#[tokio::test]
async fn merge_renders_without_the_settings_layout_for_modal_frame_requests() {
    let app = SignedIn::admin().await;

    let response = app
        .get_with("/categories/merge", &[("turbo-frame", "modal")])
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    assert!(!text.to_lowercase().contains("<html"));
    assert!(!text.contains("<turbo-frame id=\"modal\"></turbo-frame>"));
    assert_eq!(select_count(&document(&text), "dialog"), 1);
}

#[tokio::test]
async fn merge_orders_subcategories_immediately_after_their_parent() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let parent: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (name, color, lucide_icon, family_id, created_at, updated_at) \
         VALUES ('Zoo', '#000000', 'folder', $1, now(), now()) RETURNING id",
    )
    .bind(family)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    let child: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (name, color, lucide_icon, family_id, parent_id, created_at, updated_at) \
         VALUES ('Apple', '#111111', 'folder', $1, $2, now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(parent)
    .fetch_one(&*app.db)
    .await
    .unwrap();

    let response = app.get("/categories/merge").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    let form = "form[action='/categories/perform_merge']";
    let category_ids = option_values(&html, form);
    let source_ids = input_values(&html, form, "source_ids[]");
    let parent_index = category_ids
        .iter()
        .position(|id| *id == parent.to_string())
        .unwrap();
    let child_index = category_ids
        .iter()
        .position(|id| *id == child.to_string())
        .unwrap();
    assert_eq!(parent_index + 1, child_index);
    assert_eq!(category_ids, source_ids);
}

/// `data-value` of every `[data-select-target='option']` under the form.
fn option_values(html: &scraper::Html, form: &str) -> Vec<String> {
    let selector = format!("{form} [data-select-target='option']");
    html.select(&scraper::Selector::parse(&selector).unwrap())
        .filter_map(|option| option.value().attr("data-value").map(str::to_string))
        .collect()
}

/// `value` of every `input[name=...]` under the form.
fn input_values(html: &scraper::Html, form: &str, name: &str) -> Vec<String> {
    let selector = format!("{form} input[name='{name}']");
    html.select(&scraper::Selector::parse(&selector).unwrap())
        .filter_map(|input| input.value().attr("value").map(str::to_string))
        .collect()
}

#[tokio::test]
async fn merge_selected_categories_into_an_existing_category() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let target: Uuid = insert_category(&app, family, "Dining", None).await;
    let source: Uuid = insert_category(&app, family, "Coffee Shops", None).await;
    common::insert_transaction(&app.db, identify("depository"), Some(source), None).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={target}&source_ids[]={source}"),
        )
        .await;

    assert_eq!(category_count(&app).await, before - 1);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>(
            "SELECT category_id FROM transactions WHERE category_id = $1 LIMIT 1"
        )
        .bind(target)
        .fetch_one(&*app.db)
        .await
        .unwrap(),
        target
    );
    assert!(!category_exists_by_id(&app, source).await);
}

/// Inserts a category of `family` and returns its id.
async fn insert_category(app: &SignedIn, family: Uuid, name: &str, parent: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO categories (name, color, lucide_icon, family_id, parent_id, created_at, updated_at) \
         VALUES ($1, '#000000', 'folder', $2, $3, now(), now()) RETURNING id",
    )
    .bind(name)
    .bind(family)
    .bind(parent)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

async fn category_exists_by_id(app: &SignedIn, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1)")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn merge_rejects_selecting_the_target_as_a_source() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let target = insert_category(&app, family, "Self Target", None).await;
    let source = insert_category(&app, family, "Self Source", None).await;

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={target}&source_ids[]={target}&source_ids[]={source}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories/merge");
    assert!(category_exists_by_id(&app, target).await);
    assert!(category_exists_by_id(&app, source).await);
}

#[tokio::test]
async fn merge_rejects_parent_category_into_any_descendant() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let parent = insert_category(&app, family, "Parent Category", None).await;
    let child = insert_category(&app, family, "Child Category", Some(parent)).await;
    let grandchild = insert_category(&app, family, "Grandchild Category", None).await;
    // Category validation normally prevents this depth; the merger still guards
    // against stale or imported data with deeper hierarchies.
    sqlx::query("UPDATE categories SET parent_id = $1 WHERE id = $2")
        .bind(child)
        .bind(grandchild)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={grandchild}&source_ids[]={parent}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories/merge");
    assert!(category_exists_by_id(&app, parent).await);
}

#[tokio::test]
async fn merge_reparents_source_children_to_target_category() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let target = insert_category(&app, family, "Target Category", None).await;
    let source = insert_category(&app, family, "Source Category", None).await;
    let child = insert_category(&app, family, "Source Child Category", Some(source)).await;

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={target}&source_ids[]={source}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    let child_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_id FROM categories WHERE id = $1")
            .bind(child)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(child_parent, Some(target));
    assert!(!category_exists_by_id(&app, source).await);
}

#[tokio::test]
async fn merge_rejects_moving_source_children_under_a_subcategory_target() {
    let app = SignedIn::admin().await;
    let family = identify("dylan_family");
    let parent = insert_category(&app, family, "Target Parent Category", None).await;
    let target = insert_category(&app, family, "Target Subcategory", Some(parent)).await;
    let source = insert_category(&app, family, "Source With Child", None).await;
    let child = insert_category(&app, family, "Source Child", Some(source)).await;

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={target}&source_ids[]={source}"),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories/merge");
    assert!(category_exists_by_id(&app, source).await);
    let child_parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_id FROM categories WHERE id = $1")
            .bind(child)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(child_parent, Some(source));
}

#[tokio::test]
async fn merge_ignores_categories_outside_current_family() {
    let app = SignedIn::admin().await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (name, color, lucide_icon, family_id, created_at, updated_at) \
         VALUES ('Other Family Category', '#000000', 'shapes', $1, now(), now()) RETURNING id",
    )
    .bind(identify("empty"))
    .fetch_one(&*app.db)
    .await
    .unwrap();

    let response = app
        .send(
            Method::POST,
            "/categories/perform_merge",
            &format!("target_id={}&source_ids[]={other}", identify("income")),
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories/merge");
    assert!(category_exists_by_id(&app, other).await);
}

#[tokio::test]
async fn new_renders_a_locked_dialog_when_categories_are_locked() {
    let app = SignedIn::admin().await;
    set_locked(&app, true).await;

    let response = app.get("/categories/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let text = body(response).await;
    let html = document(&text);
    assert_eq!(select_count(&html, "turbo-frame#modal dialog"), 1);
    assert!(
        text.contains(
            "Category creation is locked. Imports and bank syncs can still add categories."
        )
    );
}

#[tokio::test]
async fn create_is_blocked_when_categories_are_locked() {
    let app = SignedIn::admin().await;
    set_locked(&app, true).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories",
            &category_form("Locked Out", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
}

#[tokio::test]
async fn create_as_json_reports_the_locked_error() {
    let app = SignedIn::admin().await;
    set_locked(&app, true).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &category_form("Locked Out", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    assert!(
        json["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e == "Categories are locked. Unlock them to add a new category.")
    );
}

#[ignore = "roles: single-user RSure is always admin, so the member lock explanation is not reachable (see brief)"]
#[tokio::test]
async fn create_as_json_shows_members_the_lock_explanation_without_the_unlock_instruction() {
    let app = SignedIn::as_user(MEMBER).await;
    set_locked(&app, true).await;
    let before = category_count(&app).await;

    let response = app
        .send(
            Method::POST,
            "/categories.json",
            &category_form("Locked Out", COLORS[0]),
        )
        .await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let json: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
    let errors: Vec<&str> = json["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e.as_str())
        .collect();
    assert!(errors.contains(
        &"Category creation is locked. Imports and bank syncs can still add categories."
    ));
    assert!(!errors.contains(&"Categories are locked. Unlock them to add a new category."));
}

#[tokio::test]
async fn bootstrap_is_blocked_when_categories_are_locked() {
    let app = SignedIn::admin().await;
    set_locked(&app, true).await;
    let before = category_count(&app).await;

    let response = app.send(Method::POST, "/categories/bootstrap", "").await;

    assert_eq!(category_count(&app).await, before);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
}

#[tokio::test]
async fn admin_can_lock_and_unlock_categories() {
    let app = SignedIn::admin().await;
    assert!(!categories_locked(&app).await);

    let response = app
        .send(Method::PATCH, "/categories/toggle_lock?locked=true", "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/categories");
    assert!(categories_locked(&app).await);

    app.send(Method::PATCH, "/categories/toggle_lock?locked=false", "")
        .await;

    assert!(!categories_locked(&app).await);
}

#[tokio::test]
async fn locking_twice_keeps_categories_locked() {
    let app = SignedIn::admin().await;

    app.send(Method::PATCH, "/categories/toggle_lock?locked=true", "")
        .await;
    app.send(Method::PATCH, "/categories/toggle_lock?locked=true", "")
        .await;

    assert!(categories_locked(&app).await);
}

#[tokio::test]
async fn toggle_lock_accepts_a_json_boolean_locked_value() {
    let app = SignedIn::admin().await;

    app.send_json(
        Method::PATCH,
        "/categories/toggle_lock",
        r#"{"locked": true}"#,
    )
    .await;

    assert!(categories_locked(&app).await);
}

#[tokio::test]
async fn toggle_lock_rejects_a_non_boolean_locked_value() {
    let app = SignedIn::admin().await;

    let response = app
        .send(Method::PATCH, "/categories/toggle_lock", "locked=banana")
        .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!categories_locked(&app).await);
}

#[ignore = "roles: single-user RSure is always admin, so no user is refused the lock (see brief)"]
#[tokio::test]
async fn non_admin_cannot_toggle_the_category_lock() {
    let app = SignedIn::as_user(MEMBER).await;

    let response = app
        .send(Method::PATCH, "/categories/toggle_lock?locked=true", "")
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert!(!categories_locked(&app).await);
}

#[tokio::test]
#[ignore = "sharing: Sure's Account.annotatable_by(Current.user) is dropped in single-user RSure (see brief)"]
async fn create_does_not_categorize_a_transaction_on_an_account_the_member_cannot_annotate() {}

#[tokio::test]
#[ignore = "sharing: account shares (read_write annotate tier) are dropped in single-user RSure (see brief)"]
async fn create_categorizes_a_transaction_on_an_account_shared_with_the_member_at_the_annotate_tier()
 {
}

#[tokio::test]
#[ignore = "mocha stub of Category::Merger#merge! raising RecordNotDestroyed: the Rust merger has no injection point; typed errors are covered in tests/category_merger.rs"]
async fn merge_redirects_when_a_source_category_cannot_be_destroyed() {}
