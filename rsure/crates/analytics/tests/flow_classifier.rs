//! Port of Sure's `test/models/portfolio/flow_classifier_test.rb`: one test per rule of the
//! classifier's contract. The Ruby file lives in `test/models/portfolio/` and is the classifier's own
//! suite; `investment_statement_test.rb` is left for the investment tasks.
//!
//! Tests that rely on `Transfer.create!`, `confirm!` or `auto_match_transfers!` write the rows those
//! methods write (status and both legs); the model callbacks are not ported.

mod support;

#[path = "support/portfolio.rs"]
mod portfolio_data;
#[path = "support/portfolio_flow.rs"]
mod portfolio_flow;

use std::collections::{HashMap, HashSet};

use analytics::portfolio::flow_classifier::{FlowClass, FlowClassifier, LABEL_RULES, LabelRule};
use portfolio_data::TradeSpec;
use portfolio_flow::{ExtraShape, labelled_transaction as labelled, linked_transfer};
use serde_json::json;
use support::*;
use uuid::Uuid;

use FlowClass::*;

/// `Transaction::ACTIVITY_LABELS`, the list the rule table must cover.
const SURE_ACTIVITY_LABELS: [&str; 13] = [
    "Buy",
    "Sell",
    "Sweep In",
    "Sweep Out",
    "Dividend",
    "Reinvestment",
    "Interest",
    "Fee",
    "Transfer",
    "Contribution",
    "Withdrawal",
    "Exchange",
    "Other",
];

struct Fixture {
    w: World,
    brokerage: Uuid,
    ira: Uuid,
    checking: Uuid,
}

async fn fixture() -> Fixture {
    let w = world().await;
    let brokerage = w.account("Brokerage", "Investment", "USD", 1000).await;
    let ira = w.account("IRA", "Investment", "USD", 1000).await;
    let checking = w.account("Checking", "Depository", "USD", 5000).await;
    Fixture {
        w,
        brokerage,
        ira,
        checking,
    }
}

impl Fixture {
    fn family_scope(&self) -> FlowClassifier {
        FlowClassifier::new([self.brokerage, self.ira])
    }
    fn brokerage_scope(&self) -> FlowClassifier {
        FlowClassifier::new([self.brokerage])
    }
}

/// `classifier.classify(entry)`.
async fn ruby(classifier: &FlowClassifier, w: &World, entry: Uuid) -> Option<FlowClass> {
    classifier.classify(w, entry).await.unwrap()
}

/// `classifier.classify_ids([entry])[entry]`.
async fn sql(classifier: &FlowClassifier, w: &World, entry: Uuid) -> Option<FlowClass> {
    classifier
        .classify_ids(w, &[entry])
        .await
        .unwrap()
        .get(&entry)
        .copied()
        .flatten()
}

/// `classifier.classify_ids(ids)`.
async fn sql_all(
    classifier: &FlowClassifier,
    w: &World,
    ids: &[Uuid],
) -> HashMap<Uuid, Option<FlowClass>> {
    classifier.classify_ids(w, ids).await.unwrap()
}

/// The `{ id => class }` hash the Ruby tests compare against.
fn expected(pairs: &[(Uuid, FlowClass)]) -> HashMap<Uuid, Option<FlowClass>> {
    pairs
        .iter()
        .map(|(id, class)| (*id, Some(*class)))
        .collect()
}

#[tokio::test]
async fn a_dividend_income_trade_is_income() {
    let f = fixture().await;
    let security = f.w.security().await;
    let entry =
        portfolio_flow::income_trade(&f.w, f.brokerage, "Dividend", dec("50"), security, today())
            .await;

    assert_eq!(ruby(&f.family_scope(), &f.w, entry).await, Some(Income));
    assert_eq!(ruby(&f.brokerage_scope(), &f.w, entry).await, Some(Income));
}

#[tokio::test]
async fn a_dividend_transaction_carrying_the_security_id_in_extra_is_income() {
    let f = fixture().await;
    let security = f.w.security().await;
    let flat = portfolio_flow::income_transaction(
        &f.w,
        f.brokerage,
        "Dividend",
        "12.5",
        security,
        ExtraShape::Flat,
    )
    .await;
    let nested = portfolio_flow::income_transaction(
        &f.w,
        f.brokerage,
        "Dividend",
        "7",
        security,
        ExtraShape::Nested,
    )
    .await;
    let bare = portfolio_flow::income_transaction(
        &f.w,
        f.brokerage,
        "Dividend",
        "3",
        security,
        ExtraShape::None,
    )
    .await;

    let scope = f.family_scope();
    for entry in [flat, nested, bare] {
        assert_eq!(ruby(&scope, &f.w, entry).await, Some(Income));
    }
}

#[tokio::test]
async fn a_plaid_shaped_zero_amount_dividend_trade_is_income() {
    let f = fixture().await;
    let security = f.w.security().await;
    let entry = portfolio_flow::plaid_dividend_trade(&f.w, f.brokerage, security, "100").await;

    // The cash is invisible (amount 0) but the entry is still income, not a deposit.
    assert_eq!(ruby(&f.family_scope(), &f.w, entry).await, Some(Income));
}

#[tokio::test]
async fn interest_is_income_whether_stored_as_a_trade_or_a_transaction() {
    let f = fixture().await;
    let security = f.w.security().await;
    let trade =
        portfolio_flow::income_trade(&f.w, f.brokerage, "Interest", dec("4"), security, today())
            .await;
    let transaction = portfolio_flow::income_transaction(
        &f.w,
        f.brokerage,
        "Interest",
        "4",
        security,
        ExtraShape::None,
    )
    .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, trade).await, Some(Income));
    assert_eq!(ruby(&scope, &f.w, transaction).await, Some(Income));
}

#[tokio::test]
async fn a_fee_label_is_a_fee_whether_stored_as_a_trade_or_a_transaction() {
    let f = fixture().await;
    let trade =
        f.w.trade(
            TradeSpec::new(f.brokerage, f.w.security().await, "0", "0")
                .fee("0")
                .label("Fee"),
        )
        .await;
    f.w.set_entry_amount(trade, "9.95").await;
    let transaction = labelled(&f.w, f.brokerage, Some("Fee"), "1.5", "standard", json!({})).await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, trade).await, Some(Fee));
    assert_eq!(ruby(&scope, &f.w, transaction).await, Some(Fee));
}

// Income and fee are decided by the label alone; the amount keeps its sign, so a caller summing
// signed amounts per class nets a reversal correctly.
#[tokio::test]
async fn income_and_fee_are_decided_by_label_not_by_the_sign_of_the_amount() {
    let f = fixture().await;
    let security = f.w.security().await;
    let interest_charge = labelled(
        &f.w,
        f.brokerage,
        Some("Interest"),
        "7.5",
        "standard",
        json!({}),
    )
    .await;
    let fee_rebate = labelled(&f.w, f.brokerage, Some("Fee"), "-2", "standard", json!({})).await;
    let interest_trade_charge =
        portfolio_flow::income_trade(&f.w, f.brokerage, "Interest", dec("4"), security, today())
            .await;
    f.w.set_entry_amount(interest_trade_charge, "4").await;

    let scope = f.family_scope();
    let sql_classes = sql_all(
        &scope,
        &f.w,
        &[interest_charge, fee_rebate, interest_trade_charge],
    )
    .await;

    for entry in [interest_charge, interest_trade_charge] {
        assert_eq!(ruby(&scope, &f.w, entry).await, Some(Income));
        assert_eq!(sql_classes[&entry], Some(Income));
    }
    assert_eq!(ruby(&scope, &f.w, fee_rebate).await, Some(Fee));
    assert_eq!(sql_classes[&fee_rebate], Some(Fee));
}

