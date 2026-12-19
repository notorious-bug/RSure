//! Port of `test/controllers/portfolios_controller_test.rb`: the portfolio hub, its sections and their
//! saved order and collapsed set, through the HTTP routes against fixtures.

mod common;
mod web_support;

use analytics::investment_statement::InvestmentStatement;
use analytics::scope::FamilyScope;
use axum::http::StatusCode;
use kernel::db::Db;
use kernel::models::{SectionNamespace, User};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use uuid::Uuid;
use web_support::{App, Client, body, count, has_text, label, location, status, today};

/// The `data-section-key` values of the page, in document order.
fn section_keys(html: &str) -> Vec<String> {
    attr_values(html, "[data-section-key]", "data-section-key")
}

/// Every value of `attr` on the elements matching `selector`, in document order.
fn attr_values(html: &str, selector: &str, attr: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("valid selector");
    document
        .select(&selector)
        .filter_map(|element| element.value().attr(attr).map(str::to_string))
        .collect()
}

/// `enable_preview(user)` / `disable_preview(user)`: merges the preview flag into the preferences.
async fn set_preview(db: &Db, user: &str, enabled: bool) {
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || \
         jsonb_build_object('preview_features_enabled', $2::boolean) WHERE id = $1",
    )
    .bind(label(user))
    .bind(enabled)
    .execute(db)
    .await
    .unwrap();
}

/// `@user.reload.preferences`.
async fn preferences(db: &Db, user: &str) -> Value {
    sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1")
        .bind(label(user))
        .fetch_one(db)
        .await
        .unwrap()
}

/// `@user.update!(default_period:)`.
async fn set_default_period(db: &Db, user: &str, period: &str) {
    sqlx::query("UPDATE users SET default_period = $2 WHERE id = $1")
        .bind(label(user))
        .bind(period)
        .execute(db)
        .await
        .unwrap();
}

/// `@user.reload.default_period`.
async fn default_period(db: &Db, user: &str) -> String {
    sqlx::query_scalar("SELECT default_period FROM users WHERE id = $1")
        .bind(label(user))
        .fetch_one(db)
        .await
        .unwrap()
}

