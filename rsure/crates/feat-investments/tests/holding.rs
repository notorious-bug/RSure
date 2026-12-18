//! Port of test/models/holding_test.rb, first part: weights, the average-cost fallback from trades,
//! its currency rules, and the remembered answers. Each test keeps Sure's setup, values and
//! assertions, in Sure's order.

mod common;
mod holding_support;

use common::*;
use feat_investments::holding::Holding;
use holding_support::*;
use kernel::money::Money;
use rust_decimal_macros::dec;

/// Sure: test/models/holding_test.rb: "calculates portfolio weight"
#[tokio::test]
async fn calculates_portfolio_weight() {
    let s = setup().await;
    let expected_amzn_weight = dec!(3240.0) / dec!(20000) * dec!(100);
    let expected_nvda_weight = dec!(3720.0) / dec!(20000) * dec!(100);

    assert_within(
        s.amzn.weight(&s.db).await.unwrap(),
        expected_amzn_weight,
        dec!(0.001),
    );
    assert_within(
        s.nvda.weight(&s.db).await.unwrap(),
        expected_nvda_weight,
        dec!(0.001),
    );
}

/// Sure: test/models/holding_test.rb: "calculates portfolio weight after converting foreign-currency holdings"
#[tokio::test]
async fn calculates_portfolio_weight_after_converting_foreign_currency_holdings() {
    let s = setup().await;
    create_rate(&s.db, "EUR", "USD", today(), dec!(1.5)).await;

    let foreign_security = create_ticker(&s.db, "ASML", "ASML").await;
    let foreign_holding = Holding::find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                foreign_security,
                today(),
                dec!(1),
                dec!(100),
                dec!(100),
                "EUR",
            ),
        )
        .await,
    )
    .await
    .unwrap();

    assert_within(
        foreign_holding.weight(&s.db).await.unwrap(),
        dec!(0.75),
        dec!(0.001),
    );
}

/// Sure: test/models/holding_test.rb: "weight does not exceed 100 percent when account cash is negative"
#[tokio::test]
async fn weight_does_not_exceed_100_percent_when_account_cash_is_negative() {
    let s = setup().await;
    // A missing deposit leaves the account's cash negative, so its
    // balance is below the holdings value. Weights must still stay at or below 100%.
    set_account_balances(
        &s.db,
        s.account,
        dec!(3000),
        dec!(3000) - (dec!(3240) + dec!(3720)),
    )
    .await;

    assert_within(
        s.amzn.weight(&s.db).await.unwrap(),
        dec!(3240) / (dec!(3240) + dec!(3720)) * dec!(100),
        dec!(0.001),
    );
    assert_within(
        s.nvda.weight(&s.db).await.unwrap(),
        dec!(3720) / (dec!(3240) + dec!(3720)) * dec!(100),
        dec!(0.001),
    );
}

/// Sure: test/models/holding_test.rb: "weight sums the account holdings once per account instance"
#[tokio::test]
#[ignore = "PENDING: Account#current_holdings_total is memoised on the Account instance; the Rust weight reads the account's holdings on each call, so the per-instance query count has no equivalent"]
async fn weight_sums_the_account_holdings_once_per_account_instance() {
    todo!("PENDING: needs an Account instance memo for current_holdings_total")
}

/// Sure: test/models/holding_test.rb: "weight sees holdings added before an account reload"
#[tokio::test]
async fn weight_sees_holdings_added_before_an_account_reload() {
    let s = setup().await;
    set_account_balances(&s.db, s.account, dec!(0), dec!(0)).await;
    assert_within(
        s.amzn.weight(&s.db).await.unwrap(),
        dec!(3240.0) / (dec!(3240) + dec!(3720)) * dec!(100),
        dec!(0.001),
    );

    let w1 = create_ticker(&s.db, "W1", "W1").await;
    insert_holding(
        &s.db,
        &HoldingSpec::new(
            s.account,
            w1,
            today(),
            dec!(1),
            dec!(3040),
            dec!(3040),
            "USD",
        ),
    )
    .await;
    // `@amzn.account.reload`: the weight reads the account afresh.

    assert_within(
        s.amzn.weight(&s.db).await.unwrap(),
        dec!(3240.0) / dec!(10000) * dec!(100),
        dec!(0.001),
    );
}

