//! Port of `test/views/loans/overview_view_test.rb`: the Overview tab's partial, rendered for one
//! reference date. Each test names the Sure test it follows.

mod common;

use chrono::NaiveDate;
use common::*;
use feat_loans::store::write_loan;
use feat_loans::web::tabs::overview::render_partial;
use kernel::db::Db;
use kernel::test_support::{TestDb, identify};
use rust_decimal::Decimal;
use uuid::Uuid;

fn family_user() -> Uuid {
    identify("family_admin")
}

/// `account.update_column(:balance, balance)`.
async fn set_balance(db: &Db, account: Uuid, balance: Decimal) {
    sqlx::query("UPDATE accounts SET balance = $1 WHERE id = $2")
        .bind(balance)
        .bind(account)
        .execute(db)
        .await
        .expect("the balance is set");
}

/// `account.loan.update!(interest_rate: rate)`.
async fn edit_loan_rate(db: &Db, account: Uuid, rate: Decimal) {
    let mut loan = load_loan(db, dylan_family(), account).await;
    loan.interest_rate = Some(rate);
    write_loan(db, loan.id, &loan, now())
        .await
        .expect("the loan is written");
}

fn ymd(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

/// `Account.create!(family:, name: "Overview Loan", balance: 12_000, currency: "USD", accountable:
/// Loan.create!(subtype: "auto", interest_rate: 0, term_months: 12, rate_type: "fixed", start_date:
/// 2026-01-15, initial_balance: 12_000))`, with preview features on for the family's user.
async fn overview_loan(db: &TestDb) -> Uuid {
    enable_preview_features_for_family(db, dylan_family()).await;
    create_loan_account_with(
        db,
        dylan_family(),
        "Overview Loan",
        "USD",
        Decimal::from(12_000),
        &LoanAttrs {
            subtype: Some("auto".to_string()),
            interest_rate: Some(Decimal::ZERO),
            term_months: Some(12),
            rate_type: Some("fixed".to_string()),
            start_date: Some(date(2026, 1, 15)),
            initial_balance: Some(Decimal::from(12_000)),
            ..LoanAttrs::default()
        },
    )
    .await
}

/// The overview partial for `account` at `as_of`, as the account page renders it for the user.
async fn overview(db: &TestDb, account: Uuid, as_of: NaiveDate) -> String {
    render_partial(
        db,
        dylan_family(),
        Some(family_user()),
        account,
        as_of,
        today(),
    )
    .await
    .expect("the overview renders")
}

/// The text of every `section` whose text contains `needle`, in page order.
fn sections_with(html: &str, needle: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("section").expect("valid selector");
    document
        .select(&selector)
        .map(|section| section.text().collect::<String>())
        .filter(|text| text.contains(needle))
        .collect()
}

/// Sure: test/views/loans/overview_view_test.rb: "the current instalment is the one for the page's date, not the clock's"
#[tokio::test]
async fn the_current_instalment_is_the_one_for_the_page_s_date_not_the_clock_s() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;

    // The page's date decides the instalment; nothing here reads the clock.
    let rendered = overview(&db, account, ymd(2026, 4, 20)).await;

    assert!(
        rendered.contains("Payment 4 ·"),
        "the instalment on the page's date"
    );
    assert!(
        !rendered.contains("Payment 9 ·"),
        "not the one the clock is on"
    );
}

/// Sure: test/views/loans/overview_view_test.rb: "the overview shows the principal and interest paid through its reference date"
#[tokio::test]
async fn the_overview_shows_the_principal_and_interest_paid_through_its_reference_date() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: ymd(2026, 1, 15),
            balance: Decimal::from(12_000),
        },
    )
    .await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::Transaction {
            date: ymd(2026, 2, 15),
            amount: Decimal::from(-1_000),
            currency: None,
        },
    )
    .await;
    set_balance(&db, account, Decimal::from(11_000)).await;

    let rendered = overview(&db, account, ymd(2026, 4, 20)).await;

    let cards = sections_with(&rendered, "Paid so far");
    assert!(!cards.is_empty(), "the paid card is shown");
    assert_eq!(cards.len(), 1);
    assert!(cards[0].contains("April 20, 2026"));
    assert!(cards[0].contains("Principal + interest"));
    assert!(cards[0].contains("$1,000.00"), "the principal paid so far");
    assert!(
        cards[0].contains("$0.00"),
        "no interest on an interest-free loan"
    );
    assert!(
        rendered.contains("md:grid-cols-3"),
        "three cards share the full width"
    );
}