/// `@family.accounts.create!(name:, balance:, currency: "USD", accountable: Investment.new, owner:)`
/// for the family of `owner` (a fixture user), with an optional fixed id and `exclude_from_reports`.
async fn create_investment_account(
    db: &Db,
    owner: &str,
    name: &str,
    balance: Decimal,
    id: Option<Uuid>,
    exclude_from_reports: bool,
) -> Uuid {
    let accountable_id: Uuid = sqlx::query_scalar(
        "INSERT INTO investments (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO accounts (id, family_id, name, accountable_type, accountable_id, currency, balance, \
           cash_balance, status, exclude_from_reports, created_at, updated_at) \
         VALUES (COALESCE($1, gen_random_uuid()), (SELECT family_id FROM users WHERE id = $2), $3, \
           'Investment', $4, 'USD', $5, 0, 'active', $6, now(), now()) \
         RETURNING id",
    )
    .bind(id)
    .bind(label(owner))
    .bind(name)
    .bind(accountable_id)
    .bind(balance)
    .bind(exclude_from_reports)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Holding.create!` with a stored cost basis and its lock, as the holdings tests set them.
#[allow(clippy::too_many_arguments)]
async fn insert_holding(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: chrono::NaiveDate,
    qty: Decimal,
    price: Decimal,
    amount: Decimal,
    cost_basis: Option<Decimal>,
    locked: bool,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, cost_basis, \
           cost_basis_locked, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'USD', $7, $8, now(), now()) RETURNING id",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .bind(qty)
    .bind(price)
    .bind(amount)
    .bind(cost_basis)
    .bind(locked)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `create_second_aapl_account(qty:, price:)`: a second account of the family holding AAPL.
async fn create_second_aapl_account(app: &App, qty: i64, price: i64) -> Uuid {
    let db = app.db();
    let account = create_investment_account(
        db,
        "family_admin",
        "Second Brokerage",
        Decimal::from(qty * price),
        None,
        false,
    )
    .await;
    common::create_holding(
        db,
        account,
        label("aapl"),
        today(),
        Decimal::from(qty),
        Decimal::from(price),
        Decimal::from(qty * price),
        "USD",
        None,
    )
    .await;
    account
}

/// The family's first holding of `account` (`account.holdings.first`).
async fn first_holding(db: &Db, account: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holdings WHERE account_id = $1 ORDER BY id LIMIT 1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `InvestmentStatement.new(family, user:)` for the family of `user`.
async fn statement(db: &Db, family: Uuid) -> InvestmentStatement {
    let scope = FamilyScope::load(db, family, today()).await.unwrap();
    InvestmentStatement::new(db.clone(), scope)
}

/// The family id of a fixture user.
async fn family_of(db: &Db, user: &str) -> Uuid {
    sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
        .bind(label(user))
        .fetch_one(db)
        .await
        .unwrap()
}

/// `InvestmentStatement.new(@family, user: @user)` for the family of `family_admin`.
async fn admin_statement(db: &Db) -> InvestmentStatement {
    statement(db, family_of(db, "family_admin").await).await
}

/// Sets up `family_admin` with the preview flag on and returns a signed-in client.
async fn signed_in(app: &App, user: &str) -> Client {
    set_preview(app.db(), user, true).await;
    app.sign_in(user).await
}

/// Sure: test/controllers/portfolios_controller_test.rb: "redirects users without preview access to the dashboard"
#[tokio::test]
async fn redirects_users_without_preview_access_to_the_dashboard() {
    let app = App::new().await;
    set_preview(app.db(), "family_admin", false).await;
    let client = app.sign_in("family_admin").await;

    let response = client.get("/portfolio").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/");
    assert_eq!(client.alert(), Some(kernel::i18n::t("preview.not_enabled")));
}

/// Sure: test/controllers/portfolios_controller_test.rb: "preference writes are preview-gated like the page"
#[tokio::test]
async fn preference_writes_are_preview_gated_like_the_page() {
    let app = App::new().await;
    set_preview(app.db(), "family_admin", false).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_section_order":["accounts"]}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/");
    assert_eq!(
        preferences(app.db(), "family_admin").await["portfolio_section_order"],
        Value::Null
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "a request the gate turns away does not save its period as the user's default"
#[tokio::test]
async fn a_request_the_gate_turns_away_does_not_save_its_period_as_the_user_s_default() {
    let app = App::new().await;
    set_preview(app.db(), "family_admin", false).await;
    set_default_period(app.db(), "family_admin", "last_30_days").await;
    let client = app.sign_in("family_admin").await;

    let response = client.get("/portfolio?period=last_5_years").await;

    assert_eq!(status(&response), StatusCode::FOUND);
    assert_eq!(location(&response), "/");
    assert_eq!(
        default_period(app.db(), "family_admin").await,
        "last_30_days"
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "renders the hub with its holdings and accounts sections"
#[tokio::test]
async fn renders_the_hub_with_its_holdings_and_accounts_sections() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client.get("/portfolio").await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;

    assert!(has_text(
        &html,
        "h1",
        &kernel::i18n::t("portfolios.show.title")
    ));
    assert_eq!(
        section_keys(&html),
        vec!["kpis", "performance", "value_chart", "holdings", "accounts"]
    );
    assert_eq!(
        count(&html, "turbo-frame#portfolio_sections[target=_top]"),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the period picker reflects the requested period"
#[tokio::test]
async fn the_period_picker_reflects_the_requested_period() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client.get("/portfolio?period=last_5_years").await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;

    let label = kernel::i18n::t_with("UI.period_picker.aria_label", &[("period", &"5Y")]);
    assert_eq!(count(&html, &format!("button[aria-label=\"{label}\"]")), 1);
    assert_eq!(
        count(
            &html,
            "a[href=\"/portfolio?period=last_5_years\"][aria-checked=true]"
        ),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the period picker shares the heading's row,
/// directly above the sections"
#[tokio::test]
async fn the_period_picker_shares_the_headings_row_directly_above_the_sections() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(client.get("/portfolio?period=last_5_years").await).await;

    assert!(has_text(
        &html,
        "turbo-frame#portfolio_sections > div:first-child > header h1",
        &kernel::i18n::t("portfolios.show.title")
    ));
    assert!(
        count(
            &html,
            "turbo-frame#portfolio_sections > div:first-child > header + div [data-controller='DS--menu']"
        ) >= 1
    );
    assert_eq!(
        count(
            &html,
            "turbo-frame#portfolio_sections > div:first-child + div[role=list]"
        ),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the picker links target the sections
/// frame, and the frame breaks out for everything else"
#[tokio::test]
async fn the_picker_links_target_the_sections_frame_and_the_frame_breaks_out_for_everything_else() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(client.get("/portfolio?period=last_5_years").await).await;

    assert_eq!(
        count(&html, "turbo-frame#portfolio_sections[target=_top]"),
        1
    );
    assert_eq!(
        count(
            &html,
            "a[href=\"/portfolio?period=last_30_days\"][data-turbo-frame=portfolio_sections]"
        ),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the picker links carry the holdings sort"
#[tokio::test]
async fn the_picker_links_carry_the_holdings_sort() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(
        client
            .get("/portfolio?period=last_5_years&sort=name&dir=asc")
            .await,
    )
    .await;

    assert_eq!(
        count(
            &html,
            "a[href=\"/portfolio?dir=asc&period=last_30_days&sort=name\"][data-turbo-frame=portfolio_sections]"
        ),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "an unknown period falls back rather than erroring"
#[tokio::test]
async fn an_unknown_period_falls_back_rather_than_erroring() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client.get("/portfolio?period=not_a_period").await;

    assert_eq!(status(&response), StatusCode::OK);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "shows an empty state with an add-account link when the family has no investment accounts"
#[tokio::test]
async fn shows_an_empty_state_with_an_add_account_link_when_the_family_has_no_investment_accounts()
{
    let app = App::new().await;
    let client = signed_in(&app, "empty").await;
    let statement = statement(app.db(), family_of(app.db(), "empty").await).await;
    assert!(statement.investment_accounts().await.unwrap().is_empty());

    let response = client.get("/portfolio").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t("portfolios.empty_state.title")));
    assert!(count(&html, "a[href=\"/accounts/new\"]") >= 1);
    assert_eq!(count(&html, "[data-section-key]"), 0);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "saves the section order and collapsed set under the portfolio namespace only"
#[tokio::test]
async fn saves_the_section_order_and_collapsed_set_under_the_portfolio_namespace_only() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_section_order":["accounts"],"portfolio_collapsed_sections":{"accounts":true}}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let prefs = preferences(app.db(), "family_admin").await;
    assert_eq!(prefs["portfolio_section_order"], json!(["accounts"]));
    assert_eq!(
        prefs["portfolio_collapsed_sections"]["accounts"],
        json!(true)
    );
    assert_eq!(prefs["reports_section_order"], Value::Null);
    assert_eq!(prefs["reports_collapsed_sections"], Value::Null);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "drops preference keys that are not the portfolio's own"
#[tokio::test]
async fn drops_preference_keys_that_are_not_the_portfolio_s_own() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"reports_section_order":["x"]}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        preferences(app.db(), "family_admin").await["reports_section_order"],
        Value::Null
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "drops section keys the registry does not know, in both shapes"
#[tokio::test]
async fn drops_section_keys_the_registry_does_not_know_in_both_shapes() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_section_order":["kpis","drivers","nonsense","value_chart","accounts"],"portfolio_collapsed_sections":{"kpis":true,"drivers":true,"nonsense":true}}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let prefs = preferences(app.db(), "family_admin").await;
    assert_eq!(
        prefs["portfolio_section_order"],
        json!(["kpis", "value_chart", "accounts"])
    );
    assert_eq!(
        prefs["portfolio_collapsed_sections"],
        json!({ "kpis": true }),
        "an unknown key must not be written into the user's preferences"
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "stores the holdings section in the saved order and collapsed set"
#[tokio::test]
async fn stores_the_holdings_section_in_the_saved_order_and_collapsed_set() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_section_order":["accounts","holdings"],"portfolio_collapsed_sections":{"holdings":true}}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let prefs = preferences(app.db(), "family_admin").await;
    assert_eq!(
        prefs["portfolio_section_order"],
        json!(["accounts", "holdings"])
    );
    assert_eq!(
        prefs["portfolio_collapsed_sections"],
        json!({ "holdings": true })
    );

    let html = body(client.get("/portfolio").await).await;
    assert_eq!(
        section_keys(&html),
        vec!["accounts", "holdings", "kpis", "performance", "value_chart"]
    );
    assert!(
        count(
            &html,
            "[data-section-key=holdings][data-reports-section-collapsed-value=\"true\"]"
        ) >= 1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "a preferences body that is not an object is refused and writes nothing"
#[tokio::test]
async fn a_preferences_body_that_is_not_an_object_is_refused_and_writes_nothing() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let before = preferences(app.db(), "family_admin").await;

    let response = client
        .patch("/portfolio/update_preferences", "preferences=foo")
        .await;

    assert_eq!(status(&response), StatusCode::BAD_REQUEST);
    assert_eq!(preferences(app.db(), "family_admin").await, before);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "an order that is not a list leaves the saved order alone"
#[tokio::test]
async fn an_order_that_is_not_a_list_leaves_the_saved_order_alone() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    sqlx::query(
        "UPDATE users SET preferences = preferences || '{\"portfolio_section_order\": [\"accounts\"]}'::jsonb WHERE id = $1",
    )
    .bind(label("family_admin"))
    .execute(app.db())
    .await
    .unwrap();

    for order in [json!("accounts"), json!({ "accounts": 1 })] {
        let payload = json!({ "preferences": { "portfolio_section_order": order } }).to_string();
        let response = client
            .patch_json("/portfolio/update_preferences", &payload)
            .await;

        assert_eq!(status(&response), StatusCode::OK);
        assert_eq!(
            preferences(app.db(), "family_admin").await["portfolio_section_order"],
            json!(["accounts"]),
            "order {order} must not be stored"
        );
    }
}

/// Sure: test/controllers/portfolios_controller_test.rb: "deduplicates the saved order, first occurrence winning"
#[tokio::test]
async fn deduplicates_the_saved_order_first_occurrence_winning() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_section_order":["accounts","accounts"]}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    assert_eq!(
        preferences(app.db(), "family_admin").await["portfolio_section_order"],
        json!(["accounts"])
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "a collapsed payload that is not an object is dropped rather than raised on"
#[tokio::test]
async fn a_collapsed_payload_that_is_not_an_object_is_dropped_rather_than_raised_on() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client
        .patch_json(
            "/portfolio/update_preferences",
            r#"{"preferences":{"portfolio_collapsed_sections":"true","portfolio_section_order":["accounts"]}}"#,
        )
        .await;

    assert_eq!(status(&response), StatusCode::OK);
    let prefs = preferences(app.db(), "family_admin").await;
    assert_eq!(prefs["portfolio_collapsed_sections"], Value::Null);
    assert_eq!(prefs["portfolio_section_order"], json!(["accounts"]));
}

/// Sure: test/controllers/portfolios_controller_test.rb: "renders sections collapsed where the user left them"
#[tokio::test]
async fn renders_sections_collapsed_where_the_user_left_them() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(client.get("/portfolio").await).await;
    assert!(
        count(
            &html,
            "[data-section-key=accounts][data-reports-section-collapsed-value=\"false\"]"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "[data-section-key=accounts] > details[open] > summary"
        ) >= 1
    );

    User::update_section_preferences(
        app.db(),
        label("family_admin"),
        SectionNamespace::Portfolio,
        None,
        Some(&json!({ "accounts": true })),
    )
    .await
    .unwrap();
    let response = client.get("/portfolio").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "[data-section-key=accounts][data-reports-section-collapsed-value=\"true\"]"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "[data-section-key=accounts] > details:not([open]) > summary"
        ) >= 1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the sortable container posts to the portfolio endpoint under its own namespace"
#[tokio::test]
async fn the_sortable_container_posts_to_the_portfolio_endpoint_under_its_own_namespace() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client.get("/portfolio").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "[data-controller~=sortable-list][data-sortable-list-url-value=\"/portfolio/update_preferences\"][data-sortable-list-param-value=\"preferences.portfolio_section_order\"]"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "[data-section-key=accounts][data-reports-section-url-value=\"/portfolio/update_preferences\"][data-reports-section-preference-key-value=\"portfolio\"]"
        ) >= 1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "holdings table renders one row per security with its per-account positions"
#[tokio::test]
async fn holdings_table_renders_one_row_per_security_with_its_per_account_positions() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let second = create_second_aapl_account(&app, 20, 215).await;
    let statement = admin_statement(app.db()).await;
    let row = statement
        .holdings_table_rows("", "")
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.ticker() == "AAPL")
        .unwrap();
    assert_eq!(
        row.position_count, 2,
        "fixture must hold AAPL in two accounts"
    );

    let response = client.get("/portfolio").await;
    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;

    assert_eq!(
        count(
            &html,
            "#portfolio-holdings tr[data-portfolio-holding='AAPL']"
        ),
        1
    );
    let value = ui::helpers::format_money(row.amount.as_ref()).unwrap();
    assert!(has_text(
        &html,
        "#portfolio-holdings tr[data-portfolio-holding='AAPL'] [data-portfolio-value]",
        &value
    ));
    let toggle = attr_values(
        &html,
        "#portfolio-holdings tr[data-portfolio-holding='AAPL'] button[aria-expanded='false'][aria-controls]",
        "aria-controls",
    )
    .into_iter()
    .next()
    .expect("the summary row must carry a collapsed toggle");
    assert!(count(&html, &format!("#portfolio-holdings tr#{toggle}[hidden]")) >= 1);
    assert_eq!(
        count(
            &html,
            "[data-portfolio-positions='AAPL'] a[href^='/holdings/']"
        ),
        2
    );
    let second_holding = first_holding(app.db(), second).await;
    assert!(
        attr_values(
            &html,
            "[data-portfolio-positions='AAPL'] a[href^='/holdings/']",
            "href"
        )
        .contains(&format!("/holdings/{second_holding}"))
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "holdings table sorts through links that flip the active column's direction"
#[tokio::test]
async fn holdings_table_sorts_through_links_that_flip_the_active_column_s_direction() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let zzz = common::create_ticker(app.db(), "ZZZ", "Zeta").await;
    insert_holding(
        app.db(),
        label("investment"),
        zzz,
        today(),
        dec!(1),
        dec!(10),
        dec!(10),
        Some(dec!(8)),
        true,
    )
    .await;

    let html = body(client.get("/portfolio?sort=name&dir=asc").await).await;

    assert_eq!(
        attr_values(
            &html,
            "#portfolio-holdings tr[data-portfolio-holding]",
            "data-portfolio-holding"
        ),
        vec!["AAPL", "ZZZ"]
    );
    assert!(
        count(
            &html,
            "#portfolio-holdings th[aria-sort='ascending'] a[href=\"/portfolio?dir=desc&sort=name\"]"
        ) >= 1
    );
    assert!(
        count(
            &html,
            "#portfolio-holdings th a[href=\"/portfolio?dir=desc&sort=value\"]"
        ) >= 1
    );
    assert_eq!(count(&html, "#portfolio-holdings th[aria-sort]"), 1);

    let html = body(client.get("/portfolio?sort=value&dir=asc").await).await;
    assert_eq!(
        attr_values(
            &html,
            "#portfolio-holdings tr[data-portfolio-holding]",
            "data-portfolio-holding"
        ),
        vec!["ZZZ", "AAPL"]
    );
    assert!(
        count(
            &html,
            "#portfolio-holdings th[aria-sort='ascending'] a[href=\"/portfolio?dir=desc&sort=value\"]"
        ) >= 1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "holdings sort params are whitelisted before they reach the sort links"
#[tokio::test]
async fn holdings_sort_params_are_whitelisted_before_they_reach_the_sort_links() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let response = client.get("/portfolio?sort=drop+table&dir=sideways").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert!(
        count(
            &html,
            "#portfolio-holdings th[aria-sort='descending'] a[href=\"/portfolio?dir=asc&sort=value\"]"
        ) >= 1
    );
    assert_eq!(count(&html, "#portfolio-holdings th[aria-sort]"), 1);
    assert_eq!(count(&html, "#portfolio-holdings a[href*=\"drop\"]"), 0);
    assert_eq!(count(&html, "#portfolio-holdings a[href*=\"sideways\"]"), 0);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "a row without a full cost basis explains it in its details as visible text"
#[tokio::test]
async fn a_row_without_a_full_cost_basis_explains_it_in_its_details_as_visible_text() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let unknown = common::create_ticker(app.db(), "NOBASIS", "Without basis").await;
    insert_holding(
        app.db(),
        label("investment"),
        unknown,
        today(),
        dec!(1),
        dec!(10),
        dec!(10),
        None,
        false,
    )
    .await;

    let html = body(client.get("/portfolio").await).await;

    let controls = attr_values(
        &html,
        "#portfolio-holdings tr[data-portfolio-holding='NOBASIS'] button[aria-controls]",
        "aria-controls",
    );
    let detail = controls.first().expect("a toggle for the NOBASIS row");
    assert!(has_text(
        &html,
        &format!("tr#{detail} p"),
        &kernel::i18n::t("portfolios.holdings.missing_cost_basis_hint")
    ));
}

/// Sure: test/controllers/portfolios_controller_test.rb: "a day change that covers only some positions says how many"
#[tokio::test]
async fn a_day_change_that_covers_only_some_positions_says_how_many() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let db = app.db();
    let security = common::create_ticker(db, "HALF", "Half covered").await;
    let second_broker =
        create_investment_account(db, "family_admin", "Second broker", dec!(900), None, false)
            .await;
    insert_holding(
        db,
        label("investment"),
        security,
        today() - chrono::Duration::days(1),
        dec!(1),
        dec!(100),
        dec!(100),
        None,
        false,
    )
    .await;
    insert_holding(
        db,
        label("investment"),
        security,
        today(),
        dec!(1),
        dec!(120),
        dec!(120),
        None,
        false,
    )
    .await;
    insert_holding(
        db,
        second_broker,
        security,
        today(),
        dec!(9),
        dec!(100),
        dec!(900),
        None,
        false,
    )
    .await;

    let html = body(client.get("/portfolio").await).await;

    assert!(has_text(
        &html,
        "tr[data-portfolio-holding='HALF'] [data-day-change-partial]",
        &kernel::i18n::t_with(
            "portfolios.holdings.day_change_partial",
            &[("covered", &1), ("total", &2)]
        )
    ));
    assert_eq!(
        count(
            &html,
            "tr[data-portfolio-holding='AAPL'] [data-day-change-partial]"
        ),
        0
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "accounts with the same name are listed in id order"
#[tokio::test]
async fn accounts_with_the_same_name_are_listed_in_id_order() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let ids: Vec<Uuid> = ["f", "d", "b"]
        .iter()
        .map(|digit| {
            Uuid::parse_str(&format!("{}-0000-4000-8000-000000000000", digit.repeat(8))).unwrap()
        })
        .collect();
    for id in &ids {
        create_investment_account(
            app.db(),
            "family_admin",
            "Same brokerage",
            dec!(100),
            Some(*id),
            false,
        )
        .await;
    }

    let html = body(client.get("/portfolio").await).await;

    let hrefs = attr_values(&html, "#portfolio-accounts a", "href");
    let shown: Vec<Uuid> = hrefs
        .iter()
        .filter_map(|href| {
            ids.iter()
                .find(|id| href == &format!("/accounts/{id}?tab=holdings"))
                .copied()
        })
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(shown, sorted);
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the empty state does not claim the family has no investment accounts"
#[tokio::test]
async fn the_empty_state_does_not_claim_the_family_has_no_investment_accounts() {
    let app = App::new().await;
    let client = signed_in(&app, "empty").await;
    create_investment_account(
        app.db(),
        "empty",
        "Excluded brokerage",
        dec!(100),
        None,
        true,
    )
    .await;

    let response = client.get("/portfolio").await;

    assert_eq!(status(&response), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(count(&html, "[data-section-key]"), 0);
    assert!(html.contains(&kernel::i18n::t("portfolios.empty_state.title")));
    let title = kernel::i18n::t("portfolios.empty_state.title");
    assert!(!title.to_lowercase().contains("yet"));
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the page's query count is bounded and does not grow with holdings"
#[tokio::test]
async fn the_page_s_query_count_is_bounded_and_does_not_grow_with_holdings() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let baseline = build_portfolio(&app, 10, 6, None).await;
    let (response, baseline_queries) =
        kernel::test_support::capture_sql(client.get("/portfolio")).await;
    assert_eq!(status(&response), StatusCode::OK);
    assert!(
        baseline_queries.len() <= PORTFOLIO_QUERY_CEILING,
        "GET /portfolio issued {} queries",
        baseline_queries.len()
    );

    build_portfolio(&app, 10, 2, Some(baseline)).await;
    let (response, grown_queries) =
        kernel::test_support::capture_sql(client.get("/portfolio")).await;
    assert_eq!(status(&response), StatusCode::OK);

    assert_eq!(
        baseline_queries.len(),
        grown_queries.len(),
        "adding 20 holdings changed the query count:\n{}",
        grown_queries
            .iter()
            .filter(|sql| !baseline_queries.contains(sql))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The query ceiling of the page: the measured count plus headroom.
const PORTFOLIO_QUERY_CEILING: usize = 50;

/// `build_portfolio(accounts:, securities:, existing_accounts:)`: `accounts` investment accounts, each
/// holding `securities` securities, with a previous-day snapshot per position. Every other security has
/// no stored cost basis. Returns the account ids, for a second call to reuse.
async fn build_portfolio(
    app: &App,
    accounts: usize,
    securities: usize,
    existing: Option<Vec<Uuid>>,
) -> Vec<Uuid> {
    let db = app.db();
    let accounts = match existing {
        Some(ids) => ids,
        None => {
            let mut ids = Vec::new();
            for index in 0..accounts {
                ids.push(
                    create_investment_account(
                        db,
                        "family_admin",
                        &format!("Bulk {index}"),
                        Decimal::from(1000 * securities as i64),
                        None,
                        false,
                    )
                    .await,
                );
            }
            ids
        }
    };
    let mut tickers = Vec::new();
    for index in 0..securities {
        let hex = Uuid::new_v4().simple().to_string().to_uppercase();
        tickers.push(
            common::create_ticker(
                db,
                &format!("B{}{index}", &hex[..6]),
                &format!("Bulk security {index}"),
            )
            .await,
        );
    }
    for account in &accounts {
        for (index, security) in tickers.iter().enumerate() {
            let (basis, locked) = if index % 2 == 0 {
                (Some(dec!(90)), true)
            } else {
                (None, false)
            };
            insert_holding(
                db,
                *account,
                *security,
                today() - chrono::Duration::days(1),
                dec!(10),
                dec!(95),
                dec!(950),
                basis,
                locked,
            )
            .await;
            insert_holding(
                db,
                *account,
                *security,
                today(),
                dec!(10),
                dec!(100),
                dec!(1000),
                basis,
                locked,
            )
            .await;
        }
    }
    accounts
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the account filter narrows the page to one
/// account and keeps it in the period and sort links"
#[tokio::test]
async fn the_account_filter_narrows_the_page_to_one_account_and_keeps_it_in_the_period_and_sort_links()
 {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;
    let investment = label("investment");
    let crypto = label("crypto");

    let html = body(
        client
            .get(&format!("/portfolio?account_id={investment}"))
            .await,
    )
    .await;

    assert_eq!(
        count(
            &html,
            &format!("#portfolio-accounts a[href=\"/accounts/{investment}?tab=holdings\"]")
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("#portfolio-accounts a[href=\"/accounts/{crypto}?tab=holdings\"]")
        ),
        0
    );
    let period_hrefs = attr_values(&html, "a[role=menuitemradio][href*='period=']", "href");
    assert!(
        !period_hrefs.is_empty(),
        "the period picker links are missing"
    );
    for href in period_hrefs {
        assert!(
            href.contains(&format!("account_id={investment}")),
            "{href} lost the account"
        );
    }
    let value_hrefs = attr_values(&html, "a[href*='sort=value']", "href");
    assert!(
        value_hrefs
            .first()
            .is_some_and(|href| href.contains(&format!("account_id={investment}"))),
        "the Value header link lost the account: {value_hrefs:?}"
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the account filter lists every account and
/// links back to all of them"
#[tokio::test]
async fn the_account_filter_lists_every_account_and_links_back_to_all_of_them() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(
        client
            .get(&format!("/portfolio?account_id={}", label("investment")))
            .await,
    )
    .await;

    assert_eq!(
        count(
            &html,
            &format!(
                "a[role=menuitemradio][href=\"/portfolio?account_id={}\"]",
                label("crypto")
            )
        ),
        1
    );
    assert_eq!(
        count(&html, "a[role=menuitemradio][href=\"/portfolio\"]"),
        1
    );
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the account filter ignores an account the
/// page does not show"
#[tokio::test]
async fn the_account_filter_ignores_an_account_the_page_does_not_show() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    for account_id in [label("depository").to_string(), "not-an-id".to_string()] {
        let response = client
            .get(&format!("/portfolio?account_id={account_id}"))
            .await;
        assert_eq!(status(&response), StatusCode::OK);
        let html = body(response).await;
        assert_eq!(
            count(
                &html,
                &format!(
                    "#portfolio-accounts a[href=\"/accounts/{}?tab=holdings\"]",
                    label("crypto")
                )
            ),
            1
        );
    }
}

/// Sure: test/controllers/portfolios_controller_test.rb: "the holdings Value header keeps a custom
/// range and leaves a named period out"
#[tokio::test]
async fn the_holdings_value_header_keeps_a_custom_range_and_leaves_a_named_period_out() {
    let app = App::new().await;
    let client = signed_in(&app, "family_admin").await;

    let html = body(
        client
            .get("/portfolio?start_date=2026-01-01&end_date=2026-06-30")
            .await,
    )
    .await;
    let hrefs = attr_values(&html, "a[href*='sort=value']", "href");
    assert_eq!(
        hrefs.first().map(String::as_str),
        Some("/portfolio?dir=asc&end_date=2026-06-30&sort=value&start_date=2026-01-01")
    );

    let html = body(client.get("/portfolio?period=last_90_days").await).await;
    let hrefs = attr_values(&html, "a[href*='sort=value']", "href");
    let href = hrefs.first().expect("the Value header link is missing");
    assert!(!href.contains("period="), "{href}");
    assert!(!href.contains("start_date"), "{href}");
}

/// Sure: test/models/portfolio/section_registry_test.rb: "the KPI row carries the statement's current figures"
#[tokio::test]
async fn the_kpi_row_carries_the_statements_current_figures() {
    use feat_investments::portfolio::page::Kpis;

    let app = App::new().await;
    let statement = admin_statement(app.db()).await;
    let period = kernel::period::Period::from_key("last_30_days", today()).unwrap();

    let kpis = Kpis::read(&statement, &period).await.unwrap();

    assert_eq!(
        kpis.value,
        Some(statement.portfolio_value_money().await.unwrap())
    );
    assert_eq!(kpis.day_change, statement.day_change().await.unwrap());
    assert_eq!(
        kpis.unrealized,
        statement.unrealized_gains_trend().await.unwrap()
    );
    assert_eq!(
        kpis.period_return,
        statement.period_return_trend(&period).await.unwrap()
    );
    assert_eq!(
        kpis.net_contributions,
        Some(statement.net_contributions(&period).await.unwrap())
    );
    assert_eq!(
        kpis.income,
        Some(statement.totals(&period).await.unwrap().total_income())
    );
}

/// Sure: test/models/portfolio/section_registry_test.rb: "the index chart section hides when there is
/// no line to draw"
#[tokio::test]
async fn the_index_chart_has_no_series_when_there_is_no_line_to_draw() {
    use feat_investments::portfolio::page::index_chart_series;

    let app = App::new().await;
    let family = family_of(app.db(), "family_admin").await;
    let period = kernel::period::Period::from_key("last_30_days", today()).unwrap();
    let performance = analytics::portfolio::performance::Performance::compute(
        app.db(),
        family,
        "USD",
        &[],
        period.clone(),
        Default::default(),
        today(),
    )
    .await
    .unwrap();

    assert!(index_chart_series(&performance, None, period.interval()).is_none());
}
