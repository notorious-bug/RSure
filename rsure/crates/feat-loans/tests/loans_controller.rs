//! Port of `test/controllers/loans_controller_test.rb` for the new, create, edit and update of a loan
//! account and its form markup (Sure's lines 1 to 1585). Each test names the Sure test it follows.
//! The show-page tests are in `loans_show.rs` and `loans_extra_repayments.rs`. Not ported here:
//!
//! Left until the provider writers (`enrich_attributes`, `DataEnrichment`) are ported: "old forms
//! without a schedule snapshot...", "a stale form preserves provider dates...", the two "a stale form
//! ... a rendered row..." cases, "an unchanged form row...", "rows shown after a validation error...".
//! Skipped (Mocha stubs of `Account` and `Account::OpeningBalanceManager` methods): "a failed balance
//! update...", "an update whose attribute lock fails...". The two create-failure tests refuse the opening
//! valuation with a date the Entry validation rejects instead of a stubbed manager.
//! Left until Sure's concurrent-writer seam exists (they commit a provider update from another
//! connection between the request's loads and its lock, through `enrich_attributes`):
//! `loans_controller_locking_test.rb`'s first four tests.

mod common;
mod web_support;

use axum::http::StatusCode;
use common::*;
use engine_balances::calc::Strategy;
use engine_balances::chartable::balance_series;
use engine_balances::materializer::Materializer;
use engine_balances::normalizer::View;
use feat_loans::loan::{Loan, MAX_PERIODS};
use feat_loans::rate_changes::RateChangeForm;
use feat_loans::store::{begin_schedule_write, write_loan};
use kernel::db::Db;
use kernel::period::Period;
use serde_json::{Value, json};
use uuid::Uuid;
use web_support::*;

/// `n.years.ago.to_date`: `years` calendar years before today.
fn years_ago(years: u32) -> chrono::NaiveDate {
    today()
        .checked_sub_months(chrono::Months::new(12 * years))
        .expect("a valid date years before today")
}

/// Writes the loan of `account` as the form would: the change is applied to the stored loan and the
/// whole loan row is written back.
async fn edit_loan(db: &Db, account: Uuid, change: impl FnOnce(&mut Loan)) {
    let mut loan = load_loan(db, dylan_family(), account).await;
    change(&mut loan);
    write_loan(db, loan.id, &loan, now())
        .await
        .expect("the loan is written");
}

/// The stored loan of `account`, as the database holds it now.
async fn stored_loan(db: &Db, account: Uuid) -> Loan {
    load_loan(db, dylan_family(), account).await
}

/// The stored rate schedule of `account`.
async fn stored_schedule(db: &Db, account: Uuid) -> Value {
    stored_loan(db, account).await.variable_rate_schedule
}

/// The id of the most recently created account (`Account.order(:created_at).last`).
async fn newest_account(db: &Db) -> Uuid {
    sqlx::query_scalar("SELECT id FROM accounts ORDER BY created_at DESC LIMIT 1")
        .fetch_one(db)
        .await
        .expect("an account exists")
}

/// The opening anchor of `account`: its date and amount (`valuations.opening_anchor.first.entry`).
async fn opening_anchor(db: &Db, account: Uuid) -> (chrono::NaiveDate, rust_decimal::Decimal) {
    sqlx::query_as(
        "SELECT e.date, e.amount FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 AND v.kind = 'opening_anchor'",
    )
    .bind(account)
    .fetch_one(db)
    .await
    .expect("the opening anchor exists")
}

/// The valuation entries of `account` as `(date, amount, valuation kind)`.
async fn valuation_entries(
    db: &Db,
    account: Uuid,
) -> Vec<(chrono::NaiveDate, rust_decimal::Decimal, String)> {
    sqlx::query_as(
        "SELECT e.date, e.amount, v.kind FROM entries e \
           JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
          WHERE e.account_id = $1 ORDER BY e.date",
    )
    .bind(account)
    .fetch_all(db)
    .await
    .expect("the valuations are read")
}

/// Posts the new-loan form as a browser does: the "Opening balance date" field is always sent.
/// Returns the account it created, after checking the redirect to it.
async fn create_loan(
    app: &SignedIn,
    start_date: Option<chrono::NaiveDate>,
    initial_balance: &str,
    opening_balance_date: chrono::NaiveDate,
) -> Uuid {
    let start = start_date.map(|date| date.to_string()).unwrap_or_default();
    let opening = opening_balance_date.to_string();
    let response = app
        .post(
            "/loans",
            &form(&[
                ("account[name]", "Mortgage"),
                ("account[balance]", "399600"),
                ("account[currency]", "USD"),
                ("account[accountable_type]", "Loan"),
                ("account[opening_balance_date]", opening.as_str()),
                ("account[accountable_attributes][subtype]", "mortgage"),
                ("account[accountable_attributes][interest_rate]", "5"),
                ("account[accountable_attributes][term_months]", "360"),
                ("account[accountable_attributes][rate_type]", "fixed"),
                (
                    "account[accountable_attributes][initial_balance]",
                    initial_balance,
                ),
                (
                    "account[accountable_attributes][start_date]",
                    start.as_str(),
                ),
            ]),
        )
        .await;
    assert_eq!(
        response.status(),
        StatusCode::FOUND,
        "the loan is created and redirected"
    );
    let account = newest_account(&app.db).await;
    assert_eq!(
        location(&response),
        format!("/accounts/{account}"),
        "redirected to the account"
    );
    account
}