/// Sure: test/models/holding_test.rb: "weight of a holding outside the current holdings does not exceed 100 percent"
#[tokio::test]
async fn weight_of_a_holding_outside_the_current_holdings_does_not_exceed_100_percent() {
    let s = setup().await;
    create_rate(&s.db, "EUR", "USD", today(), dec!(1.5)).await;
    let security = create_ticker(&s.db, "ASML", "ASML").await;
    let eur = Holding::find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                dec!(1),
                dec!(10000),
                dec!(10000),
                "EUR",
            ),
        )
        .await,
    )
    .await
    .unwrap();
    set_account_balances(&s.db, s.account, dec!(50), dec!(50) - dec!(6960)).await;

    assert_within(eur.weight(&s.db).await.unwrap(), dec!(100), dec!(0.001));
}

/// Sure: test/models/holding_test.rb: "a holding with no exchange rate does not shrink the other holdings' weights"
#[tokio::test]
async fn a_holding_with_no_exchange_rate_does_not_shrink_the_other_holdings_weights() {
    let s = setup().await;
    // Only a provider snapshot lists holdings in other currencies.
    let provider = plaid_provider_link(&s.db, s.account).await;
    sqlx::query("UPDATE holdings SET account_provider_id = $2 WHERE account_id = $1")
        .bind(s.account)
        .bind(provider)
        .execute(&*s.db)
        .await
        .unwrap();
    let toyota = create_ticker(&s.db, "7203", "Toyota").await;
    insert_holding(
        &s.db,
        &HoldingSpec {
            account_provider: Some(provider),
            ..HoldingSpec::new(
                s.account,
                toyota,
                today(),
                dec!(1),
                dec!(1000000),
                dec!(1000000),
                "JPY",
            )
        },
    )
    .await;
    set_account_balances(&s.db, s.account, dec!(7000), dec!(40)).await;

    assert_within(
        s.amzn.weight(&s.db).await.unwrap(),
        dec!(3240.0) / dec!(7000) * dec!(100),
        dec!(0.001),
    );
}

/// Sure: test/models/holding_test.rb: "calculates average cost basis"
#[tokio::test]
async fn calculates_average_cost_basis() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "216.00",
    )
    .await;

    trade(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        5,
        days_ago(1),
        "128.00",
    )
    .await;
    trade(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        30,
        today(),
        "124.00",
    )
    .await;

    // expected weighted averages (quantity-weighted)
    let amzn_total = dec!(10) * dec!(212.00) + dec!(15) * dec!(216.00);
    let amzn_qty = dec!(10) + dec!(15);
    let expected_amzn = amzn_total / amzn_qty;

    let nvda_total = dec!(5) * dec!(128.00) + dec!(30) * dec!(124.00);
    let nvda_qty = dec!(5) + dec!(30);
    let expected_nvda = nvda_total / nvda_qty;

    // At the four places `cost_basis` is stored at, as the calculators store it
    assert_eq!(
        Some(Money::new(kernel::money::round(expected_amzn, 4), "USD")),
        s.amzn.avg_cost(&s.db).await.unwrap()
    );
    assert_eq!(
        Some(Money::new(kernel::money::round(expected_nvda, 4), "USD")),
        s.nvda.avg_cost(&s.db).await.unwrap()
    );
}