#[tokio::test]
async fn the_fee_leg_of_a_linked_transfer_is_a_fee() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.checking, f.brokerage, "500", Some("2")).await;
    let fee_entry = transfer.fee_entries[0];

    let fee_transaction = f.w.transaction_of(fee_entry).await;
    let kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(fee_transaction)
        .fetch_one(&*f.w.db)
        .await
        .unwrap();
    assert_eq!(kind, "standard");
    let label: Option<String> =
        sqlx::query_scalar("SELECT investment_activity_label FROM transactions WHERE id = $1")
            .bind(fee_transaction)
            .fetch_one(&*f.w.db)
            .await
            .unwrap();
    assert_eq!(label, None);

    let scope = FlowClassifier::new([f.checking]);
    assert_eq!(ruby(&scope, &f.w, fee_entry).await, Some(Fee));
}

#[tokio::test]
async fn buy_sell_and_reinvestment_trades_are_internal() {
    let f = fixture().await;
    let security = f.w.security().await;
    let buy =
        f.w.trade(TradeSpec::new(f.brokerage, security, "10", "100"))
            .await;
    let sell =
        f.w.trade(TradeSpec::new(f.brokerage, security, "-4", "110"))
            .await;
    let reinvestment =
        f.w.trade(TradeSpec::new(f.brokerage, security, "1", "50").label("Reinvestment"))
            .await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, buy).await, Some(Internal));
    assert_eq!(ruby(&family, &f.w, sell).await, Some(Internal));
    // Reinvested dividends are only income when a separate Dividend entry records them.
    assert_eq!(ruby(&family, &f.w, reinvestment).await, Some(Internal));
    assert_eq!(ruby(&f.brokerage_scope(), &f.w, buy).await, Some(Internal));
}

#[tokio::test]
async fn sweep_in_sweep_out_and_exchange_are_internal_at_both_scopes() {
    let f = fixture().await;
    for label in ["Sweep In", "Sweep Out", "Exchange"] {
        let security = f.w.security().await;
        let trade =
            f.w.trade(TradeSpec::new(f.brokerage, security, "5", "1").label(label))
                .await;
        let transaction =
            labelled(&f.w, f.brokerage, Some(label), "-5", "standard", json!({})).await;

        assert_eq!(
            ruby(&f.family_scope(), &f.w, trade).await,
            Some(Internal),
            "{label} trade"
        );
        assert_eq!(
            ruby(&f.brokerage_scope(), &f.w, transaction).await,
            Some(Internal),
            "{label} transaction"
        );
    }
}

#[tokio::test]
async fn contribution_and_withdrawal_labels_are_external_in_the_direction_of_the_money() {
    let f = fixture().await;
    let deposit = labelled(
        &f.w,
        f.brokerage,
        Some("Contribution"),
        "-1000",
        "standard",
        json!({}),
    )
    .await;
    let withdrawal = labelled(
        &f.w,
        f.brokerage,
        Some("Withdrawal"),
        "250",
        "standard",
        json!({}),
    )
    .await;
    // Kraken's ledger writes these with kind funds_movement and no Transfer row; the label still decides.
    let kraken_deposit = labelled(
        &f.w,
        f.brokerage,
        Some("Contribution"),
        "-300",
        "funds_movement",
        json!({}),
    )
    .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, deposit).await, Some(ExternalInflow));
    assert_eq!(ruby(&scope, &f.w, withdrawal).await, Some(ExternalOutflow));
    assert_eq!(
        ruby(&scope, &f.w, kraken_deposit).await,
        Some(ExternalInflow)
    );
}

#[tokio::test]
async fn a_linked_transfer_is_internal_at_family_scope_and_external_at_account_scope() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;

    let outflow_kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transfer.outflow_transaction)
        .fetch_one(&*f.w.db)
        .await
        .unwrap();
    assert_eq!(outflow_kind, "funds_movement");

    assert_eq!(
        ruby(&f.family_scope(), &f.w, transfer.outflow_entry).await,
        Some(Internal)
    );
    assert_eq!(
        ruby(&f.family_scope(), &f.w, transfer.inflow_entry).await,
        Some(Internal)
    );
    assert_eq!(
        ruby(&f.brokerage_scope(), &f.w, transfer.outflow_entry).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        ruby(&FlowClassifier::new([f.ira]), &f.w, transfer.inflow_entry).await,
        Some(ExternalInflow)
    );
}

// A provider that labels both legs of a real transfer used to outrank the transfer itself, so money
// moved between two accounts inside the scope read as money leaving the portfolio and arriving from
// outside it, once on each leg.
#[tokio::test]
async fn a_contribution_or_withdrawal_label_does_not_outrank_a_linked_transfer_in_scope() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "100", None).await;
    f.w.set_transaction_label(transfer.outflow_entry, Some("Withdrawal"))
        .await;
    f.w.set_transaction_label(transfer.inflow_entry, Some("Contribution"))
        .await;
    let outflow = transfer.outflow_entry;
    let inflow = transfer.inflow_entry;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, outflow).await, Some(Internal));
    assert_eq!(ruby(&family, &f.w, inflow).await, Some(Internal));

    let by_sql = sql_all(&family, &f.w, &[outflow, inflow]).await;
    assert_eq!(by_sql[&outflow], Some(Internal));
    assert_eq!(by_sql[&inflow], Some(Internal));

    // The label still decides when the other leg is outside the scope.
    assert_eq!(
        ruby(&f.brokerage_scope(), &f.w, outflow).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        sql(&f.brokerage_scope(), &f.w, outflow).await,
        Some(ExternalOutflow)
    );
}

#[tokio::test]
async fn a_pending_transfer_suggestion_links_nothing_until_it_is_confirmed() {
    let f = fixture().await;
    let outflow = labelled(
        &f.w,
        f.brokerage,
        Some("Withdrawal"),
        "40",
        "standard",
        json!({}),
    )
    .await;
    let inflow = labelled(
        &f.w,
        f.ira,
        Some("Contribution"),
        "-40",
        "standard",
        json!({}),
    )
    .await;
    let outflow_txn = f.w.transaction_of(outflow).await;
    let inflow_txn = f.w.transaction_of(inflow).await;
    let transfer = f.w.transfer_row(inflow_txn, outflow_txn, "pending").await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, outflow).await, Some(ExternalOutflow));
    assert_eq!(ruby(&family, &f.w, inflow).await, Some(ExternalInflow));
    let by_sql = sql_all(&family, &f.w, &[outflow, inflow]).await;
    assert_eq!(by_sql[&outflow], Some(ExternalOutflow));
    assert_eq!(by_sql[&inflow], Some(ExternalInflow));

    f.w.confirm_transfer(transfer).await;

    assert_eq!(ruby(&family, &f.w, outflow).await, Some(Internal));
    assert_eq!(sql(&family, &f.w, outflow).await, Some(Internal));
}

