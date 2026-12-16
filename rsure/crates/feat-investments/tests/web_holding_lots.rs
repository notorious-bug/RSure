//! Port of `test/controllers/holding_lots_controller_test.rb`: editing and clearing the cost of one
//! lot of a position, through the HTTP routes, with the drawer's lot editor checked in the page.

mod common;
mod holding_support;
mod restate_support;
mod web_support;

use chrono::NaiveDate;
use feat_investments::engine::materializer::{Strategy, materialize_holdings};
use holding_support::{LotSpec, insert_lot};
use kernel::db::Db;
use restate_support::{HeldLock, fail_restatements, rows_free, wait_until_blocked};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;
use web_support::{
    App, account_holdings_path, body, contains_text, count, form, label, location, today,
};

/// Sure's `setup`: the LOTC security priced for three days, a 60-share and a 40-share buy, and the
/// position materialized from them.
struct Ctx {
    app: App,
    account: Uuid,
    security: Uuid,
    holding: Uuid,
    lot: Uuid,
    buy: Uuid,
}

async fn setup() -> Ctx {
    setup_with(App::new().await).await
}

/// [`setup`] over an application that is already built.
async fn setup_with(app: App) -> Ctx {
    let db = app.db();
    let account = label("investment");
    let security = common::create_security(db, "LOTC", "LOTC", "").await;
    for days in 0..=2 {
        common::create_price(db, security, days_ago(days), dec!(30), "USD").await;
    }
    common::create_trade(db, account, security, dec!(60), days_ago(2), dec!(12)).await;
    let buy = common::create_trade(db, account, security, dec!(40), days_ago(1), dec!(20)).await;
    materialize(db, account, security).await;
    let holding = holding_on(db, account, security, today()).await;
    let lot = lot_of(db, buy.entry_id).await;
    Ctx {
        app,
        account,
        security,
        holding,
        lot,
        buy: buy.entry_id,
    }
}

/// `n.days.ago.to_date`.
fn days_ago(days: i64) -> NaiveDate {
    today() - chrono::Duration::days(days)
}

/// `Holding::Materializer.new(@account.reload, strategy: :forward, security_ids: [ @security.id ]).materialize_holdings`.
async fn materialize(db: &Db, account: Uuid, security: Uuid) {
    materialize_holdings(db, account, Strategy::Forward, today(), Some(&[security]))
        .await
        .expect("holdings materialize");
}