/// Sure: test/models/holding_test.rb: "calculates average cost basis from another currency"
#[tokio::test]
async fn calculates_average_cost_basis_from_another_currency() {
    let mut s = setup().await;
    // Sure stubs `ExchangeRate.find_or_fetch_rate` to 1 here; the rates are stored below, so the
    // Rust port has no fetch to stub.
    for date in [days_ago(1), today()] {
        create_rate(&s.db, "CAD", "USD", date, dec!(1)).await;
    }

    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "216.00",
        "CAD",
        "0",
    )
    .await;

    trade_in(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        5,
        days_ago(1),
        "128.00",
        "CAD",
        "0",
    )
    .await;
    trade_in(
        &s.db,
        s.account,
        s.nvda.row.security_id,
        30,
        today(),
        "124.00",
        "CAD",
        "0",
    )
    .await;

    // compute expected: sum(price * qty * rate) / sum(qty)
    let amzn_total_usd = dec!(10) * dec!(212.00) * dec!(1) + dec!(15) * dec!(216.00) * dec!(1);
    let amzn_qty = dec!(10) + dec!(15);
    let expected_amzn_usd = amzn_total_usd / amzn_qty;

    let nvda_total_usd = dec!(5) * dec!(128.00) * dec!(1) + dec!(30) * dec!(124.00) * dec!(1);
    let nvda_qty = dec!(5) + dec!(30);
    let expected_nvda_usd = nvda_total_usd / nvda_qty;

    let expected_amzn = Money::new(kernel::money::round(expected_amzn_usd, 4), "CAD")
        .exchange_to(&s.db, "USD", today(), None)
        .await
        .unwrap();
    let expected_nvda = Money::new(kernel::money::round(expected_nvda_usd, 4), "CAD")
        .exchange_to(&s.db, "USD", today(), None)
        .await
        .unwrap();
    assert_eq!(Some(expected_amzn), s.amzn.avg_cost(&s.db).await.unwrap());
    assert_eq!(Some(expected_nvda), s.nvda.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the average cost includes what the purchases cost in fees"
#[tokio::test]
async fn the_average_cost_includes_what_the_purchases_cost_in_fees() {
    let mut s = setup().await;
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "USD",
        "10",
    )
    .await;
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        today(),
        "216.00",
        "USD",
        "5",
    )
    .await;

    // (10 * 212 + 10 + 15 * 216 + 5) / 25 = 5,375 / 25
    assert_eq!(Some(usd("215")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a foreign purchase with no rate for its day makes the average cost unknown"
#[tokio::test]
async fn a_foreign_purchase_with_no_rate_for_its_day_makes_the_average_cost_unknown() {
    let mut s = setup().await;
    // The fallback's COALESCE(rate, 1) counted a foreign purchase at 1:1 when its
    // day had no rate, stating a cost that looks measured and is not.
    trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;

    assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "a foreign purchase whose stored rate cannot convert makes the average cost unknown"
#[tokio::test]
async fn a_foreign_purchase_whose_stored_rate_cannot_convert_makes_the_average_cost_unknown() {
    let mut s = setup().await;
    // `exchange_rates` no longer stores a 0, but a rate written to the trade's
    // `extra` directly still can, and the cost must not trust it either.
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_extra_json(&s.db, entry.entry_id, r#"{"exchange_rate": 0}"#).await;

    assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback converts a purchase at the rate it carries when the table has none"
#[tokio::test]
async fn the_fallback_converts_a_purchase_at_the_rate_it_carries_when_the_table_has_none() {
    let mut s = setup().await;
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_exchange_rate(&s.db, entry.entry_id, dec!(1.25)).await;

    // 10 * 212 CAD at the trade's own 1.25 = 2,650 USD for 10 units
    assert_eq!(Some(usd("265")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback converts a purchase at a rate it carries as a string"
#[tokio::test]
async fn the_fallback_converts_a_purchase_at_a_rate_it_carries_as_a_string() {
    // Trade#exchange_rate= stores a number, but a rate written to `extra` directly stays a string,
    // and Trade and Money#exchange_to both accept it.
    let mut s = setup().await;
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_extra_json(&s.db, entry.entry_id, r#"{"exchange_rate": "1.25"}"#).await;

    let extra: serde_json::Value = sqlx::query_scalar(
        "SELECT t.extra FROM trades t JOIN entries e ON e.entryable_id = t.id WHERE e.id = $1",
    )
    .bind(entry.entry_id)
    .fetch_one(&*s.db)
    .await
    .unwrap();
    assert_eq!(
        Ok(()),
        feat_investments::trade::validate_exchange_rate(&extra)
    );
    assert_eq!(Some(usd("265")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback carries a foreign-currency holding's cost in its own currency"
#[tokio::test]
async fn the_fallback_carries_a_foreign_currency_holding_s_cost_in_its_own_currency() {
    let s = setup().await;
    // Holding#avg_cost is Money in the holding's own currency, which a provider
    // can set to something other than the account's, so the replay converts the
    // trades into that currency rather than the account's.
    let security = create_priced_security(&s.db, "ASML", &[(today(), dec!(120))]).await;
    create_rate(&s.db, "EUR", "USD", days_ago(1), dec!(1.5)).await;
    trade_in(
        &s.db,
        s.account,
        security,
        10,
        days_ago(1),
        "100",
        "EUR",
        "0",
    )
    .await;
    let mut holding = Holding::find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                dec!(10),
                dec!(120),
                dec!(1200),
                "EUR",
            ),
        )
        .await,
    )
    .await
    .unwrap();

    assert_eq!(
        Some(money("100", "EUR")),
        holding.avg_cost(&s.db).await.unwrap()
    );
}

/// Sure: test/models/holding_test.rb: "the fallback converts a trade in the account's currency into the holding's"
#[tokio::test]
async fn the_fallback_converts_a_trade_in_the_account_s_currency_into_the_holding_s() {
    let s = setup().await;
    let security = create_priced_security(&s.db, "ASML", &[(today(), dec!(120))]).await;
    create_rate(&s.db, "USD", "EUR", days_ago(1), dec!(0.5)).await;
    trade(&s.db, s.account, security, 10, days_ago(1), "150").await;
    let mut holding = Holding::find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                dec!(10),
                dec!(120),
                dec!(1200),
                "EUR",
            ),
        )
        .await,
    )
    .await
    .unwrap();

    assert_eq!(
        Some(money("75", "EUR")),
        holding.avg_cost(&s.db).await.unwrap()
    );
}

/// Sure: test/models/holding_test.rb: "the fallback does not apply a trade's own rate to a holding in another currency"
#[tokio::test]
async fn the_fallback_does_not_apply_a_trade_s_own_rate_to_a_holding_in_another_currency() {
    let s = setup().await;
    // A rate a trade carries converts into the account's currency (IBKR's
    // fx_rate_to_base), so it says nothing about a holding in another one.
    let security = create_priced_security(&s.db, "ASML", &[(today(), dec!(120))]).await;
    let entry = trade_in(
        &s.db,
        s.account,
        security,
        10,
        days_ago(1),
        "100",
        "GBP",
        "0",
    )
    .await;
    set_trade_exchange_rate(&s.db, entry.entry_id, dec!(1.25)).await;
    let mut holding = Holding::find(
        &s.db,
        insert_holding(
            &s.db,
            &HoldingSpec::new(
                s.account,
                security,
                today(),
                dec!(10),
                dec!(120),
                dec!(1200),
                "EUR",
            ),
        )
        .await,
    )
    .await
    .unwrap();

    assert_eq!(None, holding.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback ignores a rate string that is not a plain decimal"
#[tokio::test]
async fn the_fallback_ignores_a_rate_string_that_is_not_a_plain_decimal() {
    let mut s = setup().await;
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;

    for rate in ["n/a", "1e999999"] {
        set_trade_extra_json(
            &s.db,
            entry.entry_id,
            &format!(r#"{{"exchange_rate": "{rate}"}}"#),
        )
        .await;

        // A fresh instance each time: the holding remembers its replayed cost.
        s.amzn.reload(&s.db).await.unwrap();
        assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap(), "{rate}");
    }
}

/// Sure: test/models/holding_test.rb: "the fallback ignores a numeric rate too large to convert"
#[tokio::test]
async fn the_fallback_ignores_a_numeric_rate_too_large_to_convert() {
    let mut s = setup().await;
    // Trade#exchange_rate= only stores a finite Float, but a number written to
    // `extra` directly can be as long as numeric allows, and multiplying it by the
    // price would overflow numeric and fail the query. Past the 20 integer digits
    // a rate string may have, it is not used either.
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;

    for rate in [
        format!("1{}", "0".repeat(131071)),
        "1".to_string() + &"0".repeat(20),
    ] {
        set_trade_extra_json(
            &s.db,
            entry.entry_id,
            &format!(r#"{{"exchange_rate": {rate}}}"#),
        )
        .await;

        s.amzn.reload(&s.db).await.unwrap();
        assert_eq!(
            None,
            s.amzn.avg_cost(&s.db).await.unwrap(),
            "{}",
            rate.len()
        );
    }
}

/// Sure: test/models/holding_test.rb: "the fallback converts at a small numeric rate with many decimal places"
#[tokio::test]
async fn the_fallback_converts_at_a_small_numeric_rate_with_many_decimal_places() {
    let mut s = setup().await;
    // The bound is on size, not on the string format: a small Float rate is stored
    // with more than the 20 decimal places a rate string may have, and still counts.
    let entry = trade_in(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
        "CAD",
        "0",
    )
    .await;
    set_trade_extra_json(
        &s.db,
        entry.entry_id,
        r#"{"exchange_rate": 1.2345678901234567e-05}"#,
    )
    .await;

    // 212 CAD at 0.000012345678901234567 is 0.00261728..., 0.0026 at cost_basis's scale
    assert_eq!(Some(usd("0.0026")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the fallback reads the trades and the splits in one query each"
#[tokio::test]
async fn the_fallback_reads_the_trades_and_the_splits_in_one_query_each() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
    )
    .await;

    let (avg, queries) = queries(s.amzn.avg_cost(&s.db)).await;
    avg.unwrap();

    assert_eq!(1, trade_queries(&queries));
    assert_eq!(1, split_queries(&queries));
}

/// Sure: test/models/holding_test.rb: "the fallback replays the trades once per holding instance"
#[tokio::test]
async fn the_fallback_replays_the_trades_once_per_holding_instance() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(1),
        "212.00",
    )
    .await;

    let (_, queries) = queries(async {
        for _ in 0..4 {
            s.amzn.avg_cost(&s.db).await.unwrap();
        }
    })
    .await;

    assert_eq!(1, trade_queries(&queries));
    assert_eq!(1, split_queries(&queries));
}

/// Sure: test/models/holding_test.rb: "the fallback remembers an unknown cost too"
#[tokio::test]
async fn the_fallback_remembers_an_unknown_cost_too() {
    let mut s = setup().await;
    let transfer_in = trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        15,
        days_ago(1),
        "212.00",
    )
    .await;
    set_trade_label(&s.db, transfer_in.entry_id, "Transfer").await;

    let (_, queries) = queries(async {
        for _ in 0..3 {
            assert_eq!(None, s.amzn.avg_cost(&s.db).await.unwrap());
        }
    })
    .await;

    assert_eq!(1, trade_queries(&queries));
}

/// Sure: test/models/holding_test.rb: "reload forgets the remembered fallback, so a later trade counts"
#[tokio::test]
async fn reload_forgets_the_remembered_fallback_so_a_later_trade_counts() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(3),
        "100",
    )
    .await;
    assert_eq!(Some(usd("100")), s.amzn.avg_cost(&s.db).await.unwrap());

    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        5,
        days_ago(2),
        "250",
    )
    .await;

    // 10 at 100 plus 5 at 250: 2,250 for 15 units
    s.amzn.reload(&s.db).await.unwrap();
    assert_eq!(Some(usd("150")), s.amzn.avg_cost(&s.db).await.unwrap());
}

/// Sure: test/models/holding_test.rb: "the remembered fallback never answers for a sale's earlier cut-off"
#[tokio::test]
async fn the_remembered_fallback_never_answers_for_a_sale_s_earlier_cut_off() {
    let mut s = setup().await;
    trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        10,
        days_ago(3),
        "100",
    )
    .await;
    let second_buy = trade(
        &s.db,
        s.account,
        s.amzn.row.security_id,
        5,
        days_ago(2),
        "250",
    )
    .await;

    assert_eq!(Some(usd("150")), s.amzn.avg_cost(&s.db).await.unwrap());
    assert_eq!(
        Some(usd("100")),
        s.amzn
            .avg_cost_before(&s.db, second_buy.entry_id)
            .await
            .unwrap()
    );

    let mut fresh = find(&s.db, s.amzn.row.id).await;
    assert_eq!(
        Some(usd("100")),
        fresh
            .avg_cost_before(&s.db, second_buy.entry_id)
            .await
            .unwrap()
    );
    assert_eq!(Some(usd("150")), fresh.avg_cost(&s.db).await.unwrap());
}
