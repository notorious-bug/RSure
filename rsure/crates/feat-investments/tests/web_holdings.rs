//! Port of `test/controllers/holdings_controller_test.rb`: the holdings list, the holding drawer, and
//! the cost-basis, remap and reset actions, through the HTTP routes against fixtures.

mod common;
mod web_support;

use kernel::money::Money;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;
use web_support::{
    App, account_holdings_path, account_path, attr_of, body, contains_text, count, dom_id,
    has_text, label, location, nested_count, text_of, today,
};

/// `@account.holdings.first`: the account's first holding by primary key.
async fn first_holding(app: &App, account: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holdings WHERE account_id = $1 ORDER BY id LIMIT 1")
        .bind(account)
        .fetch_one(app.db())
        .await
        .unwrap()
}

/// `@holding.update!(...)`: writes the columns the test sets; `None` leaves a column as it is.
async fn set_holding(
    app: &App,
    id: Uuid,
    qty: Option<Decimal>,
    cost_basis: Option<Decimal>,
    locked: bool,
    source: Option<&str>,
) {
    sqlx::query(
        "UPDATE holdings SET qty = COALESCE($2, qty), cost_basis = $3, cost_basis_locked = $4, \
           cost_basis_source = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(qty)
    .bind(cost_basis)
    .bind(locked)
    .bind(source)
    .execute(app.db())
    .await
    .unwrap();
}

/// `@holding.reload` for the cost columns: `(cost_basis, cost_basis_locked, cost_basis_source)`.
async fn cost_columns(app: &App, id: Uuid) -> (Option<Decimal>, bool, Option<String>) {
    sqlx::query_as(
        "SELECT cost_basis, cost_basis_locked, cost_basis_source FROM holdings WHERE id = $1",
    )
    .bind(id)
    .fetch_one(app.db())
    .await
    .unwrap()
}

/// `"#{dom_id(@holding, :drawer_cost_basis)}_holding"`: the editor's field id prefix.
fn drawer_form(id: Uuid) -> String {
    format!("{}_holding", dom_id(id, Some("drawer_cost_basis")))
}

/// `@account.current_holdings.first`: the first holding of the account's latest date.
async fn current_holding(app: &App, account: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM holdings WHERE account_id = $1 AND date = \
           (SELECT MAX(date) FROM holdings WHERE account_id = $1) ORDER BY id LIMIT 1",
    )
    .bind(account)
    .fetch_one(app.db())
    .await
    .unwrap()
}

/// Sure: test/controllers/holdings_controller_test.rb: "gets holdings"
#[tokio::test]
async fn gets_holdings() {
    let app = App::new().await;
    let account = label("investment");
    let client = app.sign_in("family_admin").await;

    let response = client.get(&format!("/holdings?account_id={account}")).await;

    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

/// Sure: test/controllers/holdings_controller_test.rb: "gets holding"
#[tokio::test]
async fn gets_holding() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    let client = app.sign_in("family_admin").await;

    let response = client.get(&format!("/holdings/{holding}")).await;

    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

/// Sure: test/controllers/holdings_controller_test.rb: "shows exact share count without rounding"
#[tokio::test]
async fn shows_exact_share_count_without_rounding() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10.374)), None, false, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert!(has_text(
        &html,
        &format!("#{}", dom_id(holding, Some("shares"))),
        "10.374"
    ));
}

