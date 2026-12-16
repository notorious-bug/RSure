//! Port of the tests of test/models/holding_lot_disposal_test.rb that read the trade model:
//! `Trade#realized_gain_loss`, `Trade#lot_choices`, `Trade#update` and the fallbacks through
//! `Holding#avg_cost`. The lot-book-only tests are in `holding_lot_disposal.rs`.
//!
//! The clock is June 2024 (`trade_support::d`), as Sure's `travel_to TODAY` freezes it.

mod common;
mod trade_support;

use common::{empty_family, provider_link, set_entry_id};
use feat_investments::engine::materializer::Strategy;
use feat_investments::holding::Holding;
use feat_investments::trade::{TradeChanges, TradeRecord, update};
use kernel::db::Db;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use trade_support::*;
use uuid::Uuid;

/// `Trade.find(sale.entryable_id).realized_gain_loss&.value&.amount`.
async fn gain(db: &Db, sale: Uuid) -> Option<Decimal> {
    TradeRecord::find(db, sale)
        .await
        .unwrap()
        .realized_gain_loss(db)
        .await
        .unwrap()
        .map(|trend| trend.value().amount())
}

/// `Trade.find(sale.entryable_id).lot_choices.to_a`, as entry ids.
async fn choices(db: &Db, sale: Uuid) -> Vec<Uuid> {
    TradeRecord::find(db, sale)
        .await
        .unwrap()
        .lot_choices(db)
        .await
        .unwrap()
}

/// `Trade.find(sale.entryable_id).update!(lot_source_entry: lot)`.
async fn name_lot(db: &Db, sale: Uuid, lot: Uuid) {
    update(db, sale, TradeChanges::lot(Some(lot)))
        .await
        .unwrap();
}

/// `Trade.find(sale.entryable_id).update(lot_source_entry: lot)`: whether the lot is accepted.
async fn names(db: &Db, sale: Uuid, lot: Uuid) -> bool {
    update(db, sale, TradeChanges::lot(Some(lot))).await.is_ok()
}

/// The lot-source id a sale's trade row holds.
async fn stored_lot(db: &Db, sale: Uuid) -> Option<Uuid> {
    TradeRecord::find(db, sale)
        .await
        .unwrap()
        .trade
        .lot_source_entry_id
}

/// `@account.holdings.find_by!(security:, date:).avg_cost.amount`, read on a fresh copy.
async fn avg_cost_on(
    db: &Db,
    account: Uuid,
    security: Uuid,
    date: chrono::NaiveDate,
) -> Option<Decimal> {
    let row = holding_id_on(db, account, security, date).await;
    Holding::find(db, row)
        .await
        .unwrap()
        .avg_cost(db)
        .await
        .unwrap()
        .map(|money| money.amount())
}

/// The id of the holding of `security` on `date` in `account`.
async fn holding_id_on(db: &Db, account: Uuid, security: Uuid, date: chrono::NaiveDate) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM holdings WHERE account_id = $1 AND security_id = $2 AND date = $3 ORDER BY currency LIMIT 1",
    )
    .bind(account)
    .bind(security)
    .bind(date)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `Holding#avg_cost` of a holding id, on a fresh copy so no earlier answer is reused.
async fn fallback_cost(db: &Db, holding: Uuid) -> Option<Decimal> {
    Holding::find(db, holding)
        .await
        .unwrap()
        .avg_cost(db)
        .await
        .unwrap()
        .map(|money| money.amount())
}

/// `link_account`: the provider linked to the account, returned by id.
async fn link_account(db: &Db, account: Uuid) -> Uuid {
    provider_link(db, empty_family(), account).await
}

/// `@account.holdings.create!(..., account_provider: @account_provider)` on `d(10)`.
async fn provider_holding(
    db: &Db,
    account: Uuid,
    provider: Uuid,
    security: Uuid,
    qty: Decimal,
    basis: Option<Decimal>,
) {
    sqlx::query(
        "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, cost_basis, \
           account_provider_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 30, $5, 'USD', $6, $7, now(), now())",
    )
    .bind(account)
    .bind(security)
    .bind(d(10))
    .bind(qty)
    .bind(qty * dec!(30))
    .bind(basis)
    .bind(provider)
    .execute(db)
    .await
    .unwrap();
}

/// `@account_provider.destroy!`: the provider's holdings lose the link, then the link goes.
async fn destroy_provider(db: &Db, provider: Uuid) {
    sqlx::query("UPDATE holdings SET account_provider_id = NULL WHERE account_provider_id = $1")
        .bind(provider)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("DELETE FROM account_providers WHERE id = $1")
        .bind(provider)
        .execute(db)
        .await
        .unwrap();
}

/// `example_trades`: 60 bought at 12 on day 2, 40 at 20 on day 4, 40 sold at 25 on day 6, in a
/// security priced at 30. Returns the security and the three entries.
async fn example_trades(db: &Db, account: Uuid, ticker: &str) -> (Uuid, [Uuid; 3]) {
    let security = priced(db, ticker, dec!(30)).await;
    let first = trade(db, account, security, dec!(60), dec!(12), 2).await;
    let second = trade(db, account, security, dec!(40), dec!(20), 4).await;
    let sale = trade(db, account, security, dec!(-40), dec!(25), 6).await;
    (security, [first, second, sale])
}