// Transfer checks the signs only when it is saved. A leg whose amount changes sign afterwards can
// become another transfer's leg on the other side, and the transfers join would then match both.
// Each form takes the transfer on the side the leg's sign allows.
#[tokio::test]
async fn a_transaction_on_two_transfers_is_linked_on_the_side_its_sign_allows() {
    let f = fixture().await;
    let first = linked_transfer(&f.w, f.checking, f.brokerage, "100", None).await;
    let leg = first.inflow_entry;
    f.w.set_entry_amount(leg, "100").await;
    let ira_leg = labelled(&f.w, f.ira, None, "-100", "funds_movement", json!({})).await;
    f.w.transfer_row(
        f.w.transaction_of(ira_leg).await,
        f.w.transaction_of(leg).await,
        "confirmed",
    )
    .await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, leg).await, Some(Internal));
    assert_eq!(
        sql_all(&family, &f.w, &[leg]).await,
        expected(&[(leg, Internal)])
    );
    assert_eq!(
        joined_rows(&family, &f.w, leg).await,
        1,
        "one row per entry"
    );
}

// The sign only chooses between transfers. With no transfer on the side a flipped leg's sign allows,
// its own transfer still links it, in both forms.
#[tokio::test]
async fn a_transfer_leg_whose_sign_changed_keeps_its_link_when_it_has_no_other_transfer() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.ira, f.brokerage, "200", None).await;
    let inflow = transfer.inflow_entry;
    let outflow = transfer.outflow_entry;
    f.w.set_entry_amount(inflow, "200").await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, inflow).await, Some(Internal));
    assert_eq!(
        sql_all(&family, &f.w, &[inflow, outflow]).await,
        expected(&[(inflow, Internal), (outflow, Internal)])
    );

    f.w.set_entry_amount(outflow, "-200").await;

    assert_eq!(ruby(&family, &f.w, outflow).await, Some(Internal));
    assert_eq!(
        sql_all(&family, &f.w, &[inflow, outflow]).await,
        expected(&[(inflow, Internal), (outflow, Internal)])
    );
    // Each leg's counterpart still decides: from the brokerage alone, the IRA is outside.
    assert_eq!(
        ruby(&f.brokerage_scope(), &f.w, inflow).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        sql_all(&f.brokerage_scope(), &f.w, &[inflow]).await,
        expected(&[(inflow, ExternalOutflow)])
    );
}

// Rows written around Transfer's validations can put one transaction on several transfers. The other
// side is read only when the sign's side has no transfer, so extra transfers there do not multiply
// the entry's row, and a pending transfer on a side never hides a confirmed one there.
#[tokio::test]
async fn extra_transfers_written_around_the_validations_do_not_change_a_transactions_link() {
    let f = fixture().await;
    let first = linked_transfer(&f.w, f.checking, f.brokerage, "100", None).await;
    let leg = first.inflow_entry;
    let leg_txn = f.w.transaction_of(leg).await;
    let ira_leg = labelled(&f.w, f.ira, None, "-100", "funds_movement", json!({})).await;
    let savings = f.w.account("Savings", "Depository", "USD", 5000).await;
    let savings_leg = labelled(&f.w, savings, None, "-100", "funds_movement", json!({})).await;
    f.w.transfer_row(f.w.transaction_of(ira_leg).await, leg_txn, "confirmed")
        .await;
    f.w.transfer_row(f.w.transaction_of(savings_leg).await, leg_txn, "confirmed")
        .await;

    let family = f.family_scope();
    assert_eq!(
        joined_rows(&family, &f.w, leg).await,
        1,
        "one row per entry"
    );
    assert_eq!(ruby(&family, &f.w, leg).await, Some(ExternalInflow));
    assert_eq!(
        sql_all(&family, &f.w, &[leg]).await,
        expected(&[(leg, ExternalInflow)])
    );

    // The sign's side now holds a pending transfer next to the confirmed one.
    let pending_leg = labelled(&f.w, f.ira, None, "100", "funds_movement", json!({})).await;
    f.w.transfer_row(leg_txn, f.w.transaction_of(pending_leg).await, "pending")
        .await;
    // Written again after the pending one, so an unordered lookup meets the pending one first.
    sqlx::query(
        "WITH old AS (DELETE FROM transfers WHERE id = $1 RETURNING * ) \
         INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
         SELECT inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at FROM old",
    )
    .bind(first.transfer_id)
    .execute(&*f.w.db)
    .await
    .unwrap();

    assert_eq!(ruby(&family, &f.w, leg).await, Some(ExternalInflow));
    assert_eq!(
        sql_all(&family, &f.w, &[leg]).await,
        expected(&[(leg, ExternalInflow)])
    );
}

#[tokio::test]
async fn an_investment_contribution_from_outside_the_scope_is_an_external_inflow() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.checking, f.brokerage, "1000", None).await;
    let inflow = transfer.inflow_entry;
    let outflow = transfer.outflow_entry;

    let kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1")
        .bind(transfer.outflow_transaction)
        .fetch_one(&*f.w.db)
        .await
        .unwrap();
    assert_eq!(kind, "investment_contribution");
    assert_eq!(
        ruby(&f.family_scope(), &f.w, inflow).await,
        Some(ExternalInflow)
    );
    assert_eq!(
        ruby(&f.brokerage_scope(), &f.w, inflow).await,
        Some(ExternalInflow)
    );

    // Seen from a scope that contains both accounts, the same pair is internal.
    let household = FlowClassifier::new([f.checking, f.brokerage]);
    assert_eq!(ruby(&household, &f.w, inflow).await, Some(Internal));
    assert_eq!(ruby(&household, &f.w, outflow).await, Some(Internal));
}

#[tokio::test]
async fn a_transfer_kind_transaction_with_no_linked_counterpart_is_external_by_sign() {
    let f = fixture().await;
    let unlinked_in = labelled(&f.w, f.brokerage, None, "-800", "funds_movement", json!({})).await;
    let unlinked_out = labelled(
        &f.w,
        f.brokerage,
        None,
        "200",
        "investment_contribution",
        json!({}),
    )
    .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, unlinked_in).await, Some(ExternalInflow));
    assert_eq!(
        ruby(&scope, &f.w, unlinked_out).await,
        Some(ExternalOutflow)
    );
}

#[tokio::test]
async fn a_security_transfer_is_internal_only_when_its_opposite_leg_is_in_scope() {
    let f = fixture().await;
    let security = f.w.security().await;
    let (out_leg, in_leg) =
        portfolio_flow::security_transfer(&f.w, security, f.brokerage, f.ira, "10", "50", today())
            .await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, out_leg).await, Some(Internal));
    assert_eq!(ruby(&family, &f.w, in_leg).await, Some(Internal));

    assert_eq!(
        ruby(&f.brokerage_scope(), &f.w, out_leg).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        ruby(&FlowClassifier::new([f.ira]), &f.w, in_leg).await,
        Some(ExternalInflow)
    );

    // A Transfer trade with no opposite leg anywhere is external even at family scope.
    let orphan_security = f.w.security().await;
    let orphan =
        f.w.trade(TradeSpec::new(f.brokerage, orphan_security, "3", "20").label("Transfer"))
            .await;
    assert_eq!(ruby(&family, &f.w, orphan).await, Some(ExternalInflow));
}