/// Sure: test/controllers/loans_controller_test.rb: "an old form cannot clear the schedule without a snapshot"
#[tokio::test]
async fn an_old_form_cannot_clear_the_schedule_without_a_snapshot() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.start_date = Some(date(2024, 1, 1));
        loan.variable_rate_schedule = json!({ "2026-01-01": "6" });
    })
    .await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[("account[accountable_attributes][rate_changes][]", "")]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        stored_schedule(&app.db, account).await,
        json!({ "2026-01-01": "6" })
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "an invalid schedule snapshot is rejected even with no changed rate rows"
#[tokio::test]
async fn an_invalid_schedule_snapshot_is_rejected_even_with_no_changed_rate_rows() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.variable_rate_schedule = json!({});
    })
    .await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                (
                    "account[accountable_attributes][rate_schedule_snapshot]",
                    "[]",
                ),
                ("account[accountable_attributes][rate_changes][]", ""),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert!(
        html.contains(&ui::html::escape(&ui::i18n::t(
            "activerecord.errors.models.loan.invalid_rate_schedule_snapshot"
        ))),
        "the invalid snapshot is shown: {html}"
    );
    assert!(
        stored_schedule(&app.db, account)
            .await
            .as_object()
            .is_some_and(|rows| rows.is_empty()),
        "the schedule stays empty"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "malformed snapshots redisplay persisted provider rows and cannot delete them on retry"
#[tokio::test]
async fn malformed_snapshots_redisplay_persisted_provider_rows_and_cannot_delete_them_on_retry() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.start_date = Some(date(2024, 1, 1));
        loan.variable_rate_schedule = json!({ "2026-01-01": "6", "2026-02-01": "7" });
    })
    .await;
    let path = format!("/loans/{account}");

    for invalid_snapshot in ["{broken", "[]", "null", "5"] {
        let response = app
            .patch(
                &path,
                &form(&[
                    (
                        "account[accountable_attributes][rate_schedule_snapshot]",
                        invalid_snapshot,
                    ),
                    (
                        "account[accountable_attributes][rate_changes][][effective_date]",
                        "2026-01-01",
                    ),
                    ("account[accountable_attributes][rate_changes][][rate]", "6"),
                ]),
            )
            .await;

        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{invalid_snapshot}"
        );
        let html = body(response).await;
        assert!(
            html.contains(&ui::html::escape(&ui::i18n::t(
                "activerecord.errors.models.loan.invalid_rate_schedule_snapshot"
            ))),
            "{invalid_snapshot}: the invalid snapshot is shown"
        );
        assert!(
            !html.contains(&ui::html::escape(&ui::i18n::t(
                "activerecord.errors.models.loan.invalid_rate_change"
            ))),
            "{invalid_snapshot}: the rows are not reported as invalid"
        );
        assert_eq!(
            count(
                &html,
                "input[name='account[accountable_attributes][rate_changes][][effective_date]'][value='2026-02-01']"
            ),
            1,
            "{invalid_snapshot}: the provider's 2026-02-01 row is redisplayed"
        );
        let snapshot = first_attr(
            &html,
            "input[name='account[accountable_attributes][rate_schedule_snapshot]']",
            "value",
        )
        .expect("the snapshot field is rendered");
        let rows: Vec<(String, String)> = row_inputs(&html)
            .into_iter()
            .filter(|(date, _)| !date.is_empty())
            .collect();

        let mut pairs = vec![(
            "account[accountable_attributes][rate_schedule_snapshot]".to_string(),
            snapshot,
        )];
        for (date, rate) in rows {
            pairs.push((
                "account[accountable_attributes][rate_changes][][effective_date]".to_string(),
                date,
            ));
            pairs.push((
                "account[accountable_attributes][rate_changes][][rate]".to_string(),
                rate,
            ));
        }
        let response = app.patch(&path, &form(&pairs)).await;

        assert_eq!(
            response.status(),
            StatusCode::FOUND,
            "{invalid_snapshot}: the retry is saved"
        );
        assert_eq!(
            stored_schedule(&app.db, account).await,
            json!({ "2026-01-01": "6", "2026-02-01": "7" }),
            "{invalid_snapshot}: the retry keeps the provider rows"
        );
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "updates the down payment and insurance terms from the form"
#[tokio::test]
async fn updates_the_down_payment_and_insurance_terms_from_the_form() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan = stored_loan(&app.db, account).await;
    assert_eq!(loan.down_payment, None, "precondition: no down payment");
    assert_eq!(loan.insurance_rate, None, "precondition: no insurance rate");
    assert_eq!(
        loan.insurance_rate_type, None,
        "precondition: no insurance type"
    );

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                ("account[accountable_type]", "Loan"),
                (
                    "account[accountable_attributes][id]",
                    loan.id.to_string().as_str(),
                ),
                ("account[accountable_attributes][down_payment]", "100000"),
                ("account[accountable_attributes][insurance_rate]", "0.36"),
                (
                    "account[accountable_attributes][insurance_rate_type]",
                    "level_term",
                ),
            ]),
        )
        .await;

    assert_eq!(
        location(&response),
        format!("/accounts/{account}"),
        "assert_redirected_to @account"
    );
    let loan = stored_loan(&app.db, account).await;
    assert_eq!(loan.down_payment, Some(dec("100000")));
    assert_eq!(loan.insurance_rate, Some(dec("0.36")));
    assert_eq!(loan.insurance_rate_type.as_deref(), Some("level_term"));
}

