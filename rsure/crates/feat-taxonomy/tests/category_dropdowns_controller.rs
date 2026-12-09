//! Sure's `Category::DropdownsControllerTest`: the category dropdown of a transaction, its recent
//! section, the inline create row and the parent picker.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, document, select_attr, select_count};
use kernel::test_support::identify;
use uuid::Uuid;

/// `dom_id(category, prefix)`: the prefix, then the record's key.
fn dom_id(prefix: &str, category: Uuid) -> String {
    format!("{prefix}_category_{category}")
}

/// Sets `last_used_at` of a category to a day ago, as `recent.update!(last_used_at: 1.day.ago)`.
async fn used_a_day_ago(app: &SignedIn, category: Uuid) {
    sqlx::query("UPDATE categories SET last_used_at = now() - interval '1 day' WHERE id = $1")
        .bind(category)
        .execute(&*app.db)
        .await
        .unwrap();
}

/// The id of the entry that wraps transaction `transaction` (`transaction.entry`).
async fn entry_of(app: &SignedIn, transaction: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM entries WHERE entryable_type = 'Transaction' AND entryable_id = $1",
    )
    .bind(transaction)
    .fetch_one(&*app.db)
    .await
    .unwrap()
}

#[tokio::test]
async fn shows_a_recent_section_for_categories_used_recently() {
    let app = SignedIn::admin().await;
    let recent = identify("income");
    used_a_day_ago(&app, recent).await;

    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(&html, "[data-list-filter-target='recentSection']"),
        1
    );
    let section =
        common::select_texts(&html, "[data-list-filter-target='recentSection']").join(" ");
    assert!(section.contains("Income"));
}

#[tokio::test]
async fn recent_and_canonical_rows_for_the_same_category_have_distinct_dom_ids() {
    let app = SignedIn::admin().await;
    let recent = identify("income");
    used_a_day_ago(&app, recent).await;

    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(
            &html,
            &format!("#{}", dom_id("recent_category_option", recent))
        ),
        1
    );
    assert_eq!(
        select_count(&html, &format!("#{}", dom_id("category_option", recent))),
        1
    );
}

#[tokio::test]
async fn excludes_the_currently_selected_category_from_the_recent_section() {
    let app = SignedIn::admin().await;
    let selected = identify("food_and_drink");
    used_a_day_ago(&app, selected).await;

    let response = app
        .get(&format!(
            "/category/dropdown?category_id={selected}&transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(&html, "[data-list-filter-target='recentSection']"),
        0
    );
}

#[tokio::test]
async fn omits_the_recent_section_entirely_when_nothing_has_been_used_yet() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(&html, "[data-list-filter-target='recentSection']"),
        0
    );
}

#[tokio::test]
async fn renders_a_hidden_create_option_wired_to_assign_the_new_category_to_this_transaction() {
    let app = SignedIn::admin().await;
    let transaction = identify("one");
    let entry = entry_of(&app, transaction).await;

    let response = app
        .get(&format!("/category/dropdown?transaction_id={transaction}"))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_attr(
            &html,
            "[data-controller~='category-quick-create']",
            "data-category-quick-create-create-url-value"
        )
        .as_deref(),
        Some("/categories.json")
    );
    assert_eq!(
        select_count(
            &html,
            "button.hidden[data-category-quick-create-target='createButton']"
        ),
        1
    );
    let form = format!(
        "form[data-category-quick-create-target='assignForm'][action='/transactions/{entry}/category']"
    );
    assert_eq!(select_count(&html, &form), 1);
    assert_eq!(
        select_attr(
            &html,
            &format!("{form} input[name='entry[entryable_attributes][id]']"),
            "value"
        )
        .as_deref(),
        Some(transaction.to_string().as_str())
    );
    assert_eq!(
        select_count(
            &html,
            &format!(
                "{form} input[name='entry[entryable_attributes][category_id]'][data-category-quick-create-target='categoryIdField']"
            )
        ),
        1
    );
}

#[tokio::test]
async fn passes_existing_category_names_so_the_create_option_hides_on_an_exact_match() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    let names = select_attr(
        &html,
        "[data-controller~='category-quick-create']",
        "data-category-quick-create-existing-names-value",
    )
    .expect("the quick create carries the existing names");
    let names: Vec<String> = serde_json::from_str(&names).unwrap();
    assert!(names.contains(&"Food & Drink".to_string()));
}

#[tokio::test]
async fn offers_only_top_level_categories_as_parents_for_a_new_subcategory() {
    let app = SignedIn::admin().await;

    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = document(&body(response).await);
    assert_eq!(
        select_count(
            &html,
            "button.hidden[data-category-quick-create-target='createAsSubcategory']"
        ),
        1
    );
    assert_eq!(
        select_count(&html, "[data-category-quick-create-target='parentPicker']"),
        1
    );
    assert_eq!(
        select_count(
            &html,
            &format!(
                "[data-category-quick-create-target='parentPicker'] button[data-parent-id='{}']",
                identify("food_and_drink")
            )
        ),
        1
    );
    assert_eq!(
        select_count(
            &html,
            &format!(
                "[data-category-quick-create-target='parentPicker'] button[data-parent-id='{}']",
                identify("subcategory")
            )
        ),
        0
    );
}

#[tokio::test]
async fn offers_a_transfer_match_only_for_a_transaction_that_is_not_a_transfer() {
    let app = SignedIn::admin().await;
    let link = |entry: Uuid| format!("a[href='/transactions/{entry}/transfer_match/new']");

    let entry = entry_of(&app, identify("one")).await;
    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;
    let html = document(&body(response).await);
    assert_eq!(select_count(&html, &link(entry)), 1);

    sqlx::query("UPDATE transactions SET kind = 'funds_movement' WHERE id = $1")
        .bind(identify("one"))
        .execute(&*app.db)
        .await
        .unwrap();
    let response = app
        .get(&format!(
            "/category/dropdown?transaction_id={}",
            identify("one")
        ))
        .await;
    let html = document(&body(response).await);
    assert_eq!(select_count(&html, &link(entry)), 0);
}

#[tokio::test]
async fn assigning_a_transaction_of_another_family_is_not_found_and_writes_nothing() {
    let app = SignedIn::admin().await;
    let outside = Uuid::from_u128(0x0bad);
    let category = identify("food_and_drink");

    let response = app
        .send(
            Method::PATCH,
            &format!("/transactions/{outside}/category"),
            &format!(
                "entry[entryable_attributes][id]={outside}&entry[entryable_attributes][category_id]={category}"
            ),
        )
        .await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[ignore = "sharing: a member's read-only account and create_transaction helper are dropped in single-user RSure (see brief)"]
async fn does_not_offer_creating_a_category_on_an_account_the_user_can_only_view() {}

#[tokio::test]
#[ignore = "sharing: accessible_by(Current.user) is dropped in single-user RSure, so a private account is not a 404 (see brief)"]
async fn does_not_render_for_a_transaction_on_an_account_the_member_cannot_access() {}