// The Ruby and SQL lookups of the opposite leg agree on which legs are live.
#[tokio::test]
async fn an_excluded_security_transfer_leg_does_not_count_as_the_opposite_leg() {
    let f = fixture().await;
    let security = f.w.security().await;
    let (out_leg, in_leg) =
        portfolio_flow::security_transfer(&f.w, security, f.brokerage, f.ira, "10", "50", today())
            .await;

    let family = f.family_scope();
    assert_eq!(ruby(&family, &f.w, out_leg).await, Some(Internal));
    assert_eq!(sql(&family, &f.w, out_leg).await, Some(Internal));

    f.w.set_entry_excluded(in_leg).await;

    assert_eq!(ruby(&family, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(sql(&family, &f.w, out_leg).await, Some(ExternalOutflow));
}

// The opposite leg has to sit in another account. One in the same account is a second move of the
// same position, not where this one came from. The SQL form compares the entry's account with the
// lowest and the highest account id among the opposite legs, so both id orders run.
#[tokio::test]
async fn a_security_transfers_opposite_leg_in_its_own_account_is_not_its_counterpart() {
    let f = fixture().await;
    let low =
        f.w.account_with_id(
            Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap(),
            "Low",
            "Investment",
        )
        .await;
    let high =
        f.w.account_with_id(
            Uuid::parse_str("ffffffff-ffff-4fff-bfff-fffffffffffe").unwrap(),
            "High",
            "Investment",
        )
        .await;
    let scope = FlowClassifier::new([low, high]);

    for (own, other) in [(low, high), (high, low)] {
        let security = f.w.security().await;

        let in_leg =
            f.w.trade(TradeSpec::new(own, security, "10", "50").label("Transfer"))
                .await;
        let same_account_out =
            f.w.trade(TradeSpec::new(own, security, "-10", "50").label("Transfer"))
                .await;

        assert_eq!(
            ruby(&scope, &f.w, in_leg).await,
            Some(ExternalInflow),
            "own account {own}"
        );
        assert_eq!(
            sql(&scope, &f.w, in_leg).await,
            Some(ExternalInflow),
            "own account {own}"
        );

        let other_out =
            f.w.trade(TradeSpec::new(other, security, "-10", "50").label("Transfer"))
                .await;
        let ids = [in_leg, same_account_out, other_out];
        let want = expected(&[
            (in_leg, Internal),
            (same_account_out, ExternalOutflow),
            (other_out, Internal),
        ]);

        let mut ruby_classes = HashMap::new();
        for id in ids {
            ruby_classes.insert(id, ruby(&scope, &f.w, id).await);
        }
        assert_eq!(ruby_classes, want, "own account {own}");
        assert_eq!(sql_all(&scope, &f.w, &ids).await, want, "own account {own}");
    }
}

#[tokio::test]
async fn an_unlabelled_or_other_trade_is_internal() {
    let f = fixture().await;
    let security = f.w.security().await;
    let unlabelled =
        f.w.trade(TradeSpec::new(f.brokerage, security, "2", "10").no_label())
            .await;
    let other =
        f.w.trade(TradeSpec::new(f.brokerage, security, "-2", "10").label("Other"))
            .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, unlabelled).await, Some(Internal));
    assert_eq!(ruby(&scope, &f.w, other).await, Some(Internal));
}

#[tokio::test]
async fn an_unlabelled_standard_transaction_is_external_by_sign() {
    let f = fixture().await;
    let deposit = labelled(&f.w, f.brokerage, None, "-150", "standard", json!({})).await;
    let withdrawal = labelled(
        &f.w,
        f.brokerage,
        Some("Other"),
        "75",
        "standard",
        json!({}),
    )
    .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, deposit).await, Some(ExternalInflow));
    assert_eq!(ruby(&scope, &f.w, withdrawal).await, Some(ExternalOutflow));
}

// Anything present that is not a false value is pending (ActiveModel::Type::Boolean). The SQL form
// used to cast with ::boolean, which disagrees ('no' is false to PostgreSQL and true to ActiveModel)
// and raises on anything it cannot parse.
#[tokio::test]
async fn a_pending_flag_that_is_not_a_boolean_is_read_the_same_way_by_both_forms() {
    let f = fixture().await;
    let shapes: [(&str, Option<FlowClass>); 6] = [
        ("no", None),
        ("maybe", None),
        ("true", None),
        ("false", Some(Income)),
        ("0", Some(Income)),
        ("", Some(Income)),
    ];

    let scope = f.family_scope();
    for (flag, want) in shapes {
        let entry = labelled(
            &f.w,
            f.brokerage,
            Some("Dividend"),
            "-10",
            "standard",
            json!({ "plaid": { "pending": flag } }),
        )
        .await;

        assert_eq!(
            ruby(&scope, &f.w, entry).await,
            want,
            "Ruby, pending={flag:?}"
        );
        assert_eq!(
            sql(&scope, &f.w, entry).await,
            want,
            "SQL, pending={flag:?}"
        );
    }
}

#[tokio::test]
async fn excluded_entries_pending_transactions_and_valuations_are_not_classified() {
    let f = fixture().await;
    let security = f.w.security().await;
    let excluded =
        f.w.trade(TradeSpec::new(f.brokerage, security, "1", "10").excluded())
            .await;
    let pending = labelled(
        &f.w,
        f.brokerage,
        Some("Dividend"),
        "-10",
        "standard",
        json!({ "simplefin": { "pending": true } }),
    )
    .await;
    let valuation = portfolio_flow::valuation_entry(&f.w, f.brokerage, "1000").await;

    let scope = f.family_scope();
    for entry in [excluded, pending, valuation] {
        assert_eq!(ruby(&scope, &f.w, entry).await, None);
    }
}

#[tokio::test]
async fn direction_follows_the_trade_quantity_sign_or_the_transaction_amount_sign() {
    let f = fixture().await;
    let security = f.w.security().await;
    // An in-kind contribution or withdrawal moves units and no cash (amount 0).
    let inflow_trade =
        f.w.trade(TradeSpec::new(f.brokerage, security, "5", "10").label("Contribution"))
            .await;
    let outflow_trade =
        f.w.trade(TradeSpec::new(f.brokerage, security, "-5", "10").label("Withdrawal"))
            .await;
    f.w.set_entry_amount(inflow_trade, "0").await;
    f.w.set_entry_amount(outflow_trade, "0").await;
    // The label says withdrawal but money came in: the sign wins.
    let inflow_transaction = labelled(
        &f.w,
        f.brokerage,
        Some("Withdrawal"),
        "-20",
        "standard",
        json!({}),
    )
    .await;

    let scope = f.family_scope();
    assert_eq!(ruby(&scope, &f.w, inflow_trade).await, Some(ExternalInflow));
    assert_eq!(
        ruby(&scope, &f.w, outflow_trade).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        ruby(&scope, &f.w, inflow_transaction).await,
        Some(ExternalInflow)
    );
}

#[test]
fn every_activity_label_has_a_rule() {
    let mut rule_labels: Vec<&str> = LABEL_RULES.iter().map(|(label, _)| *label).collect();
    let mut sure_labels: Vec<&str> = SURE_ACTIVITY_LABELS.to_vec();
    rule_labels.sort_unstable();
    sure_labels.sort_unstable();

    assert_eq!(sure_labels, rule_labels);
    assert!(FlowClassifier::labels_for(LabelRule::Income).contains(&"Dividend"));
    assert_eq!(FlowClassifier::labels_for(LabelRule::Fee), vec!["Fee"]);
}