/// Sure: test/controllers/loans_controller_test.rb: "the loan type select is labelled from the locale"
#[tokio::test]
async fn the_loan_type_select_is_labelled_from_the_locale() {
    let app = SignedIn::admin().await;

    let response = app.get("/loans/new").await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        has_text(
            &html,
            "label[for=account_accountable_attributes_subtype]",
            "Loan type"
        ),
        "the subtype label reads Loan type: {html}"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the insurance type's blank option clears a recorded type"
#[tokio::test]
async fn the_insurance_type_s_blank_option_clears_a_recorded_type() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.insurance_rate = Some(dec("0.36"));
        loan.insurance_rate_type = Some("level_term".to_string());
    })
    .await;
    let loan_id = stored_loan(&app.db, account).await.id;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                ("account[accountable_type]", "Loan"),
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][insurance_rate_type]", ""),
            ]),
        )
        .await;

    assert_eq!(
        location(&response),
        format!("/accounts/{account}"),
        "assert_redirected_to @account"
    );
    assert_eq!(
        stored_loan(&app.db, account).await.insurance_rate_type,
        None
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "creates with loan details"
#[tokio::test]
async fn creates_with_loan_details() {
    let app = SignedIn::admin().await;
    let accounts_before = row_count(&app.db, "accounts").await;
    let loans_before = row_count(&app.db, "loans").await;
    let valuations_before = row_count(&app.db, "valuations").await;
    let entries_before = row_count(&app.db, "entries").await;

    let response = app
        .post(
            "/loans",
            &form(&[
                ("account[name]", "New Loan"),
                ("account[balance]", "50000"),
                ("account[currency]", "USD"),
                ("account[institution_name]", "Local Bank"),
                ("account[institution_domain]", "localbank.example"),
                ("account[notes]", "Mortgage notes"),
                ("account[accountable_type]", "Loan"),
                ("account[accountable_attributes][subtype]", "mortgage"),
                ("account[accountable_attributes][interest_rate]", "5.5"),
                ("account[accountable_attributes][term_months]", "60"),
                ("account[accountable_attributes][rate_type]", "fixed"),
                ("account[accountable_attributes][initial_balance]", "50000"),
            ]),
        )
        .await;

    assert_eq!(
        row_count(&app.db, "accounts").await,
        accounts_before + 1,
        "Account.count"
    );
    assert_eq!(
        row_count(&app.db, "loans").await,
        loans_before + 1,
        "Loan.count"
    );
    assert_eq!(
        row_count(&app.db, "valuations").await,
        valuations_before + 1,
        "Valuation.count"
    );
    assert_eq!(
        row_count(&app.db, "entries").await,
        entries_before + 1,
        "Entry.count"
    );

    let created = newest_account(&app.db).await;
    let (name, balance, currency, institution_name, institution_domain, notes): (
        String,
        rust_decimal::Decimal,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT name, balance, currency, institution_name, institution_domain, notes \
           FROM accounts WHERE id = $1",
    )
    .bind(created)
    .fetch_one(&*app.db)
    .await
    .expect("the created account is read");
    assert_eq!(name, "New Loan");
    assert_eq!(balance, dec("50000"));
    assert_eq!(currency, "USD");
    assert_eq!(institution_name.as_deref(), Some("Local Bank"));
    assert_eq!(institution_domain.as_deref(), Some("localbank.example"));
    assert_eq!(notes.as_deref(), Some("Mortgage notes"));
    let loan = stored_loan(&app.db, created).await;
    assert_eq!(loan.subtype.as_deref(), Some("mortgage"));
    assert_eq!(loan.interest_rate, Some(dec("5.5")));
    assert_eq!(loan.term_months, Some(60));
    assert_eq!(loan.rate_type.as_deref(), Some("fixed"));
    assert_eq!(loan.initial_balance, Some(dec("50000")));

    assert_eq!(
        location(&response),
        format!("/accounts/{created}"),
        "assert_redirected_to created_account"
    );
    assert_eq!(
        flash_notice(&response).as_deref(),
        Some("Loan account created")
    );
    assert!(
        sync_requests(&app.db, created).await >= 1,
        "assert_enqueued_with job: SyncJob"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the day-count convention chosen on create is saved"
#[tokio::test]
async fn the_day_count_convention_chosen_on_create_is_saved() {
    let app = SignedIn::admin().await;

    app.post(
        "/loans",
        &form(&[
            ("account[name]", "Tracker"),
            ("account[balance]", "50000"),
            ("account[currency]", "USD"),
            ("account[accountable_type]", "Loan"),
            ("account[accountable_attributes][subtype]", "mortgage"),
            ("account[accountable_attributes][interest_rate]", "5.5"),
            ("account[accountable_attributes][term_months]", "60"),
            ("account[accountable_attributes][rate_type]", "fixed"),
            ("account[accountable_attributes][initial_balance]", "50000"),
            (
                "account[accountable_attributes][day_count_convention]",
                "actual_actual",
            ),
        ]),
    )
    .await;

    let created = newest_account(&app.db).await;
    assert_eq!(
        stored_loan(&app.db, created).await.day_count_convention,
        "actual_actual",
        "the controller filtered the convention out of create"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the day-count convention chosen on the form is saved"
#[tokio::test]
async fn the_day_count_convention_chosen_on_the_form_is_saved() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;
    assert_eq!(
        stored_loan(&app.db, account).await.day_count_convention,
        "thirty_360"
    );

    app.patch(
        &format!("/loans/{account}"),
        &form(&[
            (
                "account[accountable_attributes][id]",
                loan_id.to_string().as_str(),
            ),
            (
                "account[accountable_attributes][day_count_convention]",
                "actual_365",
            ),
        ]),
    )
    .await;

    assert_eq!(
        stored_loan(&app.db, account).await.day_count_convention,
        "actual_365",
        "the controller filtered out the convention the user chose"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "saving principal_only_transfers queues a balance sync"
#[tokio::test]
async fn saving_principal_only_transfers_queues_a_balance_sync() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;

    app.patch(
        &format!("/loans/{account}"),
        &form(&[
            (
                "account[accountable_attributes][id]",
                loan_id.to_string().as_str(),
            ),
            (
                "account[accountable_attributes][principal_only_transfers]",
                "1",
            ),
        ]),
    )
    .await;

    assert!(stored_loan(&app.db, account).await.principal_only_transfers);
    assert_eq!(
        sync_requests(&app.db, account).await,
        1,
        "assert_enqueued_jobs 1, only: SyncJob"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "saving an unrelated loan field does not queue a balance sync"
#[tokio::test]
async fn saving_an_unrelated_loan_field_does_not_queue_a_balance_sync() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let before = sync_requests(&app.db, account).await;

    app.patch(
        &format!("/loans/{account}"),
        &form(&[("account[name]", "Renamed Loan")]),
    )
    .await;

    assert_eq!(
        sync_requests(&app.db, account).await,
        before,
        "assert_no_enqueued_jobs only: SyncJob"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a new loan's opening anchor is dated on its start date"
#[tokio::test]
async fn a_new_loan_s_opening_anchor_is_dated_on_its_start_date() {
    let app = SignedIn::admin().await;
    let account = create_loan(&app, Some(date(2020, 1, 15)), "400000", years_ago(2)).await;

    let (anchor_date, anchor_amount) = opening_anchor(&app.db, account).await;
    assert_eq!(anchor_date, date(2020, 1, 15));
    assert_eq!(anchor_amount, dec("400000"));
}

/// `Balance::Materializer.new(account, strategy: :forward).materialize_balances`.
async fn materialize(db: &Db, account: Uuid) {
    Materializer::new(account, Strategy::Forward, today())
        .materialize_balances(db)
        .await
        .expect("the balances are materialized");
}

/// `account.balances.minimum(:date)`.
async fn min_balance_date(db: &Db, account: Uuid) -> Option<chrono::NaiveDate> {
    sqlx::query_scalar("SELECT MIN(date) FROM balances WHERE account_id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("the balances are read")
}

/// Sure: test/controllers/loans_controller_test.rb: "a new loan's recorded balance opens on its principal at its start date"
#[tokio::test]
async fn a_new_loan_s_recorded_balance_opens_on_its_principal_at_its_start_date() {
    let app = SignedIn::admin().await;
    let start_date = date(2020, 1, 15);
    let account = create_loan(&app, Some(start_date), "400000", years_ago(2)).await;
    materialize(&app.db, account).await;

    let period = Period::custom(start_date, today()).expect("the period runs to today");
    let series = balance_series(&app.db, account, &period, View::Balance, Some("1 month"))
        .await
        .expect("the balance series is built");
    let first = series.values().first().expect("the series has points");
    assert_eq!(
        first.value.amount(),
        dec("400000"),
        "series.values.first.value.amount"
    );
    assert_eq!(
        min_balance_date(&app.db, account).await,
        Some(start_date),
        "account.balances.minimum(:date)"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a new loan keeps its entered current balance"
#[tokio::test]
async fn a_new_loan_keeps_its_entered_current_balance() {
    let app = SignedIn::admin().await;
    let account = create_loan(&app, Some(date(2020, 1, 15)), "400000", years_ago(2)).await;
    materialize(&app.db, account).await;

    let today_entry: Option<rust_decimal::Decimal> = sqlx::query_scalar(
        "SELECT amount FROM entries \
          WHERE account_id = $1 AND entryable_type = 'Valuation' AND date = $2 LIMIT 1",
    )
    .bind(account)
    .bind(today())
    .fetch_optional(&*app.db)
    .await
    .expect("the valuation is read");
    let today_entry = today_entry.expect("assert_not_nil: a valuation is recorded today");
    assert_eq!(today_entry, dec("399600"), "today.amount");

    let balance: Option<rust_decimal::Decimal> =
        sqlx::query_scalar("SELECT balance FROM balances WHERE account_id = $1 AND date = $2")
            .bind(account)
            .bind(today())
            .fetch_optional(&*app.db)
            .await
            .expect("the balance is read");
    assert_eq!(
        balance,
        Some(dec("399600")),
        "account.balances.find_by(date: Date.current).balance"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a loan without a start date keeps the form's opening date"
#[tokio::test]
async fn a_loan_without_a_start_date_keeps_the_form_s_opening_date() {
    let app = SignedIn::admin().await;
    let opening_balance_date = years_ago(3);
    let account = create_loan(&app, None, "400000", opening_balance_date).await;

    assert_eq!(
        opening_anchor(&app.db, account).await.0,
        opening_balance_date
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a loan with a start date but no original balance keeps the form's opening date"
#[tokio::test]
async fn a_loan_with_a_start_date_but_no_original_balance_keeps_the_form_s_opening_date() {
    let app = SignedIn::admin().await;
    let opening_balance_date = years_ago(3);
    let account = create_loan(&app, Some(date(2020, 1, 15)), "", opening_balance_date).await;

    let (anchor_date, anchor_amount) = opening_anchor(&app.db, account).await;
    assert_eq!(anchor_date, opening_balance_date);
    assert_eq!(anchor_amount, dec("399600"));
}

/// Sure: test/controllers/loans_controller_test.rb: "a loan started on the earliest supported entry date is created with the form's opening date"
#[tokio::test]
async fn a_loan_started_on_the_earliest_supported_entry_date_is_created_with_the_form_s_opening_date()
 {
    let app = SignedIn::admin().await;
    let opening_balance_date = years_ago(3);
    let min_supported_date = years_ago(30);
    let accounts_before = row_count(&app.db, "accounts").await;

    let account = create_loan(
        &app,
        Some(min_supported_date),
        "400000",
        opening_balance_date,
    )
    .await;

    assert_eq!(
        row_count(&app.db, "accounts").await,
        accounts_before + 1,
        "Account.count"
    );
    assert_eq!(
        opening_anchor(&app.db, account).await.0,
        opening_balance_date
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a loan started today has its opening anchor today and no reconciliation"
#[tokio::test]
async fn a_loan_started_today_has_its_opening_anchor_today_and_no_reconciliation() {
    let app = SignedIn::admin().await;
    let account = create_loan(&app, Some(today()), "400000", years_ago(2)).await;

    let valuations = valuation_entries(&app.db, account).await;
    assert_eq!(valuations.len(), 1, "valuations.count");
    assert_eq!(valuations[0].0, today(), "valuations.first.date");
    assert_eq!(valuations[0].1, dec("400000"), "valuations.first.amount");
    assert_eq!(
        valuations[0].2, "opening_anchor",
        "valuations.first.entryable.kind"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "updates with loan details"
#[tokio::test]
async fn updates_with_loan_details() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;
    let accounts_before = row_count(&app.db, "accounts").await;
    let loans_before = row_count(&app.db, "loans").await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                ("account[name]", "Updated Loan"),
                ("account[balance]", "45000"),
                ("account[currency]", "USD"),
                ("account[institution_name]", "Updated Bank"),
                ("account[institution_domain]", "updatedbank.example"),
                ("account[notes]", "Updated loan notes"),
                ("account[accountable_type]", "Loan"),
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][subtype]", "auto"),
                ("account[accountable_attributes][interest_rate]", "4.5"),
                ("account[accountable_attributes][term_months]", "48"),
                ("account[accountable_attributes][rate_type]", "fixed"),
                ("account[accountable_attributes][initial_balance]", "48000"),
            ]),
        )
        .await;

    assert_eq!(
        row_count(&app.db, "accounts").await,
        accounts_before,
        "Account.count is unchanged"
    );
    assert_eq!(
        row_count(&app.db, "loans").await,
        loans_before,
        "Loan.count is unchanged"
    );
    let (name, balance, institution_name, institution_domain, notes): (
        String,
        rust_decimal::Decimal,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT name, balance, institution_name, institution_domain, notes FROM accounts WHERE id = $1",
    )
    .bind(account)
    .fetch_one(&*app.db)
    .await
    .expect("the account is read");
    assert_eq!(name, "Updated Loan");
    assert_eq!(balance, dec("45000"));
    assert_eq!(institution_name.as_deref(), Some("Updated Bank"));
    assert_eq!(institution_domain.as_deref(), Some("updatedbank.example"));
    assert_eq!(notes.as_deref(), Some("Updated loan notes"));
    let loan = stored_loan(&app.db, account).await;
    assert_eq!(loan.subtype.as_deref(), Some("auto"));
    assert_eq!(loan.interest_rate, Some(dec("4.5")));
    assert_eq!(loan.term_months, Some(48));
    assert_eq!(loan.rate_type.as_deref(), Some("fixed"));
    assert_eq!(loan.initial_balance, Some(dec("48000")));

    assert_eq!(
        location(&response),
        format!("/accounts/{account}"),
        "assert_redirected_to @account"
    );
    assert_eq!(
        flash_notice(&response).as_deref(),
        Some("Loan account updated")
    );
    assert!(
        sync_requests(&app.db, account).await >= 1,
        "assert_enqueued_with job: SyncJob"
    );
}

/// The rate schedule snapshot the edit form of `account` carries (`@account.loan.rate_schedule_snapshot`).
async fn stored_snapshot(db: &Db, account: Uuid) -> String {
    RateChangeForm::new(stored_loan(db, account).await).rate_schedule_snapshot()
}

/// The balance column of `account` (`@account.reload.balance`).
async fn balance_of(db: &Db, account: Uuid) -> rust_decimal::Decimal {
    sqlx::query_scalar("SELECT balance FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("the balance is read")
}

/// The name column of `account` (`@account.reload.name`).
async fn name_of(db: &Db, account: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("the name is read")
}

/// Sets `account` to a variable loan drawn down on 2026-01-01 with one recorded change, the fixture
/// the rate-change form tests start from.
async fn variable_loan_with_one_change(db: &Db, account: Uuid) {
    edit_loan(db, account, |loan| {
        loan.rate_type = Some("variable".to_string());
        loan.start_date = Some(date(2026, 1, 1));
        loan.variable_rate_schedule = json!({ "2026-04-01": "7.25" });
    })
    .await;
}

/// Sure: test/controllers/loans_controller_test.rb: "records rate changes and an origination date submitted through the form"
#[tokio::test]
async fn records_rate_changes_and_an_origination_date_submitted_through_the_form() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;

    app.patch(
        &format!("/loans/{account}"),
        &form(&[
            (
                "account[accountable_attributes][id]",
                loan_id.to_string().as_str(),
            ),
            ("account[accountable_attributes][rate_type]", "variable"),
            ("account[accountable_attributes][start_date]", "2024-03-15"),
            (
                "account[accountable_attributes][rate_schedule_snapshot]",
                snapshot.as_str(),
            ),
            (
                "account[accountable_attributes][rate_changes][][effective_date]",
                "2026-04-01",
            ),
            (
                "account[accountable_attributes][rate_changes][][rate]",
                "7.25",
            ),
            (
                "account[accountable_attributes][rate_changes][][effective_date]",
                "2026-10-01",
            ),
            (
                "account[accountable_attributes][rate_changes][][rate]",
                "6.5",
            ),
            (
                "account[accountable_attributes][rate_changes][][effective_date]",
                "",
            ),
            ("account[accountable_attributes][rate_changes][][rate]", ""),
        ]),
    )
    .await;

    let loan = stored_loan(&app.db, account).await;
    assert_eq!(
        loan.variable_rate_schedule,
        json!({ "2026-04-01": "7.25", "2026-10-01": "6.5" }),
        "the wholly blank sentinel row must be dropped rather than persisted or raising"
    );
    assert_eq!(loan.start_date, Some(date(2024, 3, 15)));
    assert_eq!(loan.origination_date(), Some(date(2024, 3, 15)));
}

/// Sure: test/controllers/loans_controller_test.rb: "the edit form keeps a provider-written rate type as the selected option"
#[tokio::test]
async fn the_edit_form_keeps_a_provider_written_rate_type_as_the_selected_option() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("arm".to_string());
    })
    .await;

    let response = app.get(&format!("/loans/{account}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            "select[name='account[accountable_attributes][rate_type]'] option[value='arm'][selected]"
        ),
        1,
        "the provider's rate type must be the selected option"
    );
    assert_eq!(
        count(
            &html,
            "select[name='account[accountable_attributes][rate_type]'] option[value='fixed']"
        ),
        1
    );
    assert_eq!(
        count(&html, "[data-loan-rate-changes-fixed-type-value='fixed']"),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the term input declares the range a schedule can be built for"
#[tokio::test]
async fn the_term_input_declares_the_range_a_schedule_can_be_built_for() {
    let app = SignedIn::admin().await;
    let account = loan_account();

    let response = app.get(&format!("/loans/{account}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let selector = format!(
        "input[name='account[accountable_attributes][term_months]'][min='1'][max='{MAX_PERIODS}']"
    );
    assert_eq!(count(&html, &selector), 1);
}

/// Sure: test/controllers/loans_controller_test.rb: "a half-filled rate change is rejected rather than silently dropped"
#[tokio::test]
async fn a_half_filled_rate_change_is_rejected_rather_than_silently_dropped() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][rate_type]", "variable"),
                (
                    "account[accountable_attributes][rate_schedule_snapshot]",
                    snapshot.as_str(),
                ),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "",
                ),
                ("account[accountable_attributes][rate_changes][][rate]", "9"),
            ]),
        )
        .await;

    // Asserted on the response, not on a Loan rebuilt in the test: a redirect
    // with the schedule untouched would otherwise pass.
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        stored_schedule(&app.db, account).await,
        json!({ "2026-04-01": "7.25" }),
        "a rejected submission must not alter the persisted schedule"
    );
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            "input[name='account[accountable_attributes][rate_changes][][rate]'][value='9']"
        ),
        1,
        "the typed row comes back so the form can redisplay it"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "submitting only the blank sentinel clears the schedule"
#[tokio::test]
async fn submitting_only_the_blank_sentinel_clears_the_schedule() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;

    // The sentinel is a bare `rate_changes[]=` with no value, which Rack parses
    // as "" and strong parameters drop, so the writer receives an empty array.
    app.patch(
        &format!("/loans/{account}"),
        &form(&[
            (
                "account[accountable_attributes][id]",
                loan_id.to_string().as_str(),
            ),
            ("account[accountable_attributes][rate_type]", "variable"),
            (
                "account[accountable_attributes][rate_schedule_snapshot]",
                snapshot.as_str(),
            ),
            ("account[accountable_attributes][rate_changes][]", ""),
        ]),
    )
    .await;

    assert_eq!(
        stored_schedule(&app.db, account).await,
        json!({}),
        "assert_empty: the schedule is cleared"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "an invalid row is rejected even when nothing else on the loan changed"
#[tokio::test]
async fn an_invalid_row_is_rejected_even_when_nothing_else_on_the_loan_changed() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][rate_type]", "variable"),
                (
                    "account[accountable_attributes][rate_schedule_snapshot]",
                    snapshot.as_str(),
                ),
                ("account[accountable_attributes][rate_changes][]", ""),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "2026-04-01",
                ),
                (
                    "account[accountable_attributes][rate_changes][][rate]",
                    "7.25",
                ),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "",
                ),
                ("account[accountable_attributes][rate_changes][][rate]", "9"),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            "input[name='account[accountable_attributes][rate_changes][][rate]'][value='9']"
        ),
        1,
        "the typed row must come back for correction"
    );
    assert_eq!(
        stored_schedule(&app.db, account).await,
        json!({ "2026-04-01": "7.25" })
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a fixed loan's retained rate changes survive switching to variable and saving"
#[tokio::test]
async fn a_fixed_loan_s_retained_rate_changes_survive_switching_to_variable_and_saving() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("fixed".to_string());
        loan.start_date = Some(date(2026, 1, 1));
        loan.variable_rate_schedule = json!({ "2026-04-01": "7.25" });
    })
    .await;

    let response = app.get(&format!("/loans/{account}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=rows] [data-rate-change-row]"
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=rows] input[disabled][value='2026-04-01']"
        ),
        1,
        "retained rows are disabled while the loan is fixed, so they are not submitted"
    );

    // What the browser sends after the select is flipped to variable and the
    // inputs are enabled: the sentinel and the row it rendered.
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;
    app.patch(
        &format!("/loans/{account}"),
        &form(&[
            (
                "account[accountable_attributes][id]",
                loan_id.to_string().as_str(),
            ),
            ("account[accountable_attributes][rate_type]", "variable"),
            (
                "account[accountable_attributes][rate_schedule_snapshot]",
                snapshot.as_str(),
            ),
            ("account[accountable_attributes][rate_changes][]", ""),
            (
                "account[accountable_attributes][rate_changes][][effective_date]",
                "2026-04-01",
            ),
            (
                "account[accountable_attributes][rate_changes][][rate]",
                "7.25",
            ),
        ]),
    )
    .await;

    let loan = stored_loan(&app.db, account).await;
    assert_eq!(loan.variable_rate_schedule, json!({ "2026-04-01": "7.25" }));
    assert_eq!(loan.rate_type.as_deref(), Some("variable"));
}