/// Sure: test/controllers/holdings_controller_test.rb: "shows a quote in another currency converted to the holding's, with the quote beside it"
#[tokio::test]
async fn shows_a_quote_in_another_currency_converted_to_the_holdings_with_the_quote_beside_it() {
    let app = App::new().await;
    let db = app.db();
    let holding = first_holding(&app, label("investment")).await;
    let (security, currency): (Uuid, String) =
        sqlx::query_as("SELECT security_id, currency FROM holdings WHERE id = $1")
            .bind(holding)
            .fetch_one(db)
            .await
            .unwrap();
    // Security.any_instance.stubs(:current_price).returns(Money.new(200, "EUR"))
    crate::common::create_price(db, security, today(), dec!(200), "EUR").await;
    // ExchangeRate.create!(from_currency: "EUR", to_currency: @holding.currency, date: Date.current, rate: 1.1)
    crate::common::create_rate(db, "EUR", &currency, today(), dec!(1.1)).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let price = text_of(
        &html,
        &format!("#{}", dom_id(holding, Some("current_market_price"))),
    )
    .unwrap();
    assert!(
        price.contains(&Money::new(dec!(220), &currency).format()),
        "{price}"
    );
    assert!(
        price.contains(&format!("({})", Money::new(dec!(200), "EUR").format())),
        "{price}"
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "shows the exact stored quantity for a small crypto holding in the holdings list"
#[tokio::test]
async fn shows_the_exact_stored_quantity_for_a_small_crypto_holding_in_the_holdings_list() {
    let app = App::new().await;
    let db = app.db();
    let account = label("crypto");
    let security = crate::common::create_security(db, "CRYPTO:BTC", "Bitcoin", "XCBS").await;
    sqlx::query("UPDATE securities SET offline = true WHERE id = $1")
        .bind(security)
        .execute(db)
        .await
        .unwrap();
    crate::common::create_holding(
        db,
        account,
        security,
        today(),
        dec!(0.000000000000000148),
        dec!(100000),
        dec!(14.884),
        "USD",
        None,
    )
    .await;
    let holding: Uuid =
        sqlx::query_scalar("SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2")
            .bind(account)
            .bind(security)
            .fetch_one(db)
            .await
            .unwrap();
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings?account_id={account}")).await).await;

    assert!(has_text(
        &html,
        &format!("#{} p", dom_id(holding, None)),
        "0.000000000000000148 shares"
    ));
}

/// Sure: test/controllers/holdings_controller_test.rb: "destroys holding and associated entries"
#[tokio::test]
async fn destroys_holding_and_associated_entries() {
    let app = App::new().await;
    let db = app.db();
    let account = label("investment");
    let holding = first_holding(&app, account).await;
    let holdings_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holdings")
        .fetch_one(db)
        .await
        .unwrap();
    let entries_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM entries")
        .fetch_one(db)
        .await
        .unwrap();
    let client = app.sign_in("family_admin").await;

    let response = client.delete(&format!("/holdings/{holding}")).await;

    assert_eq!(location(&response), account_path(account));
    let holdings_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holdings")
        .fetch_one(db)
        .await
        .unwrap();
    let entries_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM entries")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(holdings_after, holdings_before - 1);
    assert_eq!(entries_after, entries_before - 1);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM entries e JOIN trades t ON e.entryable_type = 'Trade' AND t.id = e.entryable_id \
         WHERE e.account_id = $1 AND t.security_id = (SELECT security_id FROM holdings WHERE id = $2)",
    )
    .bind(account)
    .bind(holding)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
}

/// Sure: test/controllers/holdings_controller_test.rb: "updates cost basis with total amount divided by qty"
#[tokio::test]
async fn updates_cost_basis_with_total_amount_divided_by_qty() {
    let app = App::new().await;
    let account = label("investment");
    let holding = first_holding(&app, account).await;
    set_holding(&app, holding, Some(dec!(10)), None, false, None).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .patch(
            &format!("/holdings/{holding}"),
            "holding%5Bcost_basis%5D=100.00",
        )
        .await;

    assert_eq!(location(&response), account_holdings_path(account));
    let (cost_basis, locked, source) = cost_columns(&app, holding).await;
    assert_eq!(cost_basis, Some(dec!(10)));
    assert_eq!(source.as_deref(), Some("manual"));
    assert!(locked);
}

/// Sure: test/controllers/holdings_controller_test.rb: "updates cost basis with the submitted per-share cost"
#[tokio::test]
async fn updates_cost_basis_with_the_submitted_per_share_cost() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10)), None, false, None).await;
    let client = app.sign_in("family_admin").await;

    // 10 x 0.0049 is 0.049, which a total rounded to cents would turn into 0.005
    client
        .patch(
            &format!("/holdings/{holding}"),
            "holding%5Bper_share_cost_basis%5D=0.0049",
        )
        .await;

    let (cost_basis, locked, source) = cost_columns(&app, holding).await;
    assert_eq!(cost_basis, Some(dec!(0.0049)));
    assert_eq!(source.as_deref(), Some("manual"));
    assert!(locked);
}