// The SQL form and the Ruby form agree on every corpus entry, at three scopes.
#[tokio::test]
async fn the_sql_form_agrees_with_the_ruby_form_on_every_corpus_entry_at_both_scopes() {
    let f = fixture().await;
    let corpus = build_corpus(&f).await;

    let scopes = [
        f.family_scope(),
        f.brokerage_scope(),
        FlowClassifier::new([f.checking, f.brokerage]),
    ];
    for classifier in &scopes {
        let sql_classes = sql_all(classifier, &f.w, &corpus).await;
        assert_eq!(sql_classes.len(), corpus.len());

        for entry in &corpus {
            let ruby_class = ruby(classifier, &f.w, *entry).await;
            assert_eq!(
                sql_classes[entry],
                ruby_class,
                "scope of {} accounts, entry {entry}",
                classifier.scope_account_ids().len()
            );
        }
    }

    let seen: HashSet<FlowClass> = sql_all(&f.family_scope(), &f.w, &corpus)
        .await
        .into_values()
        .flatten()
        .collect();
    let all: HashSet<FlowClass> = [ExternalInflow, ExternalOutflow, Income, Fee, Internal]
        .into_iter()
        .collect();
    assert_eq!(seen, all, "the corpus must exercise every class");
}

// The SQL is final text: the scope ids are the only values in it, and no `:name` survives to be read
// as a bind variable. `::` casts are not placeholders.
#[tokio::test]
async fn the_sql_form_only_binds_the_scope_ids_and_never_interpolates_entry_data() {
    let f = fixture().await;
    let scope = f.family_scope();
    let case = scope.sql_case();

    assert!(
        case.contains(&format!("ARRAY['{}', '{}']::uuid[]", f.brokerage, f.ira)),
        "scope ids are written as typed literals"
    );
    for label in LABEL_RULES
        .iter()
        .map(|(label, _)| *label)
        .filter(|label| *label != "Other")
    {
        assert!(
            case.contains(&format!("'{label}'")),
            "label {label} is in the CASE"
        );
    }
    assert!(
        !case.replace("::", "").contains(':'),
        "sql_case must be final SQL, not a bind template"
    );
}

/// The entry, transaction and trade rows the classifier tests build: one entry per contract row, plus
/// the shape each provider writes, at every position the classifier branches on.
async fn build_corpus(f: &Fixture) -> Vec<Uuid> {
    let w = &f.w;
    let security = w.security().await;
    let mut entries = Vec::new();

    entries.push(
        portfolio_flow::income_trade(w, f.brokerage, "Dividend", dec("50"), security, today())
            .await,
    );
    entries.push(
        portfolio_flow::income_transaction(
            w,
            f.brokerage,
            "Dividend",
            "12",
            security,
            ExtraShape::Flat,
        )
        .await,
    );
    entries.push(
        portfolio_flow::income_transaction(
            w,
            f.ira,
            "Dividend",
            "12",
            security,
            ExtraShape::Nested,
        )
        .await,
    );
    entries.push(portfolio_flow::plaid_dividend_trade(w, f.brokerage, security, "100").await);
    entries.push(
        portfolio_flow::income_trade(w, f.brokerage, "Interest", dec("4"), security, today()).await,
    );
    entries.push(
        portfolio_flow::income_transaction(
            w,
            f.brokerage,
            "Interest",
            "4",
            security,
            ExtraShape::None,
        )
        .await,
    );

    let fee_trade = w
        .trade(TradeSpec::new(f.brokerage, security, "0", "0").label("Fee"))
        .await;
    w.set_entry_amount(fee_trade, "9.95").await;
    entries.push(fee_trade);
    entries.push(labelled(w, f.brokerage, Some("Fee"), "1.5", "standard", json!({})).await);
    entries.push(
        w.trade(TradeSpec::new(f.brokerage, security, "10", "100").fee("5"))
            .await,
    );
    entries.push(
        w.trade(
            TradeSpec::new(f.brokerage, security, "-4", "110")
                .fee("5")
                .fee_outside_amount(),
        )
        .await,
    );
    entries.push(
        w.trade(TradeSpec::new(f.ira, security, "1", "50").label("Reinvestment"))
            .await,
    );
    for label in ["Sweep In", "Sweep Out", "Exchange"] {
        entries.push(
            w.trade(TradeSpec::new(f.brokerage, security, "5", "1").label(label))
                .await,
        );
        entries.push(labelled(w, f.ira, Some(label), "-5", "standard", json!({})).await);
    }
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Contribution"),
            "-1000",
            "standard",
            json!({}),
        )
        .await,
    );
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Withdrawal"),
            "250",
            "standard",
            json!({}),
        )
        .await,
    );
    entries.push(
        labelled(
            w,
            f.ira,
            Some("Contribution"),
            "-300",
            "funds_movement",
            json!({}),
        )
        .await,
    );
    for (qty, label) in [("5", "Contribution"), ("-5", "Withdrawal")] {
        let trade = w
            .trade(TradeSpec::new(f.brokerage, security, qty, "10").label(label))
            .await;
        w.set_entry_amount(trade, "0").await;
        entries.push(trade);
    }

    let internal = linked_transfer(w, f.brokerage, f.ira, "400", Some("1")).await;
    entries.extend([
        internal.outflow_entry,
        internal.inflow_entry,
        internal.fee_entries[0],
    ]);
    let contribution = linked_transfer(w, f.checking, f.brokerage, "1000", None).await;
    entries.extend([contribution.outflow_entry, contribution.inflow_entry]);

    entries.push(labelled(w, f.brokerage, None, "-800", "funds_movement", json!({})).await);
    entries.push(labelled(w, f.ira, None, "200", "investment_contribution", json!({})).await);
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Transfer"),
            "60",
            "standard",
            json!({}),
        )
        .await,
    );

    let (out_leg, in_leg) =
        portfolio_flow::security_transfer(w, security, f.brokerage, f.ira, "10", "50", today())
            .await;
    entries.extend([out_leg, in_leg]);
    let orphan_security = w.security().await;
    entries.push(
        w.trade(TradeSpec::new(f.brokerage, orphan_security, "3", "20").label("Transfer"))
            .await,
    );
    entries.push(
        w.trade(
            TradeSpec::new(f.brokerage, security, "-10", "50")
                .label("Transfer")
                .date(days_ago(1)),
        )
        .await,
    );

    entries.push(
        w.trade(TradeSpec::new(f.brokerage, security, "2", "10").no_label())
            .await,
    );
    entries.push(
        w.trade(TradeSpec::new(f.brokerage, security, "-2", "10").label("Other"))
            .await,
    );
    entries.push(labelled(w, f.brokerage, None, "-150", "standard", json!({})).await);
    entries.push(labelled(w, f.brokerage, Some("Other"), "75", "standard", json!({})).await);

    entries.push(
        w.trade(TradeSpec::new(f.brokerage, security, "1", "10").excluded())
            .await,
    );
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Dividend"),
            "-10",
            "standard",
            json!({ "plaid": { "pending": true } }),
        )
        .await,
    );
    // Providers write real booleans, but the flag is whatever arrived. A string PostgreSQL would read
    // as a boolean and one it cannot read at all both have to classify the same way in Ruby and SQL.
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Dividend"),
            "-11",
            "standard",
            json!({ "plaid": { "pending": "no" } }),
        )
        .await,
    );
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Dividend"),
            "-12",
            "standard",
            json!({ "plaid": { "pending": "maybe" } }),
        )
        .await,
    );
    entries.push(
        labelled(
            w,
            f.brokerage,
            Some("Dividend"),
            "-13",
            "standard",
            json!({ "plaid": { "pending": "false" } }),
        )
        .await,
    );
    // Shapes the options read differently: a transfer whose legs post on two days, a split
    // dividend, a cash-only Transfer trade, journals with two candidate legs back, a cash-funded
    // Transfer buy mirroring a journal out, and a journal pair with one leg excluded.
    let staggered = linked_transfer(w, f.brokerage, f.ira, "300", None).await;
    w.set_entry_date(staggered.inflow_entry, days_from_now(1))
        .await;
    entries.extend([staggered.outflow_entry, staggered.inflow_entry]);

    let dividend = labelled(
        w,
        f.brokerage,
        Some("Dividend"),
        "-20",
        "standard",
        json!({}),
    )
    .await;
    entries.push(w.split_child(dividend, None, "-15").await);
    entries.push(w.split_child(dividend, None, "-5").await);

    let cash_transfer = w
        .trade(TradeSpec::new(f.brokerage, w.security().await, "0", "0").label("Transfer"))
        .await;
    w.set_entry_amount(cash_transfer, "-100").await;
    entries.push(cash_transfer);

    let ambiguous = w.security().await;
    let (a_out, a_in) =
        portfolio_flow::security_transfer(w, ambiguous, f.brokerage, f.ira, "5", "10", today())
            .await;
    entries.extend([a_out, a_in]);
    let same_account_in = w
        .trade(TradeSpec::new(f.brokerage, ambiguous, "5", "10").label("Transfer"))
        .await;
    w.set_entry_amount(same_account_in, "0").await;
    entries.push(same_account_in);

    let mirrored = w.security().await;
    let journal_out = w
        .trade(TradeSpec::new(f.brokerage, mirrored, "-5", "100").label("Transfer"))
        .await;
    w.set_entry_amount(journal_out, "0").await;
    let bought = w
        .trade(TradeSpec::new(f.ira, mirrored, "5", "100").label("Transfer"))
        .await;
    entries.extend([journal_out, bought]);

    let (flagged_out, flagged_in) = portfolio_flow::security_transfer(
        w,
        w.security().await,
        f.brokerage,
        f.ira,
        "2",
        "30",
        today(),
    )
    .await;
    w.set_entry_excluded_to(flagged_out, true).await;
    entries.extend([flagged_out, flagged_in]);

    entries.push(portfolio_flow::valuation_entry(w, f.brokerage, "1000").await);
    entries
}