/// Sure: test/controllers/loans_controller_test.rb: "the edit form of a fixed loan disables the whole rate-change section server-side"
#[tokio::test]
async fn the_edit_form_of_a_fixed_loan_disables_the_whole_rate_change_section_server_side() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    edit_loan(&app.db, account, |loan| {
        loan.rate_type = Some("fixed".to_string());
        loan.start_date = Some(date(2026, 1, 1));
        loan.variable_rate_schedule = json!({ "2026-04-01": "7.25" });
    })
    .await;

    let html = body(app.get(&format!("/loans/{account}/edit")).await).await;

    assert_eq!(
        count(&html, "[data-loan-rate-changes-target=section][hidden]"),
        1
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=section] input[name='account[accountable_attributes][rate_changes][]'][disabled]"
        ),
        1,
        "the sentinel must be disabled too, or a no-JS save clears the schedule"
    );
    // The <template> clone is inert and is left enabled; only rendered rows and
    // the add button are submittable.
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=rows] input:not([disabled])"
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=rows] button:not([disabled])"
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=section] button[data-action='loan-rate-changes#add']:not([disabled])"
        ),
        0
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a variable loan's edit form enables the rate-change section server-side"
#[tokio::test]
async fn a_variable_loan_s_edit_form_enables_the_rate_change_section_server_side() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;

    let html = body(app.get(&format!("/loans/{account}/edit")).await).await;

    assert_eq!(
        count(&html, "[data-loan-rate-changes-target=section][hidden]"),
        0
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=rows] input[disabled]"
        ),
        0
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=section] input[name='account[accountable_attributes][rate_changes][]']:not([disabled])"
        ),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the rate changes sit in a collapsed disclosure and the loan fields are spaced"