/// Sure: test/controllers/holdings_controller_test.rb: "an empty cost basis is not saved as zero"
#[tokio::test]
async fn an_empty_cost_basis_is_not_saved_as_zero() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10)), None, false, None).await;
    let client = app.sign_in("family_admin").await;

    client
        .patch(
            &format!("/holdings/{holding}"),
            "holding%5Bper_share_cost_basis%5D=",
        )
        .await;

    let (cost_basis, locked, _) = cost_columns(&app, holding).await;
    assert_eq!(cost_basis, None);
    assert!(!locked);
    assert_eq!(
        client.alert(),
        Some(kernel::i18n::t("holdings.update.error"))
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor shows the stored decimals of a per-share cost below a cent"
#[tokio::test]
async fn cost_basis_editor_shows_the_stored_decimals_of_a_per_share_cost_below_a_cent() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(
        &app,
        holding,
        Some(dec!(10)),
        Some(dec!(0.0049)),
        true,
        None,
    )
    .await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let form = drawer_form(holding);
    assert_eq!(
        count(
            &html,
            &format!("#{form}_per_share_cost_basis[value='0.0049']")
        ),
        1
    );
    assert_eq!(
        count(&html, &format!("#{form}_total_cost_basis[value='0.05']")),
        1
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor reads per share times quantity equals total"
#[tokio::test]
async fn cost_basis_editor_reads_per_share_times_quantity_equals_total() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10)), Some(dec!(12.5)), false, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let form = drawer_form(holding);
    assert_eq!(
        count(
            &html,
            "form[data-controller=cost-basis-form] > .form-field, form[data-controller=cost-basis-form] > p"
        ),
        3
    );
    assert_eq!(
        count(
            &html,
            &format!(
                "#{form}_per_share_cost_basis[name='holding[per_share_cost_basis]'][value='12.50']"
            )
        ),
        1
    );
    assert!(has_text(
        &html,
        "form[data-controller=cost-basis-form] p",
        "× 10 shares"
    ));
    assert_eq!(
        count(
            &html,
            &format!("#{form}_total_cost_basis:not([name])[value='125.00']")
        ),
        1
    );
    assert!(contains_text(
        &html,
        &format!("label[for={form}_per_share_cost_basis]"),
        &kernel::i18n::t("holdings.cost_basis_cell.per_share_label")
    ));
    assert_eq!(
        count(&html, &format!("#{form}_per_share_cost_basis[required]")),
        1
    );
    assert!(has_text(
        &html,
        &format!("label[for={form}_total_cost_basis]"),
        &format!(
            "= {}",
            kernel::i18n::t("holdings.cost_basis_cell.total_cost_basis_label")
        )
    ));
    assert_eq!(
        count(&html, "[data-cost-basis-form-target=perShareValue]"),
        0
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor keeps two decimals for zero-decimal currencies"
#[tokio::test]
async fn cost_basis_editor_keeps_two_decimals_for_zero_decimal_currencies() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(2)), Some(dec!(12.2)), false, None).await;
    sqlx::query("UPDATE holdings SET currency = 'JPY' WHERE id = $1")
        .bind(holding)
        .execute(app.db())
        .await
        .unwrap();
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let form = drawer_form(holding);
    assert_eq!(
        count(&html, &format!("#{form}_total_cost_basis[value='24.40']")),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("#{form}_per_share_cost_basis[value='12.20']")
        ),
        1
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor does not round pasted values to its display decimals"
#[tokio::test]
async fn cost_basis_editor_does_not_round_pasted_values_to_its_display_decimals() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert_eq!(
        nested_count(
            &html,
            "form[data-controller=cost-basis-form]",
            "[data-controller=money-field]"
        ),
        2
    );
    assert_eq!(
        nested_count(
            &html,
            "form[data-controller=cost-basis-form]",
            "input[step=any]"
        ),
        2
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor blurs its values in privacy mode"
#[tokio::test]
async fn cost_basis_editor_blurs_its_values_in_privacy_mode() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert_eq!(
        nested_count(
            &html,
            "form[data-controller=cost-basis-form]",
            "input.privacy-sensitive.privacy-sensitive-interactive"
        ),
        2
    );
    assert!(contains_text(
        &html,
        "form[data-controller=cost-basis-form] span.privacy-sensitive",
        "shares"
    ));
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor submits through Turbo so the overwrite confirmation shows"
#[tokio::test]
async fn cost_basis_editor_submits_through_turbo_so_the_overwrite_confirmation_shows() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10)), Some(dec!(12.5)), true, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    assert!(
        count(
            &html,
            "form[data-controller=cost-basis-form][data-turbo-frame=_top][data-turbo-confirm]"
        ) >= 1
    );
    assert_eq!(
        count(
            &html,
            "form[data-controller=cost-basis-form][data-turbo=false]"
        ),
        0
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis overwrite confirmation labels its button in the user's language"
#[tokio::test]
async fn cost_basis_overwrite_confirmation_labels_its_button_in_the_users_language() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    sqlx::query("UPDATE users SET locale = 'de' WHERE id = $1")
        .bind(label("family_admin"))
        .execute(app.db())
        .await
        .unwrap();
    set_holding(&app, holding, Some(dec!(10)), Some(dec!(12.5)), true, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let confirmation: serde_json::Value = serde_json::from_str(
        &attr_of(
            &html,
            "form[data-controller=cost-basis-form]",
            "data-turbo-confirm",
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        confirmation["title"],
        kernel::i18n::t_in("de", "holdings.cost_basis_cell.overwrite_confirm_title")
    );
    assert_eq!(
        confirmation["confirmText"],
        kernel::i18n::t_in("de", "shared.custom_confirm.default_btn_text")
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor shows a stored zero basis instead of placeholders"
#[tokio::test]
async fn cost_basis_editor_shows_a_stored_zero_basis_instead_of_placeholders() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    set_holding(&app, holding, Some(dec!(10)), Some(dec!(0)), true, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let form = drawer_form(holding);
    assert_eq!(
        count(
            &html,
            &format!("#{form}_per_share_cost_basis[value='0.00']")
        ),
        1
    );
    assert_eq!(
        count(&html, &format!("#{form}_total_cost_basis[value='0.00']")),
        1
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor leaves the fields empty for an unknown zero basis"
#[tokio::test]
async fn cost_basis_editor_leaves_the_fields_empty_for_an_unknown_zero_basis() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    // Providers report 0 when they don't know the basis; avg_cost then falls
    // back to the trades, so the editor must not offer 0 for saving.
    set_holding(&app, holding, Some(dec!(10)), Some(dec!(0)), false, None).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    let form = drawer_form(holding);
    assert_eq!(
        count(&html, &format!("#{form}_per_share_cost_basis:not([value])")),
        1
    );
    assert_eq!(
        count(&html, &format!("#{form}_total_cost_basis:not([value])")),
        1
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor keeps the equation operators readable"
#[tokio::test]
async fn cost_basis_editor_keeps_the_equation_operators_readable() {
    let app = App::new().await;
    let holding = first_holding(&app, label("investment")).await;
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings/{holding}")).await).await;

    // Decorative icons (an svg in a labelled button) may be hidden; text may not.
    assert_eq!(
        count(
            &html,
            "form[data-controller=cost-basis-form] [aria-hidden]:not(svg)"
        ),
        0
    );
}

/// Sure: test/controllers/holdings_controller_test.rb: "cost basis editor in the holdings list uses its own field ids"
#[tokio::test]
async fn cost_basis_editor_in_the_holdings_list_uses_its_own_field_ids() {
    let app = App::new().await;
    let account = label("investment");
    let holding = current_holding(&app, account).await;
    sqlx::query("UPDATE holdings SET cost_basis_locked = false WHERE id = $1")
        .bind(holding)
        .execute(app.db())
        .await
        .unwrap();
    let client = app.sign_in("family_admin").await;

    let html = body(client.get(&format!("/holdings?account_id={account}")).await).await;

    assert_eq!(
        count(
            &html,
            &format!(
                "#{}_holding_per_share_cost_basis[name='holding[per_share_cost_basis]']",
                dom_id(holding, Some("popover_cost_basis"))
            )
        ),
        1
    );
    assert_eq!(count(&html, "[id^=drawer_cost_basis_]"), 0);
}

/// Sure: test/controllers/holdings_controller_test.rb: "unlock_cost_basis removes lock"
#[tokio::test]
async fn unlock_cost_basis_removes_lock() {
    let app = App::new().await;
    let account = label("investment");
    let holding = first_holding(&app, account).await;
    set_holding(&app, holding, None, Some(dec!(50.0)), true, Some("manual")).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .post(&format!("/holdings/{holding}/unlock_cost_basis"))
        .await;

    assert_eq!(location(&response), account_holdings_path(account));
    assert_eq!(
        client.notice(),
        Some(kernel::i18n::t("holdings.unlock_cost_basis.success"))
    );
    let (cost_basis, locked, source) = cost_columns(&app, holding).await;
    assert!(!locked);
    assert_eq!(cost_basis, Some(dec!(50.0)));
    assert_eq!(source.as_deref(), Some("manual"));
}

/// Sure's `linked_remapped_holding`: the account is linked to a provider, and the holding is
/// remapped to MSFT from the provider's AAPL with its security locked.
async fn linked_remapped_holding(app: &App, holding: Uuid) {
    let account: Uuid = sqlx::query_scalar("SELECT account_id FROM holdings WHERE id = $1")
        .bind(holding)
        .fetch_one(app.db())
        .await
        .unwrap();
    crate::common::provider_link(app.db(), label("dylan_family"), account).await;
    sqlx::query(
        "UPDATE holdings SET security_id = $2, provider_security_id = $3, security_locked = true WHERE id = $1",
    )
    .bind(holding)
    .bind(label("msft"))
    .bind(label("aapl"))
    .execute(app.db())
    .await
    .unwrap();
}

/// Sure: test/controllers/holdings_controller_test.rb: "reset_security restores the provider security and confirms it"
#[tokio::test]
async fn reset_security_restores_the_provider_security_and_confirms_it() {
    let app = App::new().await;
    let account = label("investment");
    let holding = first_holding(&app, account).await;
    linked_remapped_holding(&app, holding).await;
    let client = app.sign_in("family_admin").await;

    let response = client
        .post(&format!("/holdings/{holding}/reset_security"))
        .await;

    assert_eq!(location(&response), account_holdings_path(account));
    assert_eq!(
        client.notice(),
        Some(kernel::i18n::t("holdings.reset_security.success"))
    );
    let security: Uuid = sqlx::query_scalar("SELECT security_id FROM holdings WHERE id = $1")
        .bind(holding)
        .fetch_one(app.db())
        .await
        .unwrap();
    assert_eq!(security, label("aapl"));
}

/// Sure: test/controllers/holdings_controller_test.rb: "remap_security brings offline security back online"
#[tokio::test]
async fn remap_security_brings_offline_security_back_online() {
    let app = App::new().await;
    let account = label("investment");
    let holding = first_holding(&app, account).await;
    let msft = label("msft");
    // Given: the target security is marked offline (e.g. created by a failed QIF import)
    sqlx::query("UPDATE securities SET offline = true, failed_fetch_count = 3 WHERE id = $1")
        .bind(msft)
        .execute(app.db())
        .await
        .unwrap();
    let client = app.sign_in("family_admin").await;

    // When: user explicitly selects it from the provider search and saves
    let response = client
        .patch(
            &format!("/holdings/{holding}/remap_security"),
            "security_id=MSFT%7CXNAS",
        )
        .await;

    // Then: the security is brought back online and the holding is remapped
    assert_eq!(location(&response), account_holdings_path(account));
    let (security_id, offline, failed): (Uuid, bool, i32) = sqlx::query_as(
        "SELECT h.security_id, s.offline, s.failed_fetch_count FROM holdings h \
         JOIN securities s ON s.id = h.security_id WHERE h.id = $1",
    )
    .bind(holding)
    .fetch_one(app.db())
    .await
    .unwrap();
    assert_eq!(security_id, msft);
    assert!(!offline);
    assert_eq!(failed, 0);
}
