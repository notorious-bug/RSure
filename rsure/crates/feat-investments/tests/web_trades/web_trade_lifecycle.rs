//! WS-24 integration: a trade entered over HTTP is reflected in holdings, balances and portfolio.

use crate::trade_web_support::{SignedIn, body, form};
use chrono::Utc;
use engine_balances::cache::HoldingsSource;
use engine_balances::calc::Strategy as BalanceStrategy;
use engine_balances::materializer::Materializer;
use feat_investments::engine::materializer::materialize_account;
use feat_investments::security::{self, NewSecurity};
use kernel::test_support::identify;
use rust_decimal::Decimal;

#[tokio::test]
async fn posting_a_trade_recomputes_holdings_balance_and_portfolio() {
    let app = SignedIn::admin().await;
    let db = &app.db;
    let family = identify("dylan_family");
    let investment: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO investments (created_at, updated_at) VALUES (now(), now()) RETURNING id",
    )
    .fetch_one(&**db)
    .await
    .unwrap();
    let account: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (family_id, name, accountable_type, accountable_id, currency, balance, cash_balance, status, created_at, updated_at) \
         VALUES ($1, 'Lifecycle Brokerage', 'Investment', $2, 'USD', 0, 0, 'active', now(), now()) RETURNING id",
    )
    .bind(family)
    .bind(investment)
    .fetch_one(&**db)
    .await
    .unwrap();
    let now = Utc::now();
    let date = kernel::period::today_in_at("UTC", now);
    let mut tx = db.begin().await.unwrap();
    let opening = feat_accounts::BalanceAccount {
        id: account,
        currency: "USD".into(),
        kind: kernel::models::AccountableType::Investment,
    };
    let result = feat_accounts::set_opening_balance(
        &mut tx,
        &opening,
        Decimal::from(1000),
        date.pred_opt(),
        date,
        now.naive_utc(),
    )
    .await
    .unwrap();
    assert!(result.changes_made);
    tx.commit().await.unwrap();
    let security = security::create(
        db,
        NewSecurity {
            ticker: "WS24LIFE (NASDAQ)".to_string(),
            name: Some("Lifecycle Test".to_string()),
            exchange_operating_mic: None,
            kind: None,
            offline: true,
        },
    )
    .await
    .expect("offline security created");

    let response = app
        .post(
            &format!("/trades?account_id={account}"),
            &form(&[
                ("model[type]", "buy"),
                ("model[date]", &date.to_string()),
                ("model[ticker]", "WS24LIFE (NASDAQ)"),
                ("model[qty]", "10"),
                ("model[price]", "20"),
                ("model[currency]", "USD"),
            ]),
        )
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);

    let values = materialize_account(db, family, account, now)
        .await
        .expect("holdings recomputed");
    Materializer::new(account, BalanceStrategy::Forward, date)
        .holdings(HoldingsSource::Provided(values))
        .materialize_balances(db)
        .await
        .expect("balances recomputed");

    let holding: (Decimal, Decimal, Option<Decimal>) = sqlx::query_as(
        "SELECT qty, amount, cost_basis FROM holdings WHERE account_id = $1 AND security_id = $2 ORDER BY date DESC LIMIT 1",
    )
    .bind(account)
    .bind(security.id)
    .fetch_one(&**db)
    .await
    .unwrap();
    assert_eq!(
        holding,
        (
            Decimal::from(10),
            Decimal::from(200),
            Some(Decimal::from(20))
        )
    );
    let (cash, balance): (Decimal, Decimal) =
        sqlx::query_as("SELECT cash_balance, balance FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(&**db)
            .await
            .unwrap();
    assert_eq!(cash, Decimal::from(800));
    assert_eq!(balance, Decimal::from(1000));

    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) || '{\"preview_features_enabled\":true}'::jsonb WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .execute(&**db)
    .await
    .unwrap();
    let response = app.get("/portfolio").await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains("WS24LIFE"),
        "portfolio should render the new holding"
    );
    assert!(
        html.contains("Lifecycle Brokerage"),
        "portfolio should render the account"
    );
}