/// Rows the classifier's join produces for one entry (one row per entry is the contract).
async fn joined_rows(classifier: &FlowClassifier, w: &World, entry: Uuid) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM entries {} WHERE entries.id = $1",
        classifier.sql_joins()
    )))
    .bind(entry)
    .fetch_one(&**w)
    .await
    .unwrap()
}

// ---- Options: include_excluded, active_until_dates, strict_leg_pairing ----

impl Fixture {
    fn strict_family_scope(&self) -> FlowClassifier {
        self.family_scope().strict_leg_pairing(true)
    }
    fn strict_brokerage_scope(&self) -> FlowClassifier {
        self.brokerage_scope().strict_leg_pairing(true)
    }

    /// A cash-only trade: qty 0 and price 0, with the money on the entry's amount (positive is
    /// money out).
    async fn cash_only_trade(
        &self,
        label: &'static str,
        amount: &str,
        account: Uuid,
        security: Uuid,
    ) -> Uuid {
        let entry = self
            .w
            .trade(TradeSpec::new(account, security, "0", "0").label(label))
            .await;
        self.w.set_entry_amount(entry, amount).await;
        entry
    }

    /// A journal leg: units move and no cash does.
    async fn journal(&self, account: Uuid, security: Uuid, qty: &str) -> Uuid {
        let entry = self
            .w
            .trade(TradeSpec::new(account, security, qty, "100").label("Transfer"))
            .await;
        self.w.set_entry_amount(entry, "0").await;
        entry
    }
}

/// Both forms give one answer for one entry.
async fn both(classifier: &FlowClassifier, w: &World, entry: Uuid) -> Option<FlowClass> {
    let by_entry = ruby(classifier, w, entry).await;
    assert_eq!(sql(classifier, w, entry).await, by_entry, "forms disagree");
    by_entry
}

#[tokio::test]
async fn sql_joins_gives_one_row_per_entry_when_a_leg_belongs_to_two_transfers() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;
    let stray_inflow = labelled(&f.w, f.checking, None, "-400", "standard", json!({})).await;
    let stray_transaction = f.w.transaction_of(stray_inflow).await;
    sqlx::query(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
         VALUES ($1, $2, 'confirmed', 400, now() + interval '1 minute', now() + interval '1 minute')",
    )
    .bind(stray_transaction)
    .bind(transfer.outflow_transaction)
    .execute(&*f.w.db)
    .await
    .unwrap();

    let scope = f.family_scope();
    assert_eq!(joined_rows(&scope, &f.w, transfer.outflow_entry).await, 1);
    // The earliest transfer, to the IRA, is the one read.
    assert_eq!(
        sql_all(&scope, &f.w, &[transfer.outflow_entry]).await,
        expected(&[(transfer.outflow_entry, Internal)])
    );
}

#[tokio::test]
async fn sql_joins_reads_the_transfer_a_leg_is_the_inflow_of_as_classify_does() {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.ira, f.brokerage, "400", None).await;
    let stray = labelled(&f.w, f.checking, None, "-400", "standard", json!({})).await;
    sqlx::query(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
         VALUES ($1, $2, 'confirmed', 400, now() - interval '1 minute', now() - interval '1 minute')",
    )
    .bind(f.w.transaction_of(stray).await)
    .bind(transfer.inflow_transaction)
    .execute(&*f.w.db)
    .await
    .unwrap();

    let scope = f.family_scope();
    assert_eq!(
        both(&scope, &f.w, transfer.inflow_entry).await,
        Some(Internal)
    );
}

#[tokio::test]
async fn the_earliest_of_two_transfers_on_a_legs_sign_side_is_read_by_both_forms() {
    let f = fixture().await;
    // The inflow leg is the inflow of two transfers; the one from Checking is older.
    let transfer = linked_transfer(&f.w, f.ira, f.brokerage, "400", None).await;
    let stray_outflow = labelled(&f.w, f.checking, None, "400", "standard", json!({})).await;
    sqlx::query(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
         VALUES ($1, $2, 'confirmed', 400, now() - interval '1 minute', now() - interval '1 minute')",
    )
    .bind(transfer.inflow_transaction)
    .bind(f.w.transaction_of(stray_outflow).await)
    .execute(&*f.w.db)
    .await
    .unwrap();
    assert_eq!(
        both(&f.family_scope(), &f.w, transfer.inflow_entry).await,
        Some(ExternalInflow)
    );

    // The same for the outflow side.
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;
    let stray_inflow = labelled(&f.w, f.checking, None, "-400", "standard", json!({})).await;
    sqlx::query(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, amount, created_at, updated_at) \
         VALUES ($1, $2, 'confirmed', 400, now() - interval '1 minute', now() - interval '1 minute')",
    )
    .bind(f.w.transaction_of(stray_inflow).await)
    .bind(transfer.outflow_transaction)
    .execute(&*f.w.db)
    .await
    .unwrap();
    assert_eq!(
        both(&f.family_scope(), &f.w, transfer.outflow_entry).await,
        Some(ExternalOutflow)
    );
}