/// `linked_example(method:)`: the example on a linked account whose provider holds the remaining 60
/// and gives no cost for them. Returns (account, security, twenty, sale).
async fn linked_example(db: &Db, method: &str, ticker: &str) -> (Uuid, Uuid, Uuid, Uuid) {
    let account = setup_account(db, "Lots", "USD", method).await;
    let provider = link_account(db, account).await;
    let security = priced(db, ticker, dec!(30)).await;
    trade(db, account, security, dec!(60), dec!(12), 2).await;
    let twenty = trade(db, account, security, dec!(40), dec!(20), 4).await;
    let sale = trade(db, account, security, dec!(-40), dec!(25), 6).await;
    provider_holding(db, account, provider, security, dec!(60), None).await;
    materialize(db, account, Strategy::Reverse, None).await;
    (account, security, twenty, sale)
}

/// `build_reverse_fixture(pre_history:)`: a fifo account linked to a provider, holding `pre_history`
/// units from before its first imported trade. 10 bought at 100 on day 3, 10 at 200 on day 4, then
/// 4 sold at 300 on day 5, and the provider holds 16 plus the pre-history on day 10.
struct ReverseFixture {
    account: Uuid,
    provider: Uuid,
    security: Uuid,
    first: Uuid,
    sale: Uuid,
}

async fn build_reverse_fixture(db: &Db, pre_history: i64) -> ReverseFixture {
    let account = setup_account(db, "Lots", "USD", "fifo").await;
    let provider = link_account(db, account).await;
    let security = priced(db, "FIFR", dec!(30)).await;
    let first = trade(db, account, security, dec!(10), dec!(100), 3).await;
    trade(db, account, security, dec!(10), dec!(200), 4).await;
    let sale = trade(db, account, security, dec!(-4), dec!(300), 5).await;
    provider_holding(
        db,
        account,
        provider,
        security,
        Decimal::from(16 + pre_history),
        None,
    )
    .await;
    ReverseFixture {
        account,
        provider,
        security,
        first,
        sale,
    }
}

/// `HoldingLot.where(security:).where("qty >= 2").order(:id).first`, by id.
async fn first_lot_with_at_least(db: &Db, security: Uuid, qty: Decimal) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM holding_lots WHERE security_id = $1 AND qty >= $2 ORDER BY id LIMIT 1",
    )
    .bind(security)
    .bind(qty)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `HoldingLot.derived.where(account:).where("qty > 0").first`: its id and quantity.
async fn first_open_derived_lot(db: &Db, account: Uuid) -> (Uuid, Decimal) {
    sqlx::query_as(
        "SELECT id, qty FROM holding_lots WHERE account_id = $1 AND source_entry_id IS NOT NULL AND qty > 0 \
         ORDER BY id LIMIT 1",
    )
    .bind(account)
    .fetch_one(db)
    .await
    .unwrap()
}