/// Sure: test/views/loans/overview_view_test.rb: "the overview marks fallback interest as estimated"
#[tokio::test]
async fn the_overview_marks_fallback_interest_as_estimated() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;
    edit_loan_rate(&db, account, Decimal::from(5)).await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::CurrentAnchor {
            date: ymd(2026, 1, 15),
            balance: Decimal::from(11_000),
        },
    )
    .await;

    let rendered = overview(&db, account, ymd(2026, 4, 20)).await;

    let cards = sections_with(&rendered, "Paid so far");
    assert!(!cards.is_empty(), "the paid card is shown");
    assert!(cards[0].contains("Interest is estimated from the schedule."));
}

/// Sure: test/views/loans/overview_view_test.rb: "the overview marks the paid card incomplete when a payment cannot be converted"
#[tokio::test]
async fn the_overview_marks_the_paid_card_incomplete_when_a_payment_cannot_be_converted() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: ymd(2026, 1, 15),
            balance: Decimal::from(12_000),
        },
    )
    .await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::Transaction {
            date: ymd(2026, 2, 15),
            amount: Decimal::from(-1_000),
            currency: None,
        },
    )
    .await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::Transaction {
            date: ymd(2026, 2, 15),
            amount: Decimal::from(-100),
            currency: Some("EUR"),
        },
    )
    .await;
    set_balance(&db, account, Decimal::from(11_000)).await;

    let rendered = overview(&db, account, ymd(2026, 4, 20)).await;

    let cards = sections_with(&rendered, "Paid so far");
    assert!(!cards.is_empty(), "the paid card is shown");
    assert!(cards[0].contains("could not be converted"));
}

/// Sure: test/views/loans/overview_view_test.rb: "the overview hides the paid card when nothing has been paid"
#[tokio::test]
async fn the_overview_hides_the_paid_card_when_nothing_has_been_paid() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: ymd(2026, 1, 15),
            balance: Decimal::from(12_000),
        },
    )
    .await;

    let rendered = overview(&db, account, ymd(2026, 1, 15)).await;

    assert!(!rendered.contains("Paid so far"));
    assert!(
        rendered.contains("md:grid-cols-2"),
        "two cards do not leave a gap"
    );
    assert!(!rendered.contains("md:grid-cols-3"));
}

/// Sure: test/views/loans/overview_view_test.rb: "a member with preview off does not see the paid card"
#[tokio::test]
async fn a_member_with_preview_off_does_not_see_the_paid_card() {
    let db = fixture_db().await;
    let account = overview_loan(&db).await;
    sqlx::query(
        "UPDATE users SET preferences = COALESCE(preferences, '{}'::jsonb) \
           || '{\"preview_features_enabled\": false}'::jsonb WHERE id = $1",
    )
    .bind(family_user())
    .execute(&*db)
    .await
    .expect("preview features turned off");
    add_entry(
        &db,
        account,
        "USD",
        &Ent::OpeningAnchor {
            date: ymd(2026, 1, 15),
            balance: Decimal::from(12_000),
        },
    )
    .await;
    add_entry(
        &db,
        account,
        "USD",
        &Ent::Transaction {
            date: ymd(2026, 2, 15),
            amount: Decimal::from(-1_000),
            currency: None,
        },
    )
    .await;

    let rendered = overview(&db, account, ymd(2026, 4, 20)).await;

    assert!(!rendered.contains("Paid so far"));
    assert!(rendered.contains("md:grid-cols-2"));
}