#[tokio::test]
async fn include_excluded_counts_an_excluded_leg_as_the_opposite_leg_of_a_security_transfer() {
    let f = fixture().await;
    let security = f.w.security().await;
    let (out_leg, in_leg) =
        portfolio_flow::security_transfer(&f.w, security, f.brokerage, f.ira, "10", "50", today())
            .await;
    f.w.set_entry_excluded_to(out_leg, true).await;
    let including = f.family_scope().include_excluded(true);

    assert_eq!(both(&including, &f.w, out_leg).await, Some(Internal));
    assert_eq!(both(&including, &f.w, in_leg).await, Some(Internal));

    // Without the option the excluded leg is no flow and not the live leg's counterpart.
    let scope = f.family_scope();
    assert_eq!(both(&scope, &f.w, out_leg).await, None);
    assert_eq!(both(&scope, &f.w, in_leg).await, Some(ExternalInflow));
}

#[tokio::test]
async fn include_excluded_classifies_an_excluded_entry_as_if_it_were_live() {
    let f = fixture().await;
    let excluded = labelled(&f.w, f.brokerage, None, "-500", "standard", json!({})).await;
    f.w.set_entry_excluded_to(excluded, true).await;

    assert_eq!(both(&f.family_scope(), &f.w, excluded).await, None);
    assert_eq!(
        both(&f.family_scope().include_excluded(true), &f.w, excluded).await,
        Some(ExternalInflow)
    );
}

#[tokio::test]
async fn a_contribution_or_withdrawal_trade_that_settles_in_cash_is_internal_in_both_forms() {
    let f = fixture().await;
    let security = f.w.security().await;
    let bought =
        f.w.trade(TradeSpec::new(f.brokerage, security, "5", "100").label("Contribution"))
            .await;
    let sold =
        f.w.trade(TradeSpec::new(f.brokerage, security, "-5", "100").label("Withdrawal"))
            .await;
    let cash_only = f
        .cash_only_trade("Contribution", "-500", f.brokerage, security)
        .await;

    for scope in [f.family_scope(), f.brokerage_scope()] {
        assert_eq!(both(&scope, &f.w, bought).await, Some(Internal));
        assert_eq!(both(&scope, &f.w, sold).await, Some(Internal));
        assert_eq!(
            both(&scope, &f.w, cash_only).await,
            Some(ExternalInflow),
            "a qty 0 cash contribution stays external"
        );
    }
}

#[tokio::test]
async fn a_linked_transfer_whose_counterpart_is_still_pending_is_a_flow_by_direction_in_both_forms()
{
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;
    let pending = json!({ "plaid": { "pending": true } });
    let scope = f.family_scope();

    f.w.set_transaction_extra(transfer.inflow_entry, pending.clone())
        .await;
    assert_eq!(
        both(&scope, &f.w, transfer.outflow_entry).await,
        Some(ExternalOutflow)
    );

    f.w.set_transaction_extra(transfer.inflow_entry, json!({}))
        .await;
    f.w.set_transaction_extra(transfer.outflow_entry, pending)
        .await;
    assert_eq!(
        both(&scope, &f.w, transfer.inflow_entry).await,
        Some(ExternalInflow)
    );

    f.w.set_transaction_extra(transfer.outflow_entry, json!({}))
        .await;
    assert_eq!(
        both(&scope, &f.w, transfer.inflow_entry).await,
        Some(Internal),
        "once both legs post the move is internal"
    );
}

#[tokio::test]
async fn a_split_child_without_a_label_of_its_own_takes_its_parents_in_both_forms() {
    let f = fixture().await;
    let parent = labelled(
        &f.w,
        f.brokerage,
        Some("Dividend"),
        "-100",
        "standard",
        json!({}),
    )
    .await;
    let labelled_child = f.w.split_child(parent, Some("Fee"), "-60").await;
    let unlabelled_child = f.w.split_child(parent, None, "-40").await;

    let scope = f.brokerage_scope();
    assert_eq!(both(&scope, &f.w, unlabelled_child).await, Some(Income));
    assert_eq!(
        both(&scope, &f.w, labelled_child).await,
        Some(Fee),
        "a child's own label still wins"
    );
}

#[tokio::test]
async fn a_zero_quantity_external_trade_takes_its_direction_from_the_amount() {
    let f = fixture().await;
    let withdrawal = f
        .cash_only_trade("Withdrawal", "500", f.brokerage, f.w.security().await)
        .await;
    let contribution = f
        .cash_only_trade("Contribution", "-500", f.brokerage, f.w.security().await)
        .await;
    let zero = f
        .cash_only_trade("Withdrawal", "0", f.brokerage, f.w.security().await)
        .await;
    let in_kind = f
        .w
        .trade(TradeSpec::new(f.brokerage, f.w.security().await, "-10", "0").label("Withdrawal"))
        .await;

    let scope = f.family_scope();
    assert_eq!(both(&scope, &f.w, withdrawal).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, contribution).await, Some(ExternalInflow));
    assert_eq!(
        both(&scope, &f.w, zero).await,
        Some(ExternalOutflow),
        "zero is not negative"
    );
    assert_eq!(both(&scope, &f.w, in_kind).await, Some(ExternalOutflow));
}

#[tokio::test]
async fn a_zero_quantity_transfer_trade_with_no_opposite_leg_in_scope_takes_its_direction_from_the_amount()
 {
    let f = fixture().await;
    let out_leg = f
        .cash_only_trade("Transfer", "500", f.brokerage, f.w.security().await)
        .await;
    let in_leg = f
        .cash_only_trade("Transfer", "-500", f.ira, f.w.security().await)
        .await;

    let scope = f.family_scope();
    assert_eq!(both(&scope, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, in_leg).await, Some(ExternalInflow));
}

#[tokio::test]
async fn two_zero_quantity_transfer_trades_of_one_security_on_one_day_in_scope_are_internal() {
    let f = fixture().await;
    let security = f.w.security().await;
    let out_leg = f
        .cash_only_trade("Transfer", "500", f.brokerage, security)
        .await;
    let in_leg = f.cash_only_trade("Transfer", "-500", f.ira, security).await;

    let scope = f.family_scope();
    assert_eq!(both(&scope, &f.w, out_leg).await, Some(Internal));
    assert_eq!(both(&scope, &f.w, in_leg).await, Some(Internal));
}