#[tokio::test]
async fn the_rate_changes_sit_in_a_collapsed_disclosure_and_the_loan_fields_are_spaced() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;

    let html = body(app.get(&format!("/loans/{account}/edit")).await).await;

    let summary = "[data-loan-rate-changes-target=section] details:not([open]) > summary";
    let label = ui::i18n::t("loans.form.rate_changes");
    assert!(
        texts(&html, summary)
            .iter()
            .any(|text| text.contains(label.as_str())),
        "the rate changes open from a collapsed disclosure"
    );
    assert_eq!(
        count(
            &html,
            "[data-loan-rate-changes-target=section] details [data-loan-rate-changes-target=rows] input[name$='[rate]'][value='7.25']"
        ),
        1
    );
    assert_eq!(
        count(&html, "[data-controller='loan-rate-changes'].space-y-2"),
        1
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "the subtype sits under the balance, above the loan's terms"
#[tokio::test]
async fn the_subtype_sits_under_the_balance_above_the_loan_s_terms() {
    let app = SignedIn::admin().await;
    let account = loan_account();

    let html = body(app.get(&format!("/loans/{account}/edit")).await).await;

    let balance = html.find("name=\"account[balance]\"");
    let subtype = html.find("name=\"account[accountable_attributes][subtype]\"");
    let terms = html.find("name=\"account[accountable_attributes][initial_balance]\"");
    assert!(
        balance.is_some() && subtype.is_some() && terms.is_some(),
        "the balance, subtype and original balance fields must all render"
    );
    assert!(balance < subtype, "the subtype comes after the balance");
    assert!(subtype < terms, "the subtype comes before the loan's terms");
}

/// Sure: test/controllers/loans_controller_test.rb: "a half-filled rate change on create re-renders the form instead of the error page"
#[tokio::test]
async fn a_half_filled_rate_change_on_create_re_renders_the_form_instead_of_the_error_page() {
    let app = SignedIn::admin().await;
    let accounts_before = row_count(&app.db, "accounts").await;
    let loans_before = row_count(&app.db, "loans").await;

    let response = app
        .post(
            "/loans",
            &form(&[
                ("account[name]", "Bad Loan"),
                ("account[balance]", "50000"),
                ("account[currency]", "USD"),
                ("account[accountable_type]", "Loan"),
                ("account[accountable_attributes][rate_type]", "variable"),
                ("account[accountable_attributes][interest_rate]", "6"),
                ("account[accountable_attributes][term_months]", "12"),
                ("account[accountable_attributes][initial_balance]", "50000"),
                ("account[accountable_attributes][rate_changes][]", ""),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "",
                ),
                ("account[accountable_attributes][rate_changes][][rate]", "9"),
            ]),
        )
        .await;

    assert_eq!(
        row_count(&app.db, "accounts").await,
        accounts_before,
        "Account.count"
    );
    assert_eq!(
        row_count(&app.db, "loans").await,
        loans_before,
        "Loan.count"
    );
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(response).await;
    assert_eq!(
        count(&html, "form[action='/loans']"),
        1,
        "the new-loan form comes back"
    );
    assert_eq!(
        count(
            &html,
            "input[name='account[accountable_attributes][rate_changes][][rate]'][value='9']"
        ),
        1
    );
    assert!(
        html.contains("effective date and a rate"),
        "the rate change error is shown"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a rejected update does not persist the balance change submitted with it"
#[tokio::test]
async fn a_rejected_update_does_not_persist_the_balance_change_submitted_with_it() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;
    let balance_before = balance_of(&app.db, account).await;
    let entries_before = row_count(&app.db, "entries").await;
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                (
                    "account[balance]",
                    (balance_before - dec("10000")).to_string().as_str(),
                ),
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][rate_type]", "variable"),
                (
                    "account[accountable_attributes][rate_schedule_snapshot]",
                    snapshot.as_str(),
                ),
                ("account[accountable_attributes][rate_changes][]", ""),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "2026-04-01",
                ),
                (
                    "account[accountable_attributes][rate_changes][][rate]",
                    "7.25",
                ),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "",
                ),
                ("account[accountable_attributes][rate_changes][][rate]", "9"),
            ]),
        )
        .await;

    assert_eq!(
        row_count(&app.db, "entries").await,
        entries_before,
        "Entry.count"
    );
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        balance_of(&app.db, account).await,
        balance_before,
        "the balance half of a rejected form must not commit"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a successful balance update saves the other submitted values"