/// `example(method:)`: the realized gain of the sale, and the average cost of what remains.
async fn example(db: &Db, method: &str, ticker: &str) -> (Option<Decimal>, Option<Decimal>) {
    let account = setup_account(db, "Lots", "USD", method).await;
    let (security, [_, _, sale]) = example_trades(db, account, ticker).await;
    materialize(db, account, Strategy::Forward, None).await;
    (
        gain(db, sale).await,
        avg_cost_on(db, account, security, d(10)).await,
    )
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a transfer-in sold under fifo leaves the remaining position's basis known, forward and reverse"
#[tokio::test]
async fn a_transfer_in_sold_under_fifo_leaves_the_remaining_position_s_basis_known_forward_and_reverse()
 {
    let db = fixture_db().await;
    for (strategy, letter) in [(Strategy::Forward, "f"), (Strategy::Reverse, "r")] {
        let reverse = matches!(strategy, Strategy::Reverse);
        let mut figures = Vec::new();
        for method in ["average", "fifo"] {
            let account = setup_account(&db, "Lots", "USD", method).await;
            let security = priced(&db, &format!("FIFT{letter}{}", &method[..1]), dec!(30)).await;
            transfer(&db, account, security, dec!(10), dec!(30), 2).await;
            trade(&db, account, security, dec!(10), dec!(12), 3).await;
            trade(&db, account, security, dec!(-10), dec!(30), 5).await;
            if reverse {
                let provider = link_account(&db, account).await;
                provider_holding(&db, account, provider, security, dec!(10), None).await;
            }
            materialize(
                &db,
                account,
                if reverse {
                    Strategy::Reverse
                } else {
                    Strategy::Forward
                },
                None,
            )
            .await;
            figures.push(cost_basis_on(&db, account, security, d(9)).await);
        }

        assert_eq!(
            figures,
            vec![None, Some(dec!(12))],
            "{letter}: average stays unknown until the position closes"
        );
    }
}

/// Sure: test/models/holding_lot_disposal_test.rb: "naming the $20 lot realizes $200 and leaves $12 avg, forward and reverse"
#[tokio::test]
async fn naming_the_20_lot_realizes_200_and_leaves_12_avg_forward_and_reverse() {
    let db = fixture_db().await;
    for (strategy, ticker) in [(Strategy::Forward, "NAMf"), (Strategy::Reverse, "NAMr")] {
        let reverse = matches!(strategy, Strategy::Reverse);
        let account = setup_account(&db, "Lots", "USD", "fifo").await;
        let security = priced(&db, ticker, dec!(30)).await;
        trade(&db, account, security, dec!(60), dec!(12), 2).await;
        let twenty = trade(&db, account, security, dec!(40), dec!(20), 4).await;
        let sale = trade(&db, account, security, dec!(-40), dec!(25), 6).await;
        if reverse {
            let provider = link_account(&db, account).await;
            provider_holding(&db, account, provider, security, dec!(60), None).await;
        }
        materialize(
            &db,
            account,
            if reverse {
                Strategy::Reverse
            } else {
                Strategy::Forward
            },
            None,
        )
        .await;
        assert_eq!(
            gain(&db, sale).await,
            Some(dec!(520)),
            "oldest first without a name"
        );

        name_lot(&db, sale, twenty).await;
        materialize(
            &db,
            account,
            if reverse {
                Strategy::Reverse
            } else {
                Strategy::Forward
            },
            None,
        )
        .await;

        assert_eq!(gain(&db, sale).await, Some(dec!(200)));
        assert_eq!(
            cost_basis_on(&db, account, security, d(9)).await,
            Some(dec!(12))
        );
    }
}

/// Sure: test/models/holding_lot_disposal_test.rb: "naming a lot larger than its open qty consumes the rest by the account method"
#[tokio::test]
async fn naming_a_lot_larger_than_its_open_qty_consumes_the_rest_by_the_account_method() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMR", dec!(30)).await;
    trade(&db, account, security, dec!(60), dec!(12), 2).await;
    let twenty = trade(&db, account, security, dec!(40), dec!(20), 4).await;
    let sale = trade(&db, account, security, dec!(-70), dec!(25), 6).await;
    name_lot(&db, sale, twenty).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        gain(&db, sale).await,
        Some(dec!(1750) - dec!(1160)),
        "40 x $20 named, then 30 x $12 oldest"
    );
    assert_eq!(
        avg_cost_on(&db, account, security, d(10)).await,
        Some(dec!(12))
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a named lot that is no longer open falls back to oldest first"
#[tokio::test]
async fn a_named_lot_that_is_no_longer_open_falls_back_to_oldest_first() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMC", dec!(30)).await;
    trade(&db, account, security, dec!(60), dec!(12), 2).await;
    let twenty = trade(&db, account, security, dec!(40), dec!(20), 4).await;
    let first_sale = trade(&db, account, security, dec!(-40), dec!(25), 5).await;
    name_lot(&db, first_sale, twenty).await;
    let later = trade(&db, account, security, dec!(-20), dec!(25), 6).await;
    name_lot(&db, later, twenty).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        gain(&db, later).await,
        Some(dec!(500) - dec!(240)),
        "the $20 lot is gone, so 20 x $12"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "an average account ignores a named lot"
#[tokio::test]
async fn an_average_account_ignores_a_named_lot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "average").await;
    let (security, [_, twenty, sale]) = example_trades(&db, account, "AVGN").await;
    set_lot_column(&db, sale, Some(twenty)).await;

    let before = disposal_count(&db).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(disposal_count(&db).await, before, "no disposal is recorded");
    assert_eq!(gain(&db, sale).await, Some(dec!(392)));
    assert_eq!(
        avg_cost_on(&db, account, security, d(10)).await,
        Some(dec!(15.2))
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "naming another account's lot is rejected"
#[tokio::test]
async fn naming_another_account_s_lot_is_rejected() {
    let db = fixture_db().await;
    let mine = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMX", dec!(30)).await;
    let sale = trade(&db, mine, security, dec!(-10), dec!(25), 6).await;
    let theirs_account = setup_account(&db, "Theirs", "USD", "fifo").await;
    let theirs = trade(&db, theirs_account, security, dec!(40), dec!(20), 4).await;

    let refused = update(&db, sale, TradeChanges::lot(Some(theirs))).await;

    assert!(refused.is_err(), "a lot of another account is not a choice");
    assert_eq!(stored_lot(&db, sale).await, None);
    assert_eq!(account_of_entry(&db, sale).await, mine);
}

async fn account_of_entry(db: &Db, entry: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT account_id FROM entries WHERE id = $1")
        .bind(entry)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sale can name only an earlier acquisition of its own security, in a fifo account"
#[tokio::test]
async fn a_sale_can_name_only_an_earlier_acquisition_of_its_own_security_in_a_fifo_account() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMV", dec!(30)).await;
    let other_security = priced(&db, "NAMW", dec!(30)).await;
    let earlier = trade(&db, account, security, dec!(40), dec!(20), 4).await;
    let later = trade(&db, account, security, dec!(40), dec!(20), 7).await;
    let other = trade(&db, account, other_security, dec!(40), dec!(20), 4).await;
    let another_sale = trade(&db, account, security, dec!(-1), dec!(25), 5).await;
    let same_day = trade(&db, account, security, dec!(5), dec!(20), 6).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(25), 6).await;
    entered_in_order(&db, &[same_day, sale]).await;

    for entry in [later, other, another_sale] {
        assert!(!names(&db, sale, entry).await, "{entry}");
    }
    assert!(
        names(&db, sale, same_day).await,
        "an acquisition on the sale's own date"
    );
    assert!(names(&db, sale, earlier).await);
    assert!(!names(&db, earlier, earlier).await, "a buy names no lot");
    let transfer_out = transfer(&db, account, security, dec!(-1), dec!(25), 6).await;
    assert!(
        !names(&db, transfer_out, earlier).await,
        "a transfer out names no lot"
    );

    set_lot_column(&db, sale, None).await;
    set_method(&db, account, "average").await;
    assert!(
        !names(&db, sale, earlier).await,
        "an average account names no lot"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a same-day buy is offered only when it was entered before the sale"
#[tokio::test]
async fn a_same_day_buy_is_offered_only_when_it_was_entered_before_the_sale() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMS", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let before = trade(&db, account, security, dec!(5), dec!(22), 6).await;
    let sale = trade(&db, account, security, dec!(-3), dec!(25), 6).await;
    let after = trade(&db, account, security, dec!(4), dec!(24), 6).await;
    entered_in_order(&db, &[before, sale, after]).await;

    let offered = choices(&db, sale).await;
    assert!(offered.contains(&before));
    assert!(!offered.contains(&after));
    assert!(
        !names(&db, sale, after).await,
        "a buy the sale replays before"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a same-day buy stamped with the sale's created_at is offered and sold from"
#[tokio::test]
async fn a_same_day_buy_stamped_with_the_sale_s_created_at_is_offered_and_sold_from() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMV", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let sale = trade(&db, account, security, dec!(-3), dec!(25), 6).await;
    let vest = trade(&db, account, security, dec!(5), dec!(22), 6).await;
    set_created_at(&db, sale, trade_clock()).await;
    set_created_at(&db, vest, trade_clock()).await;
    let sale_id: Uuid = "00000000-0000-0000-0000-000000000001".parse().unwrap();
    let vest_id: Uuid = "ffffffff-ffff-ffff-ffff-ffffffffffff".parse().unwrap();
    set_entry_id(&db, sale, sale_id).await;
    set_entry_id(&db, vest, vest_id).await;

    assert!(choices(&db, sale_id).await.contains(&vest_id));
    assert!(names(&db, sale_id, vest_id).await);

    materialize(&db, account, Strategy::Forward, None).await;
    assert_eq!(
        disposals_of(&db, sale_id)
            .await
            .iter()
            .map(|(lot, qty, _)| (*lot, *qty))
            .collect::<Vec<_>>(),
        vec![(Some(vest_id), dec!(3))]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sale's held choice stays offered even once the replay no longer reaches it first"
#[tokio::test]
async fn a_sale_s_held_choice_stays_offered_even_once_the_replay_no_longer_reaches_it_first() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMU", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let sale = trade(&db, account, security, dec!(-3), dec!(25), 6).await;
    let after = trade(&db, account, security, dec!(4), dec!(24), 6).await;
    entered_in_order(&db, &[sale, after]).await;
    set_lot_column(&db, sale, Some(after)).await;

    assert!(choices(&db, sale).await.contains(&after));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a named same-day lot entered before the sale is the one it sells from"
#[tokio::test]
async fn a_named_same_day_lot_entered_before_the_sale_is_the_one_it_sells_from() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMT", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let same_day = trade(&db, account, security, dec!(5), dec!(22), 6).await;
    let sale = trade(&db, account, security, dec!(-3), dec!(25), 6).await;
    entered_in_order(&db, &[same_day, sale]).await;
    name_lot(&db, sale, same_day).await;

    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        disposals_of(&db, sale)
            .await
            .iter()
            .map(|(lot, qty, _)| (*lot, *qty))
            .collect::<Vec<_>>(),
        vec![(Some(same_day), dec!(3))]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "editing a sale keeps a choice it already holds, even one it could no longer make"
#[tokio::test]
async fn editing_a_sale_keeps_a_choice_it_already_holds_even_one_it_could_no_longer_make() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMK", dec!(30)).await;
    let twenty = trade(&db, account, security, dec!(40), dec!(20), 4).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(25), 6).await;
    name_lot(&db, sale, twenty).await;
    set_method(&db, account, "average").await;
    assert!(
        choices(&db, sale).await.is_empty(),
        "an average account offers none"
    );

    let changed = update(
        &db,
        sale,
        TradeChanges {
            qty: Some(dec!(-5)),
            price: Some(dec!(26)),
            ..TradeChanges::default()
        },
    )
    .await;
    assert!(changed.is_ok());
    assert_eq!(stored_lot(&db, sale).await, Some(twenty));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sale is offered only the lots still open on its date"
#[tokio::test]
async fn a_sale_is_offered_only_the_lots_still_open_on_its_date() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMO", dec!(30)).await;
    let first = trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let first_sale = trade(&db, account, security, dec!(-10), dec!(25), 3).await;
    let second = trade(&db, account, security, dec!(10), dec!(22), 4).await;
    let later_sale = trade(&db, account, security, dec!(-5), dec!(25), 6).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        choices(&db, first_sale).await,
        vec![first],
        "the lot this sale emptied"
    );
    assert_eq!(
        choices(&db, later_sale).await,
        vec![second],
        "the lot an earlier sale emptied was offered"
    );
    assert!(
        !names(&db, later_sale, first).await,
        "a sold-out lot can be named by a crafted submit"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a lot an earlier sale on the same day emptied is not offered"
#[tokio::test]
async fn a_lot_an_earlier_sale_on_the_same_day_emptied_is_not_offered() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMS2", dec!(30)).await;
    let first = trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let second = trade(&db, account, security, dec!(10), dec!(22), 3).await;
    let first_sale = trade(&db, account, security, dec!(-10), dec!(25), 5).await;
    let later_sale = trade(&db, account, security, dec!(-5), dec!(25), 5).await;
    entered_in_order(&db, &[first_sale, later_sale]).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        choices(&db, first_sale).await,
        vec![first, second],
        "both lots are open when the first sale runs"
    );
    assert_eq!(
        choices(&db, later_sale).await,
        vec![second],
        "the lot the earlier sale that day emptied was offered"
    );
    assert!(!names(&db, later_sale, first).await);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a lot a later transfer out emptied is still offered"
#[tokio::test]
async fn a_lot_a_later_transfer_out_emptied_is_still_offered() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMT2", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(20), 2).await;
    let second = trade(&db, account, security, dec!(10), dec!(22), 3).await;
    let sale = trade(&db, account, security, dec!(-5), dec!(25), 4).await;
    transfer(&db, account, security, dec!(-15), dec!(25), 6).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        lot_qty_of_entry(&db, second).await,
        dec!(0),
        "the transfer out empties the lot"
    );
    assert!(choices(&db, sale).await.contains(&second));
    assert!(
        names(&db, sale, second).await,
        "a lot open on the sale's date can be named"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "lots a transfer out emptied before the sale are not offered"
#[tokio::test]
async fn lots_a_transfer_out_emptied_before_the_sale_are_not_offered() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMU2", dec!(30)).await;
    let first = trade(&db, account, security, dec!(10), dec!(20), 2).await;
    trade(&db, account, security, dec!(10), dec!(22), 3).await;
    transfer(&db, account, security, dec!(-20), dec!(25), 4).await;
    let third = trade(&db, account, security, dec!(10), dec!(24), 5).await;
    let sale = trade(&db, account, security, dec!(-5), dec!(25), 6).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(choices(&db, sale).await, vec![third]);
    assert!(!names(&db, sale, first).await);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "an empty opening lot leaves the sale's choices alone"
#[tokio::test]
async fn an_empty_opening_lot_leaves_the_sale_s_choices_alone() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMZ", dec!(30)).await;
    let buy = trade(&db, account, security, dec!(10), dec!(20), 2).await;
    materialize(&db, account, Strategy::Forward, None).await;
    opening_lot(&db, account, security, dec!(0), "USD", true).await;
    // Entered since the last sync, so no disposal is dated on or after it.
    let sale = trade(&db, account, security, dec!(-5), dec!(25), 6).await;

    assert_eq!(choices(&db, sale).await, vec![buy]);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sale's held choice stays offered once its lot is sold out"
#[tokio::test]
async fn a_sale_s_held_choice_stays_offered_once_its_lot_is_sold_out() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMH", dec!(30)).await;
    let first = trade(&db, account, security, dec!(10), dec!(20), 2).await;
    trade(&db, account, security, dec!(-10), dec!(25), 3).await;
    let second = trade(&db, account, security, dec!(10), dec!(22), 4).await;
    let later_sale = trade(&db, account, security, dec!(-5), dec!(25), 6).await;
    set_lot_column(&db, later_sale, Some(first)).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(choices(&db, later_sale).await, vec![first, second]);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "deleting the named acquisition clears the choice"
#[tokio::test]
async fn deleting_the_named_acquisition_clears_the_choice() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "NAMD", dec!(30)).await;
    let twenty = trade(&db, account, security, dec!(40), dec!(20), 4).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(25), 6).await;
    name_lot(&db, sale, twenty).await;

    destroy_entry(&db, twenty).await;

    assert_eq!(stored_lot(&db, sale).await, None);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "fifo consumes the oldest lot first"