#[tokio::test]
async fn a_transfer_to_an_account_past_its_cut_off_is_external_in_both_forms() {
    let f = fixture().await;
    let cut_off = days_ago(3);
    let windowed = f.family_scope().active_until_dates([(f.ira, cut_off)]);
    let after = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;
    let on = linked_transfer(&f.w, f.brokerage, f.ira, "300", None).await;
    for entry in [after.outflow_entry, after.inflow_entry] {
        f.w.set_entry_date(entry, cut_off + chrono::Duration::days(1))
            .await;
    }
    for entry in [on.outflow_entry, on.inflow_entry] {
        f.w.set_entry_date(entry, cut_off).await;
    }
    let security = f.w.security().await;
    let (security_out, _) = portfolio_flow::security_transfer(
        &f.w,
        security,
        f.brokerage,
        f.ira,
        "2",
        "50",
        cut_off + chrono::Duration::days(1),
    )
    .await;

    assert_eq!(
        both(&windowed, &f.w, after.outflow_entry).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        both(&windowed, &f.w, on.outflow_entry).await,
        Some(Internal)
    );
    assert_eq!(
        both(&windowed, &f.w, security_out).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        both(&f.family_scope(), &f.w, after.outflow_entry).await,
        Some(Internal),
        "without a cut-off the same transfer is internal"
    );
}

#[tokio::test]
async fn the_sql_form_agrees_with_the_ruby_form_on_every_corpus_entry_under_strict_leg_pairing() {
    let f = fixture().await;
    let corpus = build_corpus(&f).await;
    let cut_off = [(f.ira, days_ago(1))];
    let classifiers = [
        f.strict_family_scope(),
        f.strict_brokerage_scope(),
        FlowClassifier::new([f.checking, f.brokerage]).strict_leg_pairing(true),
        f.strict_family_scope().include_excluded(true),
        f.strict_family_scope().active_until_dates(cut_off),
        f.strict_family_scope()
            .include_excluded(true)
            .active_until_dates(cut_off),
        f.family_scope()
            .include_excluded(true)
            .active_until_dates(cut_off),
    ];

    for (index, classifier) in classifiers.iter().enumerate() {
        let by_sql = sql_all(classifier, &f.w, &corpus).await;
        assert_eq!(by_sql.len(), corpus.len());
        for entry in &corpus {
            assert_eq!(
                by_sql[entry],
                ruby(classifier, &f.w, *entry).await,
                "classifier {index}, entry {entry}"
            );
        }
    }

    let lax = sql_all(&f.family_scope(), &f.w, &corpus).await;
    let strict = sql_all(&f.strict_family_scope(), &f.w, &corpus).await;
    assert_ne!(
        lax, strict,
        "the corpus must hold shapes the two modes read differently"
    );
}

#[tokio::test]
async fn under_strict_leg_pairing_a_cash_funded_transfer_trade_is_not_the_opposite_leg_of_a_journal()
 {
    let f = fixture().await;
    let security = f.w.security().await;
    let journal_out = f.journal(f.brokerage, security, "-5").await;
    let bought =
        f.w.trade(TradeSpec::new(f.ira, security, "5", "100").label("Transfer"))
            .await;

    let scope = f.strict_family_scope();
    assert_eq!(both(&scope, &f.w, journal_out).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, bought).await, Some(Internal));
}

#[tokio::test]
async fn under_strict_leg_pairing_a_security_journal_is_internal_only_when_it_pairs_one_to_one() {
    let f = fixture().await;
    let security = f.w.security().await;
    let third = f.w.account("Third", "Investment", "USD", 1000).await;
    let scope = FlowClassifier::new([f.brokerage, f.ira, third]).strict_leg_pairing(true);
    let out_leg = f.journal(f.brokerage, security, "-5").await;
    let in_one = f.journal(f.ira, security, "5").await;
    let in_two = f.journal(third, security, "5").await;

    assert_eq!(both(&scope, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, in_one).await, Some(ExternalInflow));
    assert_eq!(both(&scope, &f.w, in_two).await, Some(ExternalInflow));

    // Without the second arrival the pair is a move again.
    f.w.set_entry_excluded_to(in_two, true).await;
    assert_eq!(both(&scope, &f.w, out_leg).await, Some(Internal));
    assert_eq!(both(&scope, &f.w, in_one).await, Some(Internal));
}

#[tokio::test]
async fn under_strict_leg_pairing_a_same_account_opposite_leg_makes_a_security_journal_ambiguous() {
    let f = fixture().await;
    let security = f.w.security().await;
    let out_leg = f.journal(f.brokerage, security, "-5").await;
    let in_other = f.journal(f.ira, security, "5").await;
    let in_same = f.journal(f.brokerage, security, "5").await;
    let scope = f.strict_family_scope();

    assert_eq!(both(&scope, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, in_other).await, Some(ExternalInflow));
    assert_eq!(both(&scope, &f.w, in_same).await, Some(ExternalInflow));

    // The lone pair across two accounts is still a move.
    f.w.set_entry_excluded_to(in_same, true).await;
    assert_eq!(both(&scope, &f.w, out_leg).await, Some(Internal));
    assert_eq!(both(&scope, &f.w, in_other).await, Some(Internal));

    // Read as live, the excluded leg makes the day ambiguous again.
    let including = f.strict_family_scope().include_excluded(true);
    assert_eq!(both(&including, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(both(&including, &f.w, in_other).await, Some(ExternalInflow));

    // A lone pair inside one account is not a move between accounts.
    f.w.set_entry_excluded_to(in_other, true).await;
    f.w.set_entry_excluded_to(in_same, false).await;
    assert_eq!(both(&scope, &f.w, out_leg).await, Some(ExternalOutflow));
    assert_eq!(both(&scope, &f.w, in_same).await, Some(ExternalInflow));
}

#[tokio::test]
async fn under_strict_leg_pairing_a_transfer_trade_that_settles_in_cash_is_internal_in_both_forms()
{
    let f = fixture().await;
    let security = f.w.security().await;
    let bought =
        f.w.trade(TradeSpec::new(f.brokerage, security, "5", "100").label("Transfer"))
            .await;
    let sold =
        f.w.trade(TradeSpec::new(f.brokerage, security, "-5", "100").label("Transfer"))
            .await;
    let journal = f.journal(f.brokerage, security, "3").await;

    for scope in [f.strict_family_scope(), f.strict_brokerage_scope()] {
        assert_eq!(both(&scope, &f.w, bought).await, Some(Internal));
        assert_eq!(both(&scope, &f.w, sold).await, Some(Internal));
        assert_eq!(
            both(&scope, &f.w, journal).await,
            Some(ExternalInflow),
            "the journal shape stays external"
        );
    }
}

#[tokio::test]
async fn a_linked_transfer_whose_legs_post_on_different_days_is_a_flow_on_each_day_only_under_strict_leg_pairing()
 {
    let f = fixture().await;
    let transfer = linked_transfer(&f.w, f.brokerage, f.ira, "400", None).await;
    f.w.set_entry_date(transfer.inflow_entry, today() + chrono::Duration::days(1))
        .await;

    let strict = f.strict_family_scope();
    assert_eq!(
        both(&strict, &f.w, transfer.outflow_entry).await,
        Some(ExternalOutflow)
    );
    assert_eq!(
        both(&strict, &f.w, transfer.inflow_entry).await,
        Some(ExternalInflow)
    );
    let lax = f.family_scope();
    assert_eq!(
        both(&lax, &f.w, transfer.outflow_entry).await,
        Some(Internal)
    );
    assert_eq!(
        both(&lax, &f.w, transfer.inflow_entry).await,
        Some(Internal)
    );

    f.w.set_entry_date(transfer.inflow_entry, today()).await;
    assert_eq!(
        both(&strict, &f.w, transfer.inflow_entry).await,
        Some(Internal)
    );
}