#[tokio::test]
async fn a_successful_balance_update_saves_the_other_submitted_values() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let balance_before = balance_of(&app.db, account).await;
    let updated_balance = balance_before - dec("10000");
    let loan_id = stored_loan(&app.db, account).await.id;

    let response = app
        .patch(
            &format!("/loans/{account}"),
            &form(&[
                ("account[name]", "Updated loan name"),
                ("account[balance]", updated_balance.to_string().as_str()),
                (
                    "account[accountable_attributes][id]",
                    loan_id.to_string().as_str(),
                ),
                ("account[accountable_attributes][interest_rate]", "7.25"),
            ]),
        )
        .await;

    assert_eq!(
        location(&response),
        format!("/accounts/{account}"),
        "assert_redirected_to account_path(@account)"
    );
    assert_eq!(balance_of(&app.db, account).await, updated_balance);
    assert_eq!(name_of(&app.db, account).await, "Updated loan name");
    assert_eq!(
        stored_loan(&app.db, account).await.interest_rate,
        Some(dec("7.25"))
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "a rejected create with the method-select step still renders"
#[tokio::test]
async fn a_rejected_create_with_the_method_select_step_still_renders() {
    let app = SignedIn::admin().await;

    let response = app
        .post(
            "/loans?step=method_select",
            &form(&[
                ("account[name]", "Bad Loan"),
                ("account[balance]", "50000"),
                ("account[currency]", "USD"),
                ("account[accountable_type]", "Loan"),
                ("account[accountable_attributes][rate_type]", "variable"),
                ("account[accountable_attributes][interest_rate]", "6"),
                ("account[accountable_attributes][term_months]", "12"),
                ("account[accountable_attributes][initial_balance]", "50000"),
                ("account[accountable_attributes][rate_changes][]", ""),
                (
                    "account[accountable_attributes][rate_changes][][effective_date]",
                    "",
                ),
                ("account[accountable_attributes][rate_changes][][rate]", "9"),
            ]),
        )
        .await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// Sure: test/controllers/loans_controller_test.rb: "the rate-change controls are design-system buttons"
#[tokio::test]
async fn the_rate_change_controls_are_design_system_buttons() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;

    let html = body(app.get(&format!("/loans/{account}/edit")).await).await;

    assert!(
        has_text(
            &html,
            "button[data-action='loan-rate-changes#add'] span",
            &ui::i18n::t("loans.form.rate_change_add"),
        ),
        "the add control is a design-system button with its label"
    );
    assert!(
        has_text(
            &html,
            "[data-rate-change-row] button[data-action='loan-rate-changes#remove'] span",
            &ui::i18n::t("loans.form.rate_change_remove"),
        ),
        "the remove control is a design-system button with its label"
    );
}

/// Sure: test/controllers/loans_controller_test.rb: "each rate-change input is a labelled form field without an id"
#[tokio::test]
async fn each_rate_change_input_is_a_labelled_form_field_without_an_id() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    variable_loan_with_one_change(&app.db, account).await;

    let response = app.get(&format!("/loans/{account}/edit")).await;

    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    let rows = "[data-loan-rate-changes-target=rows] [data-rate-change-row]";
    assert_eq!(count(&html, &format!("{rows} .form-field label")), 2);
    assert_eq!(
        count(
            &html,
            &format!("{rows} .form-field label input[type=date][value='2026-04-01']")
        ),
        1
    );
    assert_eq!(
        count(
            &html,
            &format!("{rows} .form-field label input[type=number][value='7.25']")
        ),
        1
    );
    assert!(has_text(
        &html,
        &format!("{rows} .form-field__label"),
        &ui::i18n::t("loans.form.rate_change_effective_date"),
    ));
    assert!(has_text(
        &html,
        &format!("{rows} .form-field__label"),
        &ui::i18n::t("loans.form.rate_change_rate"),
    ));
    // Unscoped on purpose: the <template> copy is the one every added row clones.
    assert_eq!(count(&html, "[data-rate-change-row] input[id]"), 0);
}

/// Whether `SELECT ... FOR UPDATE NOWAIT` on the row can take its lock now (SQLSTATE 55P03 means
/// another transaction holds it).
async fn row_is_unlocked(db: &Db, table: &'static str, id: Uuid) -> bool {
    let sql = format!("SELECT id FROM {table} WHERE id = $1 FOR UPDATE NOWAIT");
    match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(db)
        .await
    {
        Ok(_) => true,
        Err(error) => {
            assert_eq!(
                error.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("55P03"),
                "only a held lock may refuse the NOWAIT: {error}"
            );
            false
        }
    }
}

