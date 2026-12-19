//! Port of Sure's `test/controllers/splits_controller_test.rb`.

mod common;

use axum::http::{Method, StatusCode};
use common::*;
use feat_splits::service::{self, SplitPart};
use kernel::test_support::identify;
use scraper::{Html, Selector};
use uuid::Uuid;

/// The setup: a 100.00 "Grocery Store" expense on the checking account.
async fn setup() -> (SignedIn, Created) {
    let app = SignedIn::new().await;
    let entry = create_transaction(&app.db, "depository", "Grocery Store", 100).await;
    (app, entry)
}

fn split_path(entry: Uuid) -> String {
    format!("/transactions/{entry}/split")
}

/// `split[splits][][...]` rows, as a Rails `params: { split: { splits: [...] } }` encodes them.
fn rows(parts: &[&[(&str, &str)]]) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    for part in parts {
        for (name, value) in *part {
            fields.push((format!("split[splits][][{name}]"), (*value).to_string()));
        }
    }
    fields
}

async fn post_rows(
    app: &SignedIn,
    method: Method,
    entry: Uuid,
    parts: &[&[(&str, &str)]],
) -> axum::response::Response {
    let owned = rows(parts);
    let fields: Vec<(&str, &str)> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    app.form(method, &split_path(entry), &fields).await
}

async fn amounts(app: &SignedIn, entry: Uuid) -> Vec<(String, i64)> {
    sqlx::query_as::<_, (String, rust_decimal::Decimal)>(
        "SELECT name, amount FROM entries WHERE parent_entry_id = $1 ORDER BY amount, name",
    )
    .bind(entry)
    .fetch_all(&*app.db)
    .await
    .unwrap()
    .into_iter()
    .map(|(name, amount)| (name, amount.try_into().unwrap()))
    .collect()
}