#[tokio::test]
async fn fifo_consumes_the_oldest_lot_first() {
    let db = fixture_db().await;
    let average = example(&db, "average", "FIFa").await;
    let fifo = example(&db, "fifo", "FIFf").await;

    assert_eq!(average, (Some(dec!(392)), Some(dec!(15.2))));
    assert_eq!(fifo.0, Some(dec!(520)), "basis 40 x $12 = $480");
    assert!((fifo.1.unwrap() - dec!(17.3333)).abs() <= dec!(0.0001));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "fifo sale crossing two lots"
#[tokio::test]
async fn fifo_sale_crossing_two_lots() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFB", dec!(30)).await;
    trade(&db, account, security, dec!(60), dec!(12), 2).await;
    trade(&db, account, security, dec!(40), dec!(20), 3).await;
    let sale = trade(&db, account, security, dec!(-70), dec!(25), 6).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        gain(&db, sale).await,
        Some(dec!(1750) - dec!(920)),
        "60 x $12 + 10 x $20 = $920"
    );
    assert_eq!(disposal_cost_of(&db, sale).await, dec!(920));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a sale entered ahead of the day's purchase is priced at that purchase"
#[tokio::test]
async fn under_fifo_a_sale_entered_ahead_of_the_day_s_purchase_is_priced_at_that_purchase() {
    let db = fixture_db().await;
    let mut gains = Vec::new();
    for (method, ticker) in [("average", "FIFDa"), ("fifo", "FIFDf")] {
        let account = setup_account(&db, "Lots", "USD", method).await;
        let security = priced(&db, ticker, dec!(30)).await;
        let sale = trade(&db, account, security, dec!(-10), dec!(250), 5).await;
        let buy = trade(&db, account, security, dec!(10), dec!(200), 5).await;
        entered_in_order(&db, &[sale, buy]).await;
        materialize(&db, account, Strategy::Forward, None).await;
        gains.push(gain(&db, sale).await);
    }

    assert_eq!(
        gains,
        vec![Some(dec!(500)), Some(dec!(500))],
        "the fifo sale is covered by the day's 10 at $200"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a short sale covered on a later day is measured against that cover"
#[tokio::test]
async fn under_fifo_a_short_sale_covered_on_a_later_day_is_measured_against_that_cover() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFL", dec!(30)).await;
    let lot = trade(&db, account, security, dec!(5), dec!(100), 2).await;
    let sale = trade(&db, account, security, dec!(-15), dec!(220), 3).await;
    let cover = trade(&db, account, security, dec!(10), dec!(250), 7).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        gain(&db, sale).await,
        Some(dec!(3300) - (dec!(5) * dec!(100) + dec!(10) * dec!(250)))
    );
    let mut disposals = disposals_of(&db, sale).await;
    disposals.sort_by_key(|(_, _, cost)| *cost);
    assert_eq!(
        disposals,
        vec![
            (Some(lot), dec!(5), Some(dec!(100))),
            (Some(cover), dec!(10), Some(dec!(250)))
        ]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under average a same-day round trip entered sale first leaves no cost behind"
#[tokio::test]
async fn under_average_a_same_day_round_trip_entered_sale_first_leaves_no_cost_behind() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "average").await;
    let security = priced(&db, "AVGD", dec!(30)).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(250), 5).await;
    let buy = trade(&db, account, security, dec!(10), dec!(200), 5).await;
    entered_in_order(&db, &[sale, buy]).await;
    trade(&db, account, security, dec!(10), dec!(300), 6).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        avg_cost_on(&db, account, security, d(6)).await,
        Some(dec!(300))
    );
    assert_eq!(gain(&db, sale).await, Some(dec!(500)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a day's purchase entered first replays as before"
#[tokio::test]
async fn under_fifo_a_day_s_purchase_entered_first_replays_as_before() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFE", dec!(30)).await;
    let buy = trade(&db, account, security, dec!(10), dec!(200), 5).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(250), 5).await;
    entered_in_order(&db, &[buy, sale]).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(gain(&db, sale).await, Some(dec!(500)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo a sale entered ahead of the day's purchase still takes the oldest lot"
#[tokio::test]
async fn under_fifo_a_sale_entered_ahead_of_the_day_s_purchase_still_takes_the_oldest_lot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFO", dec!(30)).await;
    trade(&db, account, security, dec!(10), dec!(100), 2).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(250), 5).await;
    let buy = trade(&db, account, security, dec!(10), dec!(200), 5).await;
    entered_in_order(&db, &[sale, buy]).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(
        gain(&db, sale).await,
        Some(dec!(1500)),
        "10 x ($250 - $100)"
    );
    let open: Vec<(Decimal, Option<Decimal>)> =
        sqlx::query_as("SELECT qty, unit_cost FROM holding_lots WHERE account_id = $1 AND security_id = $2 AND qty > 0")
            .bind(account)
            .bind(security)
            .fetch_all(&*db)
            .await
            .unwrap();
    assert_eq!(open, vec![(dec!(10), Some(dec!(200)))]);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "under fifo an intraday short sale is measured against the day's cover"
#[tokio::test]
async fn under_fifo_an_intraday_short_sale_is_measured_against_the_day_s_cover() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFS", dec!(30)).await;
    let sale = trade(&db, account, security, dec!(-10), dec!(200), 5).await;
    let cover = trade(&db, account, security, dec!(10), dec!(250), 5).await;
    entered_in_order(&db, &[sale, cover]).await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(gain(&db, sale).await, Some(dec!(-500)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "average account figures unchanged after the method column exists"
#[tokio::test]
async fn average_account_figures_unchanged_after_the_method_column_exists() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "average").await;
    let method: String =
        sqlx::query_scalar("SELECT cost_basis_method::text FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(&*db)
            .await
            .unwrap();
    assert_eq!(method, "average");

    let before = disposal_count(&db).await;
    let (security, [_, _, sale]) = example_trades(&db, account, "AVGU").await;
    materialize(&db, account, Strategy::Forward, None).await;

    assert_eq!(disposal_count(&db).await, before, "no disposal is recorded");
    assert_eq!(gain(&db, sale).await, Some(dec!(392)));
    assert_eq!(
        avg_cost_on(&db, account, security, d(10)).await,
        Some(dec!(15.2))
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a linked fifo account's current row falls back to the open lots"
#[tokio::test]
async fn a_linked_fifo_account_s_current_row_falls_back_to_the_open_lots() {
    let db = fixture_db().await;
    let (average_account, average_security, _, _) = linked_example(&db, "average", "LFXa").await;
    let average_row = holding_id_on(&db, average_account, average_security, d(10)).await;
    assert_eq!(
        cost_basis_on(&db, average_account, average_security, d(10)).await,
        None
    );
    assert_eq!(
        fallback_cost(&db, average_row).await,
        Some(dec!(15.2)),
        "average: the pool, unchanged"
    );

    let (account, security, twenty, sale) = linked_example(&db, "fifo", "LFXf").await;
    let row = holding_id_on(&db, account, security, d(10)).await;
    assert_eq!(
        cost_basis_on(&db, account, security, d(10)).await,
        None,
        "the provider gives no cost"
    );
    assert!((fallback_cost(&db, row).await.unwrap() - dec!(17.3333)).abs() <= dec!(0.0001));

    name_lot(&db, sale, twenty).await;
    materialize(&db, account, Strategy::Reverse, None).await;
    assert_eq!(fallback_cost(&db, row).await, Some(dec!(12)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a fifo row the lots cannot describe is unknown, not the pooled average"
#[tokio::test]
async fn a_fifo_row_the_lots_cannot_describe_is_unknown_not_the_pooled_average() {
    let db = fixture_db().await;
    let (account, security, _, _) = linked_example(&db, "fifo", "LFXu").await;
    let current = holding_id_on(&db, account, security, d(10)).await;
    let earlier = holding_id_on(&db, account, security, d(9)).await;
    sqlx::query("UPDATE holdings SET cost_basis = NULL WHERE id = $1")
        .bind(earlier)
        .execute(&*db)
        .await
        .unwrap();
    assert_eq!(
        fallback_cost(&db, earlier).await,
        None,
        "an earlier row: the lots are today's"
    );

    let (lot, qty) = first_open_derived_lot(&db, account).await;
    sqlx::query("UPDATE holding_lots SET qty = $2 WHERE id = $1")
        .bind(lot)
        .bind(qty - dec!(1))
        .execute(&*db)
        .await
        .unwrap();
    assert_eq!(
        fallback_cost(&db, current).await,
        None,
        "lots out of partition"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sold-off transfer-in no longer blanks a fifo fallback"
#[tokio::test]
async fn a_sold_off_transfer_in_no_longer_blanks_a_fifo_fallback() {
    let db = fixture_db().await;
    let mut figures = Vec::new();
    for (method, ticker) in [("average", "LFTa"), ("fifo", "LFTf")] {
        let account = setup_account(&db, "Lots", "USD", method).await;
        let provider = link_account(&db, account).await;
        let security = priced(&db, ticker, dec!(30)).await;
        transfer(&db, account, security, dec!(10), dec!(30), 2).await;
        trade(&db, account, security, dec!(10), dec!(12), 3).await;
        trade(&db, account, security, dec!(-10), dec!(30), 5).await;
        provider_holding(&db, account, provider, security, dec!(10), None).await;
        materialize(&db, account, Strategy::Reverse, None).await;
        figures.push(fallback_cost(&db, holding_id_on(&db, account, security, d(10)).await).await);
    }

    assert_eq!(figures, vec![None, Some(dec!(12))]);
}

/// Sure: test/models/holding_lot_disposal_test.rb: "an open transfer-in lot with no cost leaves the fifo fallback unknown"
#[tokio::test]
async fn an_open_transfer_in_lot_with_no_cost_leaves_the_fifo_fallback_unknown() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let provider = link_account(&db, account).await;
    let security = priced(&db, "LFU", dec!(30)).await;
    transfer(&db, account, security, dec!(10), dec!(30), 2).await;
    trade(&db, account, security, dec!(10), dec!(12), 3).await;
    provider_holding(&db, account, provider, security, dec!(20), None).await;
    materialize(&db, account, Strategy::Reverse, None).await;

    assert_eq!(
        fallback_cost(&db, holding_id_on(&db, account, security, d(10)).await).await,
        None
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "units held before the first trade stay out of the fifo fallback, as they stay out of the book"
#[tokio::test]
async fn units_held_before_the_first_trade_stay_out_of_the_fifo_fallback_as_they_stay_out_of_the_book()
 {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db, 5).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    let opening: Vec<Decimal> = sqlx::query_scalar(
        "SELECT qty FROM holding_lots WHERE account_id = $1 AND source_entry_id IS NULL",
    )
    .bind(fixture.account)
    .fetch_all(&*db)
    .await
    .unwrap();
    assert_eq!(opening.len(), 1);
    assert!(opening[0] > Decimal::ZERO, "1 of the 5 is still open");

    let current = holding_id_on(&db, fixture.account, fixture.security, d(10)).await;
    assert_eq!(fallback_cost(&db, current).await, Some(dec!(150)));
    assert_eq!(
        cost_basis_on(&db, fixture.account, fixture.security, d(9)).await,
        Some(dec!(150))
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a clamped fifo position stays unknown"
#[tokio::test]
async fn a_clamped_fifo_position_stays_unknown() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let provider = link_account(&db, account).await;
    let security = priced(&db, "LFK", dec!(30)).await;
    trade(&db, account, security, dec!(5), dec!(100), 2).await;
    trade(&db, account, security, dec!(5), dec!(150), 3).await;
    provider_holding(&db, account, provider, security, dec!(3), None).await;
    materialize(&db, account, Strategy::Reverse, None).await;

    let clamped: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM holding_lots WHERE account_id = $1 AND clamped)",
    )
    .bind(account)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert!(clamped);
    assert_eq!(
        fallback_cost(&db, holding_id_on(&db, account, security, d(10)).await).await,
        None
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "realized gain reads the persisted consumption, not the post-sale snapshot"
#[tokio::test]
async fn realized_gain_reads_the_persisted_consumption_not_the_post_sale_snapshot() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let (security, [_, _, sale]) = example_trades(&db, account, "FIFP").await;
    materialize(&db, account, Strategy::Forward, None).await;
    let snapshot_basis = avg_cost_on(&db, account, security, d(6)).await.unwrap() * dec!(40);

    assert!(
        (dec!(1000) - snapshot_basis - dec!(306.67)).abs() <= dec!(0.01),
        "the snapshot holds what remains"
    );
    assert_eq!(gain(&db, sale).await, Some(dec!(520)));
}

/// Sure: test/models/holding_lot_disposal_test.rb: "foreign-currency lot: basis at acquisition-date rate, proceeds at sale-date rate"
#[tokio::test]
async fn foreign_currency_lot_basis_at_acquisition_date_rate_proceeds_at_sale_date_rate() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFE2", dec!(30)).await;
    rate(&db, "EUR", "USD", d(2), dec!(1.5)).await;
    rate(&db, "EUR", "USD", d(6), dec!(2)).await;
    trade_in(
        &db,
        account,
        security,
        dec!(10),
        dec!(100),
        d(2),
        "EUR",
        dec!(0),
    )
    .await;
    let sale = trade_in(
        &db,
        account,
        security,
        dec!(-10),
        dec!(130),
        d(6),
        "EUR",
        dec!(0),
    )
    .await;
    materialize(&db, account, Strategy::Forward, None).await;

    let disposal = disposals_of(&db, sale).await;
    let (_, qty, unit_cost) = disposal[0];
    assert_eq!(
        qty * unit_cost.unwrap(),
        dec!(1500),
        "the basis at the acquisition-date rate"
    );
    assert_eq!(
        gain(&db, sale).await,
        Some(dec!(2600) - dec!(1500)),
        "not 2600 - 2000"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "missing sale-date rate still reports :missing_exchange_rate"
#[tokio::test]
async fn missing_sale_date_rate_still_reports_missing_exchange_rate() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let security = priced(&db, "FIFM", dec!(30)).await;
    rate(&db, "EUR", "USD", d(2), dec!(1.5)).await;
    trade_in(
        &db,
        account,
        security,
        dec!(10),
        dec!(100),
        d(2),
        "EUR",
        dec!(0),
    )
    .await;
    let sale = trade_in(
        &db,
        account,
        security,
        dec!(-10),
        dec!(130),
        d(6),
        "EUR",
        dec!(0),
    )
    .await;
    materialize(&db, account, Strategy::Forward, None).await;
    assert!(
        !disposals_of(&db, sale).await.is_empty(),
        "the lot side is known"
    );

    assert_eq!(gain(&db, sale).await, None);
    assert!(
        TradeRecord::find(&db, sale)
            .await
            .unwrap()
            .realized_gain_unconvertible(&db)
            .await
            .unwrap()
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a sale that consumes the opening lot has an unknown basis"
#[tokio::test]
async fn a_sale_that_consumes_the_opening_lot_has_an_unknown_basis() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db, 2).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(gain(&db, fixture.sale).await, None);
    let mut disposals: Vec<(Option<Uuid>, Decimal)> = sqlx::query_as(
        "SELECT lot_source_entry_id, qty FROM holding_lot_disposals WHERE sale_entry_id = $1",
    )
    .bind(fixture.sale)
    .fetch_all(&*db)
    .await
    .unwrap();
    disposals.sort_by_key(|(lot, _)| lot.map(|id| id.to_string()).unwrap_or_default());
    assert_eq!(
        disposals,
        vec![(None, dec!(2)), (Some(fixture.first), dec!(2))]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "a materialization scoped to one security restates only that security's disposals"
#[tokio::test]
async fn a_materialization_scoped_to_one_security_restates_only_that_security_s_disposals() {
    let db = fixture_db().await;
    let account = setup_account(&db, "Lots", "USD", "fifo").await;
    let kept = priced(&db, "FIFK", dec!(30)).await;
    let restated = priced(&db, "FIFS", dec!(30)).await;
    trade(&db, account, kept, dec!(10), dec!(12), 2).await;
    trade(&db, account, restated, dec!(10), dec!(12), 2).await;
    let kept_sale = trade(&db, account, kept, dec!(-4), dec!(25), 5).await;
    let restated_sale = trade(&db, account, restated, dec!(-4), dec!(25), 5).await;
    materialize(&db, account, Strategy::Forward, None).await;
    let kept_ids = disposal_ids(&db, kept_sale).await;

    set_trade_qty(&db, restated_sale, dec!(-6)).await;
    materialize(&db, account, Strategy::Forward, Some(&[restated])).await;

    assert_eq!(disposal_ids(&db, kept_sale).await, kept_ids);
    assert_eq!(
        disposals_of(&db, restated_sale)
            .await
            .iter()
            .map(|(_, qty, _)| *qty)
            .collect::<Vec<_>>(),
        vec![dec!(6)]
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "unlink, forward sync, then read: lots out of partition leave a fifo gain unknown"
#[tokio::test]
async fn unlink_forward_sync_then_read_lots_out_of_partition_leave_a_fifo_gain_unknown() {
    let db = fixture_db().await;
    // 6 units before the trades: the sale takes 4 of them, and 2 stay open.
    let fixture = build_reverse_fixture(&db, 6).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    assert_eq!(gain(&db, fixture.sale).await, None);
    destroy_provider(&db, fixture.provider).await;
    materialize(&db, fixture.account, Strategy::Forward, None).await;

    assert_eq!(
        qty_on(&db, fixture.account, fixture.security, d(10)).await,
        dec!(16)
    );
    assert_eq!(
        lot_qty_sum(&db, fixture.security).await,
        dec!(18),
        "the retained opening lot's 2"
    );
    assert_eq!(
        disposal_cost_of(&db, fixture.sale).await,
        dec!(400),
        "the forward run's record"
    );
    assert_eq!(
        gain(&db, fixture.sale).await,
        None,
        "not the snapshot's $650, which is not what the sale consumed"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "lots in partition are read"
#[tokio::test]
async fn lots_in_partition_are_read() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db, 0).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;

    assert_eq!(lot_qty_sum(&db, fixture.security).await, dec!(16));
    assert_eq!(
        avg_cost_on(&db, fixture.account, fixture.security, d(5))
            .await
            .unwrap()
            * dec!(4),
        dec!(650)
    );
    assert_eq!(
        gain(&db, fixture.sale).await,
        Some(dec!(4) * dec!(300) - dec!(400)),
        "the lot record, not the snapshot's $650"
    );
}

/// Sure: test/models/holding_lot_disposal_test.rb: "lots short of the holding leave a fifo gain unknown"
#[tokio::test]
async fn lots_short_of_the_holding_leave_a_fifo_gain_unknown() {
    let db = fixture_db().await;
    let fixture = build_reverse_fixture(&db, 0).await;
    materialize(&db, fixture.account, Strategy::Reverse, None).await;
    let lot = first_lot_with_at_least(&db, fixture.security, dec!(2)).await;
    sqlx::query("UPDATE holding_lots SET qty = qty - 2 WHERE id = $1")
        .bind(lot)
        .execute(&*db)
        .await
        .unwrap();

    assert_eq!(
        lot_qty_sum(&db, fixture.security).await,
        dec!(14),
        "2 short of the holding's 16"
    );
    assert_eq!(
        gain(&db, fixture.sale).await,
        None,
        "neither the lot record's $400 nor the snapshot's $650"
    );
}