/// Sure: test/controllers/loans_controller_locking_test.rb: "all rejected update forms render after account and loan locks are released"
///
/// Sure renders the form inside a notification subscriber that takes both locks `NOWAIT` from
/// another connection; here the locks are tried once the 422 has been answered, which holds only if
/// the request's transaction ended before the response was built.
#[tokio::test]
async fn all_rejected_update_forms_render_after_account_and_loan_locks_are_released() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;
    let snapshot = stored_snapshot(&app.db, account).await;
    let rate_changes = "account[accountable_attributes][rate_changes][]";
    let snapshot_key = "account[accountable_attributes][rate_schedule_snapshot]";
    let submissions: Vec<Vec<(&str, &str)>> = vec![
        // `{ rate_changes: [] }`: no snapshot.
        vec![(rate_changes, "")],
        // `{ rate_schedule_snapshot: "[]", rate_changes: [] }`: a snapshot that is not the schedule.
        vec![(snapshot_key, "[]"), (rate_changes, "")],
        // A half-filled row.
        vec![
            (snapshot_key, snapshot.as_str()),
            (
                "account[accountable_attributes][rate_changes][][effective_date]",
                "",
            ),
            ("account[accountable_attributes][rate_changes][][rate]", "9"),
        ],
    ];

    for pairs in submissions {
        let response = app
            .patch(&format!("/loans/{account}"), &form(pairs.as_slice()))
            .await;

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            row_is_unlocked(&app.db, "accounts", account).await,
            "the account row is free after {pairs:?}"
        );
        assert!(
            row_is_unlocked(&app.db, "loans", loan_id).await,
            "the loan row is free after {pairs:?}"
        );
    }
}

/// The account edit and the loan write share one transaction (Sure's `with_schedule_lock`), so a loan
/// the lock reveals to be invalid rolls the account's own fields back with it. The request blocks on
/// the account row, another writer commits an invalid start date to the loan, and the request then
/// reads the loan under its lock and refuses.
#[tokio::test]
async fn a_loan_refused_under_the_lock_rolls_back_the_account_fields_submitted_with_it() {
    let app = SignedIn::admin().await;
    let account = loan_account();
    let loan_id = stored_loan(&app.db, account).await.id;
    let name_before = name_of(&app.db, account).await;
    let balance_before = balance_of(&app.db, account).await;
    let entries_before = row_count(&app.db, "entries").await;

    let mut writer = begin_schedule_write(&app.db, account, loan_id)
        .await
        .expect("the schedule lock is taken");
    let path = format!("/loans/{account}");
    let new_balance = (balance_before - dec("1000")).to_string();
    let submitted = form(&[
        ("account[name]", "Renamed under lock"),
        ("account[balance]", new_balance.as_str()),
    ]);
    let request = app.patch(&path, &submitted);
    let writer_commits = async {
        // Long enough for the request to have read the loan and reached the account row's lock.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        sqlx::query("UPDATE loans SET start_date = $1 WHERE id = $2")
            .bind(today() + chrono::Duration::days(30))
            .bind(loan_id)
            .execute(&mut *writer)
            .await
            .expect("the writer moves the start date into the future");
        writer.commit().await.expect("the writer commits");
    };

    let (response, ()) = tokio::join!(request, writer_commits);

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(name_of(&app.db, account).await, name_before);
    assert_eq!(balance_of(&app.db, account).await, balance_before);
    assert_eq!(row_count(&app.db, "entries").await, entries_before);
    assert!(row_is_unlocked(&app.db, "accounts", account).await);
    assert!(row_is_unlocked(&app.db, "loans", loan_id).await);
}

/// Posts a loan whose opening valuation Entry's own validation refuses: its date is not after
/// `Entry.min_supported_date`. Sure's two tests of a late create failure stub the opening balance
/// manager to raise; a date the validation refuses is the same failure without a stub.
async fn post_loan_with_refused_opening_valuation(app: &SignedIn, name: &str, nested: bool) {
    let opening = years_ago(31).to_string();
    let mut pairs = vec![
        ("account[name]", name),
        ("account[balance]", "50000"),
        ("account[currency]", "USD"),
        ("account[accountable_type]", "Loan"),
        ("account[opening_balance_date]", opening.as_str()),
    ];
    if nested {
        pairs.extend([
            ("account[accountable_attributes][rate_type]", "fixed"),
            ("account[accountable_attributes][interest_rate]", "6"),
            ("account[accountable_attributes][term_months]", "12"),
            ("account[accountable_attributes][initial_balance]", "50000"),
        ]);
    }
    let accounts_before = row_count(&app.db, "accounts").await;

    let response = app.post("/loans", &form(pairs.as_slice())).await;

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        row_count(&app.db, "accounts").await,
        accounts_before,
        "Account.count"
    );
    let html = body(response).await;
    assert_eq!(count(&html, "form[action='/loans']"), 1);
    assert_eq!(
        count(
            &html,
            &format!("input[name='account[name]'][value='{name}']")
        ),
        1,
        "what was typed comes back for correction"
    );
    if nested {
        assert_eq!(
            count(
                &html,
                "input[name='account[accountable_attributes][interest_rate]'][value='6']"
            ),
            1
        );
    } else {
        assert!(
            count(
                &html,
                "input[name='account[accountable_attributes][interest_rate]']"
            ) >= 1,
            "the loan's own fields are rendered even though the form sent none"
        );
    }
}

/// Sure: test/controllers/loans_controller_test.rb: "a create that fails on the opening valuation still re-renders the form"
#[tokio::test]
async fn a_create_that_fails_on_the_opening_valuation_still_re_renders_the_form() {
    let app = SignedIn::admin().await;

    post_loan_with_refused_opening_valuation(&app, "Loan With Bad Anchor", true).await;
}

/// Sure: test/controllers/loans_controller_test.rb: "a late create failure renders the loan's fields even when the form sent none"
#[tokio::test]
async fn a_late_create_failure_renders_the_loan_s_fields_even_when_the_form_sent_none() {
    let app = SignedIn::admin().await;

    post_loan_with_refused_opening_valuation(&app, "Loan Without Nested Attributes", false).await;
}

/// Sure's `setup` of `loans_controller_locking_test.rb`: a variable loan the provider has not yet
/// touched, with no entries.
async fn locking_loan(db: &Db) -> (Uuid, Uuid) {
    let attrs = LoanAttrs {
        rate_type: Some("variable".to_string()),
        interest_rate: Some(dec("6")),
        start_date: Some(date(2024, 1, 1)),
        variable_rate_schedule: json!({ "2026-01-01": "7" }),
        ..LoanAttrs::default()
    };
    let account = create_loan_account_with(
        db,
        dylan_family(),
        "Loan rendering",
        "USD",
        dec("100000"),
        &attrs,
    )
    .await;
    let loan_id = stored_loan(db, account).await.id;
    (account, loan_id)
}

/// What Sure's `with_concurrent_account_update` commits from another connection: the account
/// columns, and the schedule a provider writes (`enrich_attributes` with `redbark` as the source).
struct ProviderUpdate<'a> {
    balance: &'a str,
    currency: Option<&'a str>,
    notes: Option<&'a str>,
}