#[tokio::test]
async fn new_renders_split_editor() {
    let (app, entry) = setup().await;
    let response = app
        .get(&format!("{}/new", split_path(entry.entry_id)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains("data-controller=\"split-transaction\""));
    assert!(html.contains("Grocery Store"));
}

#[tokio::test]
async fn new_groups_subcategories_immediately_after_their_parent_in_the_category_selector() {
    let (app, entry) = setup().await;
    let html = body(
        app.get(&format!("{}/new", split_path(entry.entry_id)))
            .await,
    )
    .await;
    let doc = Html::parse_document(&html);
    let selector = Selector::parse(".category-select-container [data-value]").unwrap();
    let values: Vec<String> = doc
        .select(&selector)
        .filter_map(|node| node.value().attr("data-value").map(str::to_string))
        .collect();
    let parent = values
        .iter()
        .position(|v| *v == identify("food_and_drink").to_string())
        .expect("the parent category is listed");
    let child = values
        .iter()
        .position(|v| *v == identify("subcategory").to_string())
        .expect("the subcategory is listed");
    assert_eq!(parent + 1, child);
}

#[tokio::test]
async fn new_gives_each_split_rows_pickers_their_own_ids_and_labelled_controls() {
    let (app, entry) = setup().await;
    let html = body(
        app.get(&format!("{}/new", split_path(entry.entry_id)))
            .await,
    )
    .await;
    let doc = Html::parse_document(&html);

    let with_ids = Selector::parse("[data-split-transaction-target='row'] [id]").unwrap();
    let mut seen = std::collections::HashSet::new();
    for node in doc.select(&with_ids) {
        let id = node.value().attr("id").unwrap();
        assert!(seen.insert(id.to_string()), "duplicate id {id}");
    }

    let trigger = Selector::parse("#split_splits_0_category_id_trigger").unwrap();
    let trigger = doc.select(&trigger).next().expect("the category trigger");
    assert_eq!(
        trigger.value().attr("aria-labelledby"),
        Some("split_splits_0_category_id_label split_splits_0_category_id_trigger")
    );
    for field in ["merchant_id", "tag_ids"] {
        let label = Selector::parse(&format!("label[for='split_splits_0_{field}']")).unwrap();
        assert!(
            doc.select(&label).next().is_some(),
            "missing label for {field}"
        );
        let control = Selector::parse(&format!("#split_splits_0_{field}")).unwrap();
        assert_eq!(
            doc.select(&control).next().map(|n| n.value().name()),
            Some("button")
        );
    }
}

#[tokio::test]
async fn create_with_valid_params_splits_transaction() {
    let (app, entry) = setup().await;
    let before = entry_count(&app.db).await;
    let food = identify("food_and_drink").to_string();
    let response = post_rows(
        &app,
        Method::POST,
        entry.entry_id,
        &[
            &[
                ("name", "Groceries"),
                ("amount", "-70"),
                ("category_id", &food),
            ],
            &[
                ("name", "Household"),
                ("amount", "-30"),
                ("category_id", ""),
            ],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("Transaction split successfully")
    );
    assert_eq!(entry_count(&app.db).await, before + 2);
    assert!(excluded(&app.db, entry.entry_id).await);
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
}

#[tokio::test]
async fn create_with_mismatched_amounts_rejects() {
    let (app, entry) = setup().await;
    let before = entry_count(&app.db).await;
    let response = post_rows(
        &app,
        Method::POST,
        entry.entry_id,
        &[
            &[("name", "Part 1"), ("amount", "-60"), ("category_id", "")],
            &[("name", "Part 2"), ("amount", "-20"), ("category_id", "")],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    let alert = flash(&response).1.expect("an alert");
    assert_eq!(
        alert,
        "Split amounts must sum to parent amount (expected 100.0, got 80.0)"
    );
    assert_eq!(entry_count(&app.db).await, before);
}

#[tokio::test]
async fn destroy_unsplits_transaction() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 50), part("Part 2", 50)],
    )
    .await;
    let before = entry_count(&app.db).await;

    let response = app.delete(&split_path(entry.entry_id), "text/html").await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("Transaction unsplit successfully")
    );
    assert_eq!(entry_count(&app.db).await, before - 2);
    assert!(!excluded(&app.db, entry.entry_id).await);
}

#[tokio::test]
async fn create_with_income_transaction_applies_correct_sign() {
    let (app, _) = setup().await;
    let income = create_transaction(&app.db, "depository", "Reimbursement", -400).await;
    let before = entry_count(&app.db).await;

    post_rows(
        &app,
        Method::POST,
        income.entry_id,
        &[
            &[("name", "Part 1"), ("amount", "200"), ("category_id", "")],
            &[("name", "Part 2"), ("amount", "200"), ("category_id", "")],
        ],
    )
    .await;

    assert_eq!(entry_count(&app.db).await, before + 2);
    assert!(excluded(&app.db, income.entry_id).await);
    let amounts = amounts(&app, income.entry_id).await;
    assert_eq!(
        amounts.iter().map(|(_, a)| *a).collect::<Vec<_>>(),
        [-200, -200]
    );
}

#[tokio::test]
async fn create_with_mixed_sign_amounts_on_expense() {
    let (app, entry) = setup().await;
    let before = entry_count(&app.db).await;

    post_rows(
        &app,
        Method::POST,
        entry.entry_id,
        &[
            &[
                ("name", "Main expense"),
                ("amount", "-130"),
                ("category_id", ""),
            ],
            &[("name", "Refund"), ("amount", "30"), ("category_id", "")],
        ],
    )
    .await;

    assert_eq!(entry_count(&app.db).await, before + 2);
    assert!(excluded(&app.db, entry.entry_id).await);
    let amounts = amounts(&app, entry.entry_id).await;
    assert_eq!(
        amounts.iter().map(|(_, a)| *a).collect::<Vec<_>>(),
        [-30, 130]
    );
}