/// `account.holdings.find_by!(security:, date:)`.
async fn holding_on(db: &Db, account: Uuid, security: Uuid, date: NaiveDate) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.find_by!(source_entry: entry)`.
async fn lot_of(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM holding_lots WHERE source_entry_id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `lot.reload.manual_total_cost`.
async fn manual_total(db: &Db, lot: Uuid) -> Option<Decimal> {
    sqlx::query_scalar("SELECT manual_total_cost FROM holding_lots WHERE id = $1")
        .bind(lot)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `@holding.reload.cost_basis`.
async fn cost_basis(db: &Db, holding: Uuid) -> Option<Decimal> {
    sqlx::query_scalar("SELECT cost_basis FROM holdings WHERE id = $1")
        .bind(holding)
        .fetch_one(db)
        .await
        .unwrap()
}

/// `holding.update_columns(cost_basis: 18, cost_basis_source: "provider")`.
async fn set_provider_cost(db: &Db, holding: Uuid, cost: Decimal) {
    sqlx::query(
        "UPDATE holdings SET cost_basis = $2, cost_basis_source = 'provider' WHERE id = $1",
    )
    .bind(holding)
    .bind(cost)
    .execute(db)
    .await
    .unwrap();
}

/// `lot.set_manual_total_cost!(total)`.
async fn set_manual_total(db: &Db, lot: Uuid, total: Decimal) {
    sqlx::query("UPDATE holding_lots SET manual_total_cost = $2 WHERE id = $1")
        .bind(lot)
        .bind(total)
        .execute(db)
        .await
        .unwrap();
}

/// `holding_lot_path(holding, lot)`.
fn lot_path(holding: Uuid, lot: Uuid) -> String {
    format!("/holdings/{holding}/lots/{lot}")
}

/// `unlock_holding_lot_path(holding, lot)`.
fn unlock_path(holding: Uuid, lot: Uuid) -> String {
    format!("/holdings/{holding}/lots/{lot}/unlock")
}

/// `holding_path(holding)`.
fn holding_path(holding: Uuid) -> String {
    format!("/holdings/{holding}")
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "update sets one lot's cost, locks it and restates the position"
#[tokio::test]
async fn update_sets_one_lots_cost_locks_it_and_restates_the_position() {
    let ctx = setup().await;
    let db = ctx.app.db();
    assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(15.2)));
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;

    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(600)));
    assert_eq!(
        cost_basis(db, ctx.holding).await,
        Some(dec!(13.2)),
        "(720 + 600) / 100, without waiting for a sync"
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "a lot cost cannot be set while the provider supplies the position's cost, only cleared"
#[tokio::test]
async fn a_lot_cost_cannot_be_set_while_the_provider_supplies_the_positions_cost_only_cleared() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_manual_total(db, ctx.lot, dec!(500)).await;
    set_provider_cost(db, ctx.holding, dec!(18)).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;
    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(
        client.alert(),
        Some(kernel::i18n::t("holding_lots.provider_cost"))
    );
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(500)));

    let response = client.post(&unlock_path(ctx.holding, ctx.lot)).await;
    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(
        client.notice(),
        Some(kernel::i18n::t("holding_lots.unlock.success"))
    );
    assert_eq!(manual_total(db, ctx.lot).await, None);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an earlier row of a provider-cost position does not open the editor"
#[tokio::test]
async fn an_earlier_row_of_a_provider_cost_position_does_not_open_the_editor() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_provider_cost(db, ctx.holding, dec!(18)).await;
    let earlier = holding_on(db, ctx.account, ctx.security, days_ago(1)).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &lot_path(earlier, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;

    assert_eq!(
        client.alert(),
        Some(kernel::i18n::t("holding_lots.provider_cost"))
    );
    assert_eq!(manual_total(db, ctx.lot).await, None);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "the drawer offers the lot editor for a calculated cost, not a provider's"
#[tokio::test]
async fn the_drawer_offers_the_lot_editor_for_a_calculated_cost_not_a_providers() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;
    let hint = kernel::i18n::t("holdings.lots.provider_cost_hint");
    let clear_hint = kernel::i18n::t("holdings.lots.provider_cost_clear_hint");

    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(&html, &format!("li[data-lot-id='{}'] details", ctx.lot)),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", lot_path(ctx.holding, ctx.lot))
        ),
        1
    );
    assert!(!contains_text(&html, "p", &hint));

    set_provider_cost(db, ctx.holding, dec!(18)).await;
    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(count(&html, &format!("li[data-lot-id='{}']", ctx.lot)), 1);
    assert_eq!(count(&html, "li[data-lot-id] details"), 0);
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", lot_path(ctx.holding, ctx.lot))
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", unlock_path(ctx.holding, ctx.lot))
        ),
        0,
        "no manual cost to clear"
    );
    assert!(contains_text(&html, "p", &hint));
    assert!(!contains_text(&html, "p", &clear_hint));
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "the drawer offers only the clear control for a manual cost under a provider's"
#[tokio::test]
async fn the_drawer_offers_only_the_clear_control_for_a_manual_cost_under_a_providers() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_manual_total(db, ctx.lot, dec!(500)).await;
    set_provider_cost(db, ctx.holding, dec!(18)).await;
    let client = ctx.app.sign_in("family_admin").await;

    let html = body(client.get(&holding_path(ctx.holding)).await).await;

    assert_eq!(
        count(
            &html,
            &format!(
                "form[action='{}'][method='post'] input[name='holding_lot[total_cost_basis]']",
                lot_path(ctx.holding, ctx.lot)
            )
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            &format!(
                "li[data-lot-id='{}'] form[action='{}']",
                ctx.lot,
                unlock_path(ctx.holding, ctx.lot)
            )
        ),
        1
    );
    assert!(contains_text(
        &html,
        "p",
        &kernel::i18n::t("holdings.lots.provider_cost_clear_hint")
    ));
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "resubmitting the same lot id updates it in place and never duplicates"
#[tokio::test]
async fn resubmitting_the_same_lot_id_updates_it_in_place_and_never_duplicates() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;
    let lots_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots")
        .fetch_one(db)
        .await
        .unwrap();
    let created_before: chrono::NaiveDateTime =
        sqlx::query_scalar("SELECT created_at FROM holding_lots WHERE id = $1")
            .bind(ctx.lot)
            .fetch_one(db)
            .await
            .unwrap();

    client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "720")]),
        )
        .await;
    client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;

    let lots_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM holding_lots")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(lots_before, lots_after);
    let lot = lot_of(db, ctx.buy).await;
    let created: chrono::NaiveDateTime =
        sqlx::query_scalar("SELECT created_at FROM holding_lots WHERE id = $1")
            .bind(lot)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(
        (lot, created, manual_total(db, lot).await),
        (ctx.lot, created_before, Some(dec!(600)))
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "unlock returns the lot to its trade's cost"
#[tokio::test]
async fn unlock_returns_the_lot_to_its_trades_cost() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_manual_total(db, ctx.lot, dec!(600)).await;
    materialize(db, ctx.account, ctx.security).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client.post(&unlock_path(ctx.holding, ctx.lot)).await;

    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(client.notice(), Some("Manual cost cleared.".to_string()));
    assert_eq!(manual_total(db, ctx.lot).await, None);
    assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(15.2)));
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "another family's lot id is 404"
#[tokio::test]
async fn another_familys_lot_id_is_404() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let other = common::create_account(db, common::empty_family(), "Other", "USD", 0).await;
    let entry = common::create_trade(db, other, ctx.security, dec!(1), today(), dec!(10)).await;
    let other_lot = insert_lot(
        db,
        &LotSpec {
            source_entry: Some(entry.entry_id),
            ..LotSpec::new(other, ctx.security, dec!(1), "USD")
        },
    )
    .await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .patch(
            &lot_path(ctx.holding, other_lot),
            &form(&[("holding_lot[total_cost_basis]", "5")]),
        )
        .await;

    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(manual_total(db, other_lot).await, None);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an opening lot is not editable"
#[tokio::test]
async fn an_opening_lot_is_not_editable() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let opening = insert_lot(
        db,
        &LotSpec {
            origin_security: Some(ctx.security),
            ..LotSpec::new(ctx.account, ctx.security, dec!(0), "USD")
        },
    )
    .await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .patch(
            &lot_path(ctx.holding, opening),
            &form(&[("holding_lot[total_cost_basis]", "5")]),
        )
        .await;

    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(manual_total(db, opening).await, None);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "a negative, blank, non-numeric, non-finite or oversized total is rejected and the lot is unchanged"
#[tokio::test]
async fn a_negative_blank_non_numeric_non_finite_or_oversized_total_is_rejected_and_the_lot_is_unchanged()
 {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;

    for total in [
        "-1",
        "",
        "abc",
        "12abc",
        "Infinity",
        "NaN",
        "10000000000000000",
    ] {
        let response = client
            .patch(
                &lot_path(ctx.holding, ctx.lot),
                &form(&[("holding_lot[total_cost_basis]", total)]),
            )
            .await;

        assert_eq!(location(&response), account_holdings_path(ctx.account));
        assert_eq!(
            client.alert(),
            Some(kernel::i18n::t("holding_lots.update.error"))
        );
        assert_eq!(manual_total(db, ctx.lot).await, None, "{total:?}");
    }
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "a total is accepted only while its cost per unit fits below 10^15"
#[tokio::test]
async fn a_total_is_accepted_only_while_its_cost_per_unit_fits_below_10_15() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let entry =
        common::create_trade(db, ctx.account, ctx.security, dec!(0.5), today(), dec!(1)).await;
    materialize(db, ctx.account, ctx.security).await;
    let half = lot_of(db, entry.entry_id).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &lot_path(ctx.holding, half),
            &form(&[("holding_lot[total_cost_basis]", "500000000000000")]),
        )
        .await;
    assert_eq!(
        client.alert(),
        Some(kernel::i18n::t("holding_lots.update.error")),
        "10^15 a unit"
    );
    assert_eq!(manual_total(db, half).await, None);

    client
        .patch(
            &lot_path(ctx.holding, half),
            &form(&[("holding_lot[total_cost_basis]", "499999999999999.9999")]),
        )
        .await;
    assert_eq!(
        client.notice(),
        Some(kernel::i18n::t("holding_lots.update.success"))
    );
    assert_eq!(
        manual_total(db, half).await,
        Some(dec!(499999999999999.9999))
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "a total is accepted only while it fits its column, however many units it spreads over"
#[tokio::test]
async fn a_total_is_accepted_only_while_it_fits_its_column_however_many_units_it_spreads_over() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let entry = common::create_trade(
        db,
        ctx.account,
        ctx.security,
        dec!(2000000),
        today(),
        dec!(1),
    )
    .await;
    materialize(db, ctx.account, ctx.security).await;
    let big = lot_of(db, entry.entry_id).await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &lot_path(ctx.holding, big),
            &form(&[("holding_lot[total_cost_basis]", "1000000000000000")]),
        )
        .await;
    assert_eq!(
        client.alert(),
        Some(kernel::i18n::t("holding_lots.update.error"))
    );
    assert_eq!(manual_total(db, big).await, None);

    client
        .patch(
            &lot_path(ctx.holding, big),
            &form(&[("holding_lot[total_cost_basis]", "999999999999999.9999")]),
        )
        .await;
    assert_eq!(
        client.notice(),
        Some(kernel::i18n::t("holding_lots.update.success"))
    );
    assert_eq!(
        manual_total(db, big).await,
        Some(dec!(999999999999999.9999))
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "qty and acquired_on are not permitted on a derived lot"
#[tokio::test]
async fn qty_and_acquired_on_are_not_permitted_on_a_derived_lot() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let before: (Decimal, Option<NaiveDate>) =
        sqlx::query_as("SELECT qty, acquired_on FROM holding_lots WHERE id = $1")
            .bind(ctx.lot)
            .fetch_one(db)
            .await
            .unwrap();
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[
                ("holding_lot[total_cost_basis]", "600"),
                ("holding_lot[qty]", "1"),
                ("holding_lot[acquired_on]", "2000-01-01"),
            ]),
        )
        .await;

    let after: (Decimal, Option<NaiveDate>) =
        sqlx::query_as("SELECT qty, acquired_on FROM holding_lots WHERE id = $1")
            .bind(ctx.lot)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(600)));
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "the drawer lists the position's lots, and only while they add up to it"
#[tokio::test]
async fn the_drawer_lists_the_positions_lots_and_only_while_they_add_up_to_it() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;

    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", lot_path(ctx.holding, ctx.lot))
        ),
        1
    );
    // The row shows a cost per unit while its editor takes the lot's total.
    assert!(contains_text(&html, "summary", "$20.00 per unit"));

    sqlx::query("UPDATE holding_lots SET qty = qty - 1 WHERE id = $1")
        .bind(ctx.lot)
        .execute(db)
        .await
        .unwrap();
    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", lot_path(ctx.holding, ctx.lot))
        ),
        0
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an earlier holding of the position lists no lots"
#[tokio::test]
async fn an_earlier_holding_of_the_position_lists_no_lots() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let earlier = holding_on(db, ctx.account, ctx.security, days_ago(1)).await;
    let qty_today: Decimal = sqlx::query_scalar("SELECT qty FROM holdings WHERE id = $1")
        .bind(ctx.holding)
        .fetch_one(db)
        .await
        .unwrap();
    let qty_earlier: Decimal = sqlx::query_scalar("SELECT qty FROM holdings WHERE id = $1")
        .bind(earlier)
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(
        qty_today, qty_earlier,
        "the quantity alone cannot tell them apart"
    );
    let client = ctx.app.sign_in("family_admin").await;

    let html = body(client.get(&holding_path(earlier)).await).await;
    assert_eq!(
        count(
            &html,
            &format!("form[action^='{}/lots']", holding_path(earlier))
        ),
        0
    );
    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(
            &html,
            &format!("form[action='{}']", lot_path(ctx.holding, ctx.lot))
        ),
        1
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "the cost editor reopens a sub-cent total as it was saved"
#[tokio::test]
async fn the_cost_editor_reopens_a_sub_cent_total_as_it_was_saved() {
    let ctx = setup().await;
    let client = ctx.app.sign_in("family_admin").await;

    client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600.0001")]),
        )
        .await;
    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(
            &html,
            "input[name='holding_lot[total_cost_basis]'][value='600.0001']"
        ),
        1
    );

    client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;
    let html = body(client.get(&holding_path(ctx.holding)).await).await;
    assert_eq!(
        count(
            &html,
            "input[name='holding_lot[total_cost_basis]'][value='600.00']"
        ),
        1
    );
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "a lot row discloses a form only where it can be edited"
#[tokio::test]
async fn a_lot_row_discloses_a_form_only_where_it_can_be_edited() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let opening = insert_lot(
        db,
        &LotSpec {
            origin_security: Some(ctx.security),
            ..LotSpec::new(ctx.account, ctx.security, dec!(5), "USD")
        },
    )
    .await;
    sqlx::query("UPDATE holdings SET qty = qty + 5 WHERE id = $1")
        .bind(ctx.holding)
        .execute(db)
        .await
        .unwrap();
    let client = ctx.app.sign_in("family_admin").await;

    let html = body(client.get(&holding_path(ctx.holding)).await).await;

    assert_eq!(
        count(&html, &format!("li[data-lot-id='{}'] details", ctx.lot)),
        1
    );
    assert_eq!(
        count(&html, &format!("li[data-lot-id='{opening}'] details")),
        0
    );
    assert!(contains_text(
        &html,
        &format!("li[data-lot-id='{opening}']"),
        &kernel::i18n::t("holdings.lots.opening")
    ));
}

/// How many syncs the account has been asked for.
async fn syncs_of(db: &Db, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM syncs WHERE syncable_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Whether the request has written nothing yet: the lot and the account's holdings are free to lock,
/// so it has changed none uncommitted either.
async fn lot_and_holdings_free(db: &Db, ctx: &Ctx) -> bool {
    rows_free(db, "holding_lots", "id = $1", ctx.lot).await
        && rows_free(db, "holdings", "account_id = $1", ctx.account).await
}

/// A restatement and a sync of the same account both lock the account row before writing any
/// holdings, so they serialise in one lock order. The lot change is made under that lock too.
/// A remap can commit while the request waits for the account lock; the request then acts on where
/// the holding and its lot are now.
///
/// Sure: test/controllers/holding_lots_controller_test.rb: "an edit made while a remap moves the lot restates the security it moved to"
#[tokio::test]
async fn an_edit_made_while_a_remap_moves_the_lot_restates_the_security_it_moved_to() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let moved_to = label("msft");
    let client = ctx.app.sign_in("family_admin").await;
    let mut lock = HeldLock::take(db, ctx.account).await;

    let request = async {
        client
            .patch(
                &lot_path(ctx.holding, ctx.lot),
                &form(&[("holding_lot[total_cost_basis]", "600")]),
            )
            .await
    };
    let remap = async {
        wait_until_blocked(db).await;
        // A remap moves the security's holdings, lots and trades together.
        for table in ["holdings", "holding_lots", "trades"] {
            lock.execute(
                &format!("UPDATE {table} SET security_id = '{moved_to}' WHERE security_id = $1"),
                ctx.security,
            )
            .await;
        }
        lock.release().await;
    };
    let (response, ()) = tokio::join!(request, remap);

    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(600)));
    let restated_old: i64 =
        sqlx::query_scalar("SELECT count(*) FROM holdings WHERE security_id = $1")
            .bind(ctx.security)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(
        restated_old, 0,
        "the security the lot moved to is restated, not the one it left"
    );
    assert_eq!(
        cost_basis(db, ctx.holding).await,
        Some(dec!(13.2)),
        "(720 + 600) / 100 on the security the holding moved to"
    );
}

/// The provider-cost refusal is checked again under the lock, since a sync or remap may have handed
/// the position a provider's cost while it waited.
///
/// Sure: test/controllers/holding_lots_controller_test.rb: "an edit is refused if the provider's cost arrives while it waits for the lock"
#[tokio::test]
async fn an_edit_is_refused_if_the_provider_s_cost_arrives_while_it_waits_for_the_lock() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;
    let mut lock = HeldLock::take(db, ctx.account).await;

    let request = async {
        client
            .patch(
                &lot_path(ctx.holding, ctx.lot),
                &form(&[("holding_lot[total_cost_basis]", "600")]),
            )
            .await
    };
    let provider = async {
        wait_until_blocked(db).await;
        lock.execute(
            "UPDATE holdings SET cost_basis = 18, cost_basis_source = 'provider' WHERE id = $1",
            ctx.holding,
        )
        .await;
        lock.release().await;
    };
    let (response, ()) = tokio::join!(request, provider);

    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(manual_total(db, ctx.lot).await, None);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an edit changes the lot and restates under the account's row lock, taken first"
#[tokio::test]
async fn an_edit_changes_the_lot_and_restates_under_the_account_s_row_lock_taken_first() {
    let ctx = setup().await;
    let db = ctx.app.db();
    let client = ctx.app.sign_in("family_admin").await;
    let lock = HeldLock::take(db, ctx.account).await;

    let request = async {
        client
            .patch(
                &lot_path(ctx.holding, ctx.lot),
                &form(&[("holding_lot[total_cost_basis]", "600")]),
            )
            .await
    };
    let observer = async {
        wait_until_blocked(db).await;
        let free = lot_and_holdings_free(db, &ctx).await;
        let waiting = manual_total(db, ctx.lot).await;
        lock.release().await;
        (free, waiting)
    };
    let (response, (free, waiting)) = tokio::join!(request, observer);

    assert!(free, "the edit wrote before it held the account lock");
    assert_eq!(
        waiting, None,
        "the edit had committed before it held the account lock"
    );
    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(600)));
    assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(13.2)));
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an unlock changes the lot and restates under the account's row lock, taken first"
#[tokio::test]
async fn an_unlock_changes_the_lot_and_restates_under_the_account_s_row_lock_taken_first() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_manual_total(db, ctx.lot, dec!(600)).await;
    materialize(db, ctx.account, ctx.security).await;
    assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(13.2)));
    let client = ctx.app.sign_in("family_admin").await;
    let lock = HeldLock::take(db, ctx.account).await;

    let request = async { client.post(&unlock_path(ctx.holding, ctx.lot)).await };
    let observer = async {
        wait_until_blocked(db).await;
        let free = lot_and_holdings_free(db, &ctx).await;
        let waiting = manual_total(db, ctx.lot).await;
        lock.release().await;
        (free, waiting)
    };
    let (response, (free, waiting)) = tokio::join!(request, observer);

    assert!(free, "the unlock wrote before it held the account lock");
    assert_eq!(
        waiting,
        Some(dec!(600)),
        "the unlock had committed before it held the account lock"
    );
    assert_eq!(location(&response), account_holdings_path(ctx.account));
    assert_eq!(manual_total(db, ctx.lot).await, None);
    assert_eq!(
        cost_basis(db, ctx.holding).await,
        Some(dec!(15.2)),
        "the cost returns to the trade's without waiting for a sync"
    );
}

/// The new cost and the holdings restated from it are one change: a restatement that fails leaves
/// the lot as it was.
///
/// Sure: test/controllers/holding_lots_controller_test.rb: "an edit whose restatement fails leaves the lot's cost unchanged"
#[tokio::test]
async fn an_edit_whose_restatement_fails_leaves_the_lot_s_cost_unchanged() {
    let ctx = setup().await;
    let db = ctx.app.db();
    fail_restatements(db).await;
    let syncs = syncs_of(db, ctx.account).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client
        .patch(
            &lot_path(ctx.holding, ctx.lot),
            &form(&[("holding_lot[total_cost_basis]", "600")]),
        )
        .await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(manual_total(db, ctx.lot).await, None);
    assert_eq!(syncs_of(db, ctx.account).await, syncs);
}

/// Sure: test/controllers/holding_lots_controller_test.rb: "an unlock whose restatement fails leaves the lot's cost unchanged"
#[tokio::test]
async fn an_unlock_whose_restatement_fails_leaves_the_lot_s_cost_unchanged() {
    let ctx = setup().await;
    let db = ctx.app.db();
    set_manual_total(db, ctx.lot, dec!(600)).await;
    fail_restatements(db).await;
    let syncs = syncs_of(db, ctx.account).await;
    let client = ctx.app.sign_in("family_admin").await;

    let response = client.post(&unlock_path(ctx.holding, ctx.lot)).await;

    assert_eq!(
        response.status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(manual_total(db, ctx.lot).await, Some(dec!(600)));
    assert_eq!(syncs_of(db, ctx.account).await, syncs);
}

/// Not from Sure: the restate reads and writes through the connection that holds the account lock.
/// Anything that took a second pool connection to write under that lock would wait on the account
/// for ever, which a pool this small shows as a timeout.
#[tokio::test]
async fn a_lot_edit_and_an_unlock_restate_on_a_pool_of_two_connections_without_deadlocking() {
    for max_connections in [2, 1] {
        let ctx = setup_with(App::with_max_connections(max_connections).await).await;
        let db = ctx.app.db();
        let client = ctx.app.sign_in("family_admin").await;
        let deadline = std::time::Duration::from_secs(30);

        let edit = tokio::time::timeout(
            deadline,
            client.patch(
                &lot_path(ctx.holding, ctx.lot),
                &form(&[("holding_lot[total_cost_basis]", "600")]),
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("the edit deadlocked on a pool of {max_connections}"));
        assert_eq!(location(&edit), account_holdings_path(ctx.account));
        assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(13.2)));

        let unlock =
            tokio::time::timeout(deadline, client.post(&unlock_path(ctx.holding, ctx.lot)))
                .await
                .unwrap_or_else(|_| panic!("the unlock deadlocked on a pool of {max_connections}"));
        assert_eq!(location(&unlock), account_holdings_path(ctx.account));
        assert_eq!(cost_basis(db, ctx.holding).await, Some(dec!(15.2)));
    }
}