/// Runs `request` while another writer holds the account and loan rows, then commits `update` from
/// that connection once the request has loaded them and is waiting on the lock.
async fn with_concurrent_account_update<T>(
    app: &SignedIn,
    account: Uuid,
    loan_id: Uuid,
    update: ProviderUpdate<'_>,
    request: impl std::future::Future<Output = T>,
) -> T {
    let mut writer = begin_schedule_write(&app.db, account, loan_id)
        .await
        .expect("the schedule lock is taken");
    let writer_commits = async {
        // Long enough for the request to have read the account and loan and reached the row lock.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        sqlx::query(
            "UPDATE accounts SET balance = $2::numeric, currency = COALESCE($3, currency), \
                    notes = COALESCE($4, notes), \
                    locked_attributes = CASE WHEN $4 IS NULL THEN locked_attributes \
                                             ELSE jsonb_build_object('notes', now()::text) END \
              WHERE id = $1",
        )
        .bind(account)
        .bind(update.balance)
        .bind(update.currency)
        .bind(update.notes)
        .execute(&mut *writer)
        .await
        .expect("the provider updates the account");
        sqlx::query("UPDATE loans SET variable_rate_schedule = $2 WHERE id = $1")
            .bind(loan_id)
            .bind(json!({ "2026-01-01": "7", "2026-02-01": "8" }))
            .execute(&mut *writer)
            .await
            .expect("the provider writes the schedule");
        writer.commit().await.expect("the provider commits");
    };
    let (response, ()) = tokio::join!(request, writer_commits);
    response
}

/// The rate schedule snapshot field of a 422 form.
fn rendered_snapshot(html: &str) -> String {
    first_attr(
        html,
        "input[name='account[accountable_attributes][rate_schedule_snapshot]']",
        "value",
    )
    .expect("the form carries the snapshot")
}

/// Sure: test/controllers/loans_controller_locking_test.rb: "a balance edit compares with the account committed before the lock"
#[tokio::test]
async fn a_balance_edit_compares_with_the_account_committed_before_the_lock() {
    let app = SignedIn::admin().await;
    let (account, loan_id) = locking_loan(&app.db).await;
    let snapshot = stored_snapshot(&app.db, account).await;
    let rate_changes = "account[accountable_attributes][rate_changes][]";
    let path = format!("/loans/{account}");
    let submitted = form(&[
        ("account[name]", "Edited loan"),
        ("account[balance]", "100000"),
        (
            "account[accountable_attributes][rate_schedule_snapshot]",
            snapshot.as_str(),
        ),
        (
            "account[accountable_attributes][rate_changes][][effective_date]",
            "2026-03-01",
        ),
        ("account[accountable_attributes][rate_changes][][rate]", "9"),
        (rate_changes, ""),
    ]);

    let response = with_concurrent_account_update(
        &app,
        account,
        loan_id,
        ProviderUpdate {
            balance: "90000",
            currency: Some("EUR"),
            notes: Some("Provider notes"),
        },
        app.patch(&path, &submitted),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), format!("/accounts/{account}"));
    assert_eq!(balance_of(&app.db, account).await, dec("100000"));
    assert_eq!(name_of(&app.db, account).await, "Edited loan");
    let (notes, locked, currency): (Option<String>, Option<Value>, String) =
        sqlx::query_as("SELECT notes, locked_attributes, currency FROM accounts WHERE id = $1")
            .bind(account)
            .fetch_one(&*app.db)
            .await
            .expect("the account is read");
    assert_eq!(notes.as_deref(), Some("Provider notes"));
    assert!(
        locked.is_some_and(|attributes| attributes.get("notes").is_some()),
        "the notes lock the provider set is kept"
    );
    assert_eq!(currency, "EUR");
    let entry_currencies: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT currency FROM entries WHERE account_id = $1")
            .bind(account)
            .fetch_all(&*app.db)
            .await
            .expect("entry currencies");
    assert_eq!(entry_currencies, ["EUR"]);
    assert_eq!(
        stored_schedule(&app.db, account).await,
        json!({ "2026-02-01": "8", "2026-03-01": "9.0" })
    );
}

/// Sure: test/controllers/loans_controller_locking_test.rb: "a balance already committed before the lock does not create another valuation"
#[tokio::test]
async fn a_balance_already_committed_before_the_lock_does_not_create_another_valuation() {
    let app = SignedIn::admin().await;
    let (account, loan_id) = locking_loan(&app.db).await;
    let entries_before = row_count(&app.db, "entries").await;
    let path = format!("/loans/{account}");
    let submitted = form(&[
        ("account[name]", "Edited loan"),
        ("account[balance]", "90000"),
    ]);

    let response = with_concurrent_account_update(
        &app,
        account,
        loan_id,
        ProviderUpdate {
            balance: "90000",
            currency: None,
            notes: None,
        },
        app.patch(&path, &submitted),
    )
    .await;

    assert_eq!(row_count(&app.db, "entries").await, entries_before);
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(balance_of(&app.db, account).await, dec("90000"));
    assert_eq!(name_of(&app.db, account).await, "Edited loan");
}

/// Sure: test/controllers/loans_controller_locking_test.rb: "a failed balance edit preserves the concurrent account and schedule on retry"
#[tokio::test]
async fn a_failed_balance_edit_preserves_the_concurrent_account_and_schedule_on_retry() {
    let app = SignedIn::admin().await;
    let (account, loan_id) = locking_loan(&app.db).await;
    let snapshot = stored_snapshot(&app.db, account).await;
    let entries_before = row_count(&app.db, "entries").await;
    let path = format!("/loans/{account}");
    let submitted = form(&[
        ("account[name]", "Rejected name"),
        ("account[balance]", "100000"),
        (
            "account[accountable_attributes][rate_schedule_snapshot]",
            snapshot.as_str(),
        ),
        ("account[accountable_attributes][rate_changes][]", ""),
        (
            "account[accountable_attributes][rate_changes][][effective_date]",
            "",
        ),
        ("account[accountable_attributes][rate_changes][][rate]", "9"),
    ]);

    let response = with_concurrent_account_update(
        &app,
        account,
        loan_id,
        ProviderUpdate {
            balance: "90000",
            currency: None,
            notes: Some("Provider notes"),
        },
        app.patch(&path, &submitted),
    )
    .await;

    assert_eq!(row_count(&app.db, "entries").await, entries_before);
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(balance_of(&app.db, account).await, dec("90000"));
    assert_eq!(name_of(&app.db, account).await, "Loan rendering");
    let notes: Option<String> = sqlx::query_scalar("SELECT notes FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(&*app.db)
        .await
        .expect("the notes are read");
    assert_eq!(notes.as_deref(), Some("Provider notes"));
    let expected = json!({ "2026-01-01": "7", "2026-02-01": "8" });
    assert_eq!(stored_schedule(&app.db, account).await, expected);
    let snapshot = rendered_snapshot(&body(response).await);
    assert_eq!(
        serde_json::from_str::<Value>(&snapshot).expect("the snapshot is JSON"),
        expected
    );

    let retry = form(&[
        ("account[balance]", "90000"),
        (
            "account[accountable_attributes][rate_schedule_snapshot]",
            snapshot.as_str(),
        ),
        ("account[accountable_attributes][rate_changes][]", ""),
        (
            "account[accountable_attributes][rate_changes][][effective_date]",
            "2026-01-01",
        ),
        ("account[accountable_attributes][rate_changes][][rate]", "7"),
        (
            "account[accountable_attributes][rate_changes][][effective_date]",
            "2026-02-01",
        ),
        ("account[accountable_attributes][rate_changes][][rate]", "8"),
    ]);
    let response = app.patch(&path, &retry).await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(balance_of(&app.db, account).await, dec("90000"));
    assert_eq!(stored_schedule(&app.db, account).await, expected);
}