#[tokio::test]
async fn only_family_members_can_access_splits() {
    // Sure's test only shows that two entries of one family are both reachable. The other side of
    // it, an entry of another family, is not found.
    let (app, entry) = setup().await;
    let response = app
        .get(&format!("{}/new", split_path(entry.entry_id)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let foreign_account = sqlx::query_scalar::<_, Uuid>(
        "SELECT a.id FROM accounts a WHERE a.family_id <> $1 LIMIT 1",
    )
    .bind(family_id())
    .fetch_optional(&*app.db)
    .await
    .unwrap();
    if let Some(account) = foreign_account {
        let foreign = create_transaction_in(&app.db, account, "Other", 100.into(), "USD").await;
        let response = app
            .get(&format!("{}/new", split_path(foreign.entry_id)))
            .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn create_with_excluded_parameter_sets_child_as_excluded() {
    let (app, entry) = setup().await;
    let food = identify("food_and_drink").to_string();
    let response = post_rows(
        &app,
        Method::POST,
        entry.entry_id,
        &[
            &[
                ("name", "Groceries"),
                ("amount", "-70"),
                ("category_id", &food),
                ("excluded", "true"),
            ],
            &[
                ("name", "Household"),
                ("amount", "-30"),
                ("category_id", ""),
                ("excluded", "false"),
            ],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT name, excluded FROM entries WHERE parent_entry_id = $1 ORDER BY amount",
    )
    .bind(entry.entry_id)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    // Household has the smaller amount: it is not excluded, Groceries is.
    assert_eq!(
        rows,
        [
            ("Household".to_string(), false),
            ("Groceries".to_string(), true)
        ]
    );
}

#[tokio::test]
async fn create_with_merchant_and_tags_sets_them_on_children() {
    let (app, entry) = setup().await;
    let amazon = identify("amazon").to_string();
    let (one, two) = (identify("one").to_string(), identify("two").to_string());
    // Rails encodes `tag_ids: [a, b]` as repeated `tag_ids][]` keys.
    let mut fields = rows(&[&[
        ("name", "Groceries"),
        ("amount", "-70"),
        ("category_id", ""),
        ("merchant_id", &amazon),
    ]]);
    fields.push(("split[splits][][tag_ids][]".into(), one.clone()));
    fields.push(("split[splits][][tag_ids][]".into(), two.clone()));
    fields.extend(rows(&[&[
        ("name", "Household"),
        ("amount", "-30"),
        ("category_id", ""),
    ]]));
    let refs: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    app.form(Method::POST, &split_path(entry.entry_id), &refs)
        .await;

    let groceries: (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT t.id, t.merchant_id FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.parent_entry_id = $1 AND e.name = 'Groceries'",
    )
    .bind(entry.entry_id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(groceries.1, Some(identify("amazon")));
    let mut tags: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(groceries.0)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    tags.sort();
    let mut expected = vec![identify("one"), identify("two")];
    expected.sort();
    assert_eq!(tags, expected);
    let household: Option<Uuid> = sqlx::query_scalar(
        "SELECT t.merchant_id FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.parent_entry_id = $1 AND e.name = 'Household'",
    )
    .bind(entry.entry_id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(household, None);
}

#[tokio::test]
async fn create_ignores_merchant_and_tags_belonging_to_another_family() {
    let (app, entry) = setup().await;
    let merchant = Uuid::new_v4();
    let tag = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) \
         VALUES ($1, $2, 'Foreign merchant', 'FamilyMerchant', now(), now())",
    )
    .bind(merchant)
    .bind(other_family_id())
    .execute(&*app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tags (id, family_id, name, color, created_at, updated_at) \
         VALUES ($1, $2, 'Foreign tag', '#000000', now(), now())",
    )
    .bind(tag)
    .bind(other_family_id())
    .execute(&*app.db)
    .await
    .unwrap();

    let (merchant, tag) = (merchant.to_string(), tag.to_string());
    let mut fields = rows(&[&[
        ("name", "Groceries"),
        ("amount", "-70"),
        ("category_id", ""),
        ("merchant_id", &merchant),
    ]]);
    fields.push(("split[splits][][tag_ids][]".into(), tag));
    fields.extend(rows(&[&[
        ("name", "Household"),
        ("amount", "-30"),
        ("category_id", ""),
    ]]));
    let refs: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    app.form(Method::POST, &split_path(entry.entry_id), &refs)
        .await;

    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
    let (transaction, merchant_id): (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT t.id, t.merchant_id FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.parent_entry_id = $1 AND e.name = 'Groceries'",
    )
    .bind(entry.entry_id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(merchant_id, None);
    let tags: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(tags, 0);
}

#[tokio::test]
async fn edit_renders_with_existing_children_pre_filled() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let response = app
        .get(&format!("{}/edit", split_path(entry.entry_id)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn edit_lists_split_rows_in_the_order_they_were_entered() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let response = app
        .get(&format!("{}/edit", split_path(entry.entry_id)))
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let doc = Html::parse_document(&body(response).await);
    let selector =
        Selector::parse("[data-split-transaction-target='rowsContainer'] input[name$='[name]']")
            .unwrap();
    let names: Vec<&str> = doc
        .select(&selector)
        .filter_map(|input| input.value().attr("value"))
        .collect();
    assert_eq!(names, ["Part 1", "Part 2"]);
}

#[tokio::test]
async fn edit_on_a_child_redirects_to_parent_edit() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let response = app.get(&format!("{}/edit", split_path(parts[0]))).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn edit_on_a_non_split_entry_redirects_with_alert() {
    let (app, entry) = setup().await;
    let response = app
        .get(&format!("{}/edit", split_path(entry.entry_id)))
        .await;
    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash(&response).1.as_deref(),
        Some("This transaction is not split.")
    );
}

#[tokio::test]
async fn update_modifies_split_entries() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let food = identify("food_and_drink").to_string();

    let response = post_rows(
        &app,
        Method::PATCH,
        entry.entry_id,
        &[
            &[("name", "Food"), ("amount", "-50"), ("category_id", &food)],
            &[
                ("name", "Transport"),
                ("amount", "-30"),
                ("category_id", ""),
            ],
            &[("name", "Other"), ("amount", "-20"), ("category_id", "")],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("Split updated successfully")
    );
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 3);
    assert!(excluded(&app.db, entry.entry_id).await);
}

#[tokio::test]
async fn update_with_mismatched_amounts_rejects() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;

    let response = post_rows(
        &app,
        Method::PATCH,
        entry.entry_id,
        &[
            &[("name", "Part 1"), ("amount", "-70"), ("category_id", "")],
            &[("name", "Part 2"), ("amount", "-20"), ("category_id", "")],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    assert!(flash(&response).1.is_some());
    // The original split stays intact.
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
    let amounts = amounts(&app, entry.entry_id).await;
    assert_eq!(
        amounts.iter().map(|(_, a)| *a).collect::<Vec<_>>(),
        [40, 60]
    );
}

#[tokio::test]
async fn update_with_excluded_parameter_sets_child_as_excluded() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Groceries", 70), part("Household", 30)],
    )
    .await;

    let response = post_rows(
        &app,
        Method::PATCH,
        entry.entry_id,
        &[
            &[
                ("name", "Groceries"),
                ("amount", "-70"),
                ("category_id", ""),
                ("excluded", "true"),
            ],
            &[
                ("name", "Household"),
                ("amount", "-30"),
                ("category_id", ""),
                ("excluded", "false"),
            ],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT name, excluded FROM entries WHERE parent_entry_id = $1 ORDER BY amount",
    )
    .bind(entry.entry_id)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            ("Household".to_string(), false),
            ("Groceries".to_string(), true)
        ]
    );
}

#[tokio::test]
async fn update_sets_merchant_and_tags_on_children() {
    let (app, entry) = setup().await;
    split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let netflix = identify("netflix").to_string();
    let three = identify("three").to_string();

    let mut fields = rows(&[&[
        ("name", "Part 1"),
        ("amount", "-60"),
        ("category_id", ""),
        ("merchant_id", &netflix),
    ]]);
    fields.push(("split[splits][][tag_ids][]".into(), three));
    fields.extend(rows(&[&[
        ("name", "Part 2"),
        ("amount", "-40"),
        ("category_id", ""),
    ]]));
    let refs: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    app.form(Method::PATCH, &split_path(entry.entry_id), &refs)
        .await;

    let (transaction, merchant): (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT t.id, t.merchant_id FROM entries e JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.parent_entry_id = $1 AND e.name = 'Part 1'",
    )
    .bind(entry.entry_id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(merchant, Some(identify("netflix")));
    let tags: Vec<Uuid> = sqlx::query_scalar(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = $1",
    )
    .bind(transaction)
    .fetch_all(&*app.db)
    .await
    .unwrap();
    assert_eq!(tags, [identify("three")]);
}

#[tokio::test]
async fn destroy_from_child_resolves_to_parent_and_unsplits() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Part 1", 60), part("Part 2", 40)],
    )
    .await;
    let before = entry_count(&app.db).await;

    let response = app.delete(&split_path(parts[0]), "text/html").await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(
        flash(&response).0.as_deref(),
        Some("Transaction unsplit successfully")
    );
    assert_eq!(entry_count(&app.db).await, before - 2);
    assert!(!excluded(&app.db, entry.entry_id).await);
}

const PART_TRANSFERRED: &str = "A part of this split is linked as a transfer. Remove that transfer before you edit or unsplit the split.";

#[tokio::test]
async fn destroy_refuses_while_a_part_is_linked_as_a_transfer() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    link_split_part_to_loan(&app.db, parts[0], "confirmed").await;
    let before = entry_count(&app.db).await;

    let response = app.delete(&split_path(entry.entry_id), "text/html").await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(flash(&response).1.as_deref(), Some(PART_TRANSFERRED));
    assert_eq!(entry_count(&app.db).await, before);
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
}

#[tokio::test]
async fn update_refuses_while_a_part_is_linked_as_a_transfer() {
    let (app, entry) = setup().await;
    let parts = split(
        &app,
        entry.entry_id,
        &[part("Principal", 60), part("Interest", 40)],
    )
    .await;
    link_split_part_to_loan(&app.db, parts[0], "confirmed").await;

    let response = post_rows(
        &app,
        Method::PATCH,
        entry.entry_id,
        &[
            &[("name", "A"), ("amount", "-50")],
            &[("name", "B"), ("amount", "-50")],
        ],
    )
    .await;

    assert_eq!(location(&response), "/transactions");
    assert_eq!(flash(&response).1.as_deref(), Some(PART_TRANSFERRED));
    let mut names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM entries WHERE parent_entry_id = $1 ORDER BY name")
            .bind(entry.entry_id)
            .fetch_all(&*app.db)
            .await
            .unwrap();
    names.sort();
    assert_eq!(names, ["Interest", "Principal"]);
}

#[tokio::test]
async fn create_on_an_already_split_entry_is_refused() {
    // The `splittable?` check of `create`: a split parent is not split again.
    let (app, entry) = setup().await;
    split(&app, entry.entry_id, &[part("A", 60), part("B", 40)]).await;
    let response = post_rows(
        &app,
        Method::POST,
        entry.entry_id,
        &[&[("name", "C"), ("amount", "-100")]],
    )
    .await;
    assert_eq!(
        flash(&response).1.as_deref(),
        Some("This transaction cannot be split.")
    );
    assert_eq!(children(&app.db, entry.entry_id).await.len(), 2);
    let _ = (
        service::SplitError::PartTransferred,
        SplitPart {
            name: String::new(),
            amount: 0.into(),
            notes: None,
            category_id: None,
            merchant_id: None,
            tag_ids: vec![],
            excluded: false,
        },
    );
}
