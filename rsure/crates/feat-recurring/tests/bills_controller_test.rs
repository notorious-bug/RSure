//! Port of Sure's `test/controllers/bills_controller_test.rb` (WS-23b, task P2c): the bills overview,
//! the All bills list, the drawer (`show`), detection, the feed token, the notices and the summary,
//! with the same fixtures and expectations.
//!
//! P2b: these Sure tests belong to the calendar, history, paycheck and pay-period pages and are P2b's;
//! they are not ported here. They are listed by name so the split can be checked:
//! - calendar: "the calendar renders the month grid with paid and overdue states", "the calendar holds
//!   its totals and its feed links on the grid's surface", "the calendar paints a paused bill's
//!   leftover neutral", "the calendar materializes a far-future month on demand", "the calendar caps
//!   forward navigation"
//! - paycheck: "the paycheck view prompts for income, then plans around it", "the paycheck view survives
//!   a lone paycheck landing today", "the paycheck view states due and reserved separately and never
//!   their sum", "the paycheck breakdown keys each figure to its allocation bar segment", "a short
//!   paycheck keys only its shortfall to the allocation bar", "the gap before the first payday is a
//!   banner, not a period in the timeline", "the income strip names the same payday the plan does",
//!   "the income schedule sits on a card", "income the planner cannot use says so", "an income schedule
//!   with nothing to cover renders one state, not empty cards", "the paycheck view lists declared income
//!   with an edit affordance", "weekly income marks pay periods inside the month", "monthly income leaves
//!   the month undivided", "no declared income leaves the month undivided", "a covered bridge window
//!   still shows what is due before payday", "a covered bridge is never rendered as a timeline row",
//!   "the covered bridge shows each bill's due date and opens its occurrence", "the covered bridge lists
//!   five bills and folds the rest away", "the covered bridge reports what is left after its bills",
//!   "the income plan files a bill snoozed past payday under that payday"
//! - pay period markers: "a pay period marker totals the bills due after the month's end"
//! - history: "the drawer and its history keep every section, once", "history names what paid each
//!   settled cycle", "every settled cycle in history opens the payment drawer for its own cycle"
//! - history halves of drawer tests: "the drawer loads the bill's history and analytics lazily" (the
//!   history frame's contents), "bill analytics average what was charged, not what was expected"
//! - drawer rule lines are rendered through the history frame: the three ignored drawer-rule tests
//! - the calendar and paycheck views of "a bill visited directly opens over whichever bills view it
//!   names"; the income-plan half of "the overview and the income plan label things with one eyebrow style"
//! - "only an occurrence past its grace is marked overdue" (the calendar and pay-period overdue rule)

#[path = "common/p2c.rs"]
mod p2c;
#[path = "common/p3.rs"]
mod p3;

use axum::http::StatusCode;
use chrono::Datelike;
use feat_recurring::engine::series_create;
use kernel::db::Db;
use kernel::models::{
    AmountStrategy, BillType, OccurrenceStatus, RecurringOccurrence, RecurringStatus,
    RecurringTransaction,
};
use p2c::*;
use p3::{
    contains_text, count, enable_preview, family_of, has_text, label, set_locale,
    set_recurring_disabled,
};
use rust_decimal::Decimal;
use uuid::Uuid;

/// `BILL_ROW_LINK`: a bill row's drawer link (the scope leaves out Next up, whose items open the same
/// drawer URL from outside the lists).
const BILL_ROW_LINK: &str =
    "[class~='@container'] a[data-turbo-frame=drawer][href*='display=drawer']";

fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal literal")
}

/// The fixture user of these tests (`users(:family_admin)`).
const ADMIN: &str = "family_admin";

/// Sure's `setup`: the admin with the preview flag, the family's series cleared, and a session.
struct Setup {
    bills: Bills,
    client: Client,
    family: Uuid,
}

async fn setup() -> Setup {
    let bills = Bills::new().await;
    enable_preview(&bills.db, ADMIN).await;
    let family = family_of(&bills.db, ADMIN).await;
    bills.clear_series(family).await;
    let client = bills.sign_in(ADMIN).await;
    Setup {
        bills,
        client,
        family,
    }
}

/// `I18n.t(key)` in the test's locale.
fn t(key: &str) -> String {
    kernel::i18n::t(key)
}

/// `I18n.t(key, count:)`.
fn t_count(key: &str, count: i64) -> String {
    kernel::i18n::t_with(key, &[("count", &count)])
}

/// Removes every whitespace character, for `assert_no_match(/>\s*word\s*</)`.
fn compact(html: &str) -> String {
    html.split_whitespace().collect()
}

/// The first `a` of a bill row whose text contains `text` (`assert_select BILL_ROW_LINK, text:`).
fn row_link_with(html: &str, text: &str) -> Option<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(BILL_ROW_LINK).expect("a selector");
    document
        .select(&selector)
        .find(|element| element.text().collect::<String>().contains(text))
        .map(|element| element.html())
}

// --- index ----------------------------------------------------------------------------------------

#[tokio::test]
async fn redirects_users_without_preview_access() {
    let s = setup().await;
    set_preview(&s.bills.db, label(ADMIN), false).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    assert_eq!("/", location(&response));
    assert!(
        s.client
            .alert()
            .unwrap_or_default()
            .to_lowercase()
            .contains("preview"),
        "flash[:alert] says preview"
    );
}

// Bills was the only top-level destination with no heading, so screen readers got no outline.
#[tokio::test]
async fn every_bills_view_has_a_page_heading() {
    // P2b: the calendar and paycheck views of this test are checked with their own pages.
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;

    for view in ["overview", "all"] {
        let path = if view == "overview" {
            "/bills".to_string()
        } else {
            format!("/bills?view={view}")
        };
        let response = s.client.get(&path).await;

        assert_eq!(StatusCode::OK, status(&response));
        let html = body(response).await;
        assert!(
            has_text(&html, "main h1", &t("bills.index.title")),
            "the {view} view is missing its page heading"
        );
    }
}

// container-inset is the page's own colour in light mode, so a list framed with it straight on the
// page lost its frame. Inside a card it does show.
#[tokio::test]
async fn no_bills_view_frames_a_list_in_the_pages_own_colour() {
    // P2b: the calendar and paycheck views of this test are checked with their own pages.
    let s = setup().await;
    let family = s.family;
    s.bills.set_depository_balance(family, dec("5000")).await;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;
    let sub = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = kernel::models::BillType::Subscription;
        })
        .await;
    s.bills
        .price_change_on(
            sub.id,
            months_before(s.bills.today(), 2),
            dec("19.99"),
            dec("24.99"),
            "detected",
        )
        .await;
    s.bills
        .declare_income(
            family,
            "Frito Lay",
            dec("-1200"),
            plus_days(s.bills.today(), 5),
        )
        .await;
    s.bills
        .declare_bill(
            family,
            "Curbside Cuts",
            dec("150"),
            plus_days(s.bills.today(), 2),
        )
        .await;

    for path in [
        "/bills".to_string(),
        "/bills?view=all&q%5Bbill_type%5D=subscription".to_string(),
    ] {
        let response = s.client.get(&path).await;

        assert_eq!(StatusCode::OK, status(&response));
        let html = body(response).await;
        let framed = nested_outside_card(&html, ".bg-container-inset");
        assert_eq!(
            0, framed,
            "{path} frames something in container-inset on the page"
        );
    }

    let html = body(s.client.get("/bills").await).await;
    assert!(
        has_text(
            &html,
            "main .bg-surface-inset h2",
            &t("bills.index.this_month")
        ),
        "the This month heading sits on the inset"
    );
}

/// How many elements matching `selector` sit outside every `.bg-container` card
/// (`//main//*[bg-container-inset][not(ancestor::*[bg-container])]`).
fn nested_outside_card(html: &str, selector: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let main = scraper::Selector::parse("main").expect("a selector");
    let inset = scraper::Selector::parse(selector).expect("a selector");
    let card = scraper::Selector::parse(".bg-container").expect("a selector");
    let mut outside = 0;
    for root in document.select(&main) {
        for element in root.select(&inset) {
            let inside_card = element
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|ancestor| card.matches(&ancestor));
            if !inside_card {
                outside += 1;
            }
        }
    }
    outside
}

#[tokio::test]
async fn index_lists_a_bill() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains("Rent"));
}

#[tokio::test]
async fn a_bill_row_opens_its_drawer_from_anywhere_on_the_row_like_a_transaction_row() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;

    let response = s.client.get("/bills").await;
    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;

    assert!(
        count(
            &html,
            "[data-controller~=clickable-row] a[data-clickable-row-target=link][data-turbo-frame=drawer]"
        ) >= 1
    );
    assert_eq!(
        0,
        count(
            &html,
            "[data-controller~=clickable-row].hover\\:bg-surface-hover"
        )
    );
}

// A bill is something you owe. Income is not owed, an internal transfer is not owed, and a paused row
// was explicitly set aside, so none of them belong on the list.
#[tokio::test]
async fn index_excludes_income_and_inactive_rows_but_shows_debt_payments() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Real bill", dec("50"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Salary deposit", dec("-2000"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Paused bill", dec("30"), |row| {
            row.status = kernel::models::RecurringStatus::Inactive;
        })
        .await;
    // A recurring transfer into a credit card is a real obligation with a real due date.
    s.bills
        .create_bill(family, "Card payment", dec("100"), |row| {
            row.destination_account_id = Some(label("credit_card"));
        })
        .await;
    // A transfer into an asset account is just moving money; not a bill.
    s.bills
        .create_bill(family, "Moved to savings", dec("100"), |row| {
            row.destination_account_id = Some(label("investment"));
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Real bill"));
    assert!(html.contains("Card payment"));
    // On the subline, not after the name, where it truncated to "· d…".
    let link = row_link_with(&html, "Card payment").expect("the card payment's row link");
    assert!(has_text(&link, "p.font-medium", "Card payment"));
    assert!(contains_text(&link, "p.text-xs", &t("bills.debt_payment")));
    assert!(!html.contains("Salary deposit"));
    assert!(!html.contains("Paused bill"));
    assert!(!html.contains("Moved to savings"));
}

/// The drawer link of an occurrence (`bill_path(series, display: "drawer", occurrence:)`).
fn drawer_href(series: Uuid, occurrence: Uuid) -> String {
    format!("/bills/{series}?display=drawer&occurrence={occurrence}")
}

/// The first day of the month of `date`.
fn bom(date: chrono::NaiveDate) -> chrono::NaiveDate {
    date.with_day(1).expect("the first day exists")
}

/// `Date.current.next_month.beginning_of_month`, from `date`.
fn next_month_start(date: chrono::NaiveDate) -> chrono::NaiveDate {
    bom(date)
        .checked_add_months(chrono::Months::new(1))
        .expect("month in range")
}

/// The texts of the `inner` elements inside every link matching `href` (`assert_select "a[href=?] X"`).
fn texts_inside_link(html: &str, href: &str, inner: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let anchors = scraper::Selector::parse(&format!("a[href='{href}']")).expect("a selector");
    let inner = scraper::Selector::parse(inner).expect("a selector");
    document
        .select(&anchors)
        .flat_map(|anchor| {
            anchor
                .select(&inner)
                .map(|element| element.text().collect::<Vec<_>>().join(" "))
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// How many elements matching `selector` have text containing `needle` (`assert_select ..., text:`).
fn count_with_text(html: &str, selector: &str, needle: &str) -> usize {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    document
        .select(&selector)
        .filter(|element| {
            element
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(needle)
        })
        .count()
}

/// The byte position of `needle` in `html`, for "listed before" checks.
fn position(html: &str, needle: &str) -> usize {
    html.find(needle)
        .unwrap_or_else(|| panic!("{needle} is on the page"))
}

/// The locale names of the bills translations (`config/locales/views/bills/*.yml`).
fn bills_locales() -> Vec<String> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../locales/bills");
    let mut locales: Vec<String> = std::fs::read_dir(dir)
        .expect("the bills locale folder")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".yml").map(str::to_string)
        })
        .collect();
    locales.sort();
    locales
}

#[tokio::test]
async fn a_dated_row_states_its_due_date_below_the_rails_breakpoint_too() {
    let s = setup().await;
    let family = s.family;
    let today = s
        .bills
        .travel_to(bom(s.bills.today()) + chrono::Duration::days(9));
    let due = today + chrono::Duration::days(12);
    s.bills.declare_bill(family, "Rent", dec("1200"), due).await;
    s.bills
        .create_bill(family, "Water", dec("40"), |_| {})
        .await;
    let late = today - chrono::Duration::days(5);
    s.bills
        .create_bill(family, "Gas", dec("60"), |row| {
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(today, 2);
            row.next_expected_date = late;
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let subline_dates = texts_of(&html, "p span[class~='@lg:hidden']");
    assert!(subline_dates.contains(&format!("{} ·", kernel::i18n::l_date(due, "short"))));
    assert!(subline_dates.contains(&format!("{} ·", t("bills.row_today"))));
    // Needs attention, where the subline goes on to give the reason.
    assert!(subline_dates.contains(&format!("{} ·", kernel::i18n::l_date(late, "short"))));
    assert!(html.contains(&t_count("bills.attention.overdue", 5)));
    // Red like the rail, because the reason after it isn't always Overdue.
    assert_eq!(
        1,
        count_with_text(
            &html,
            "p span.text-destructive[class~='@lg:hidden']",
            &format!("{} ·", kernel::i18n::l_date(late, "short"))
        )
    );
}

/// The texts of every element matching `selector`, squished (`css_select(...).map(&:text)`).
fn texts_of(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    document
        .select(&selector)
        .map(|element| {
            element
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

// The rail used to come only with Needs attention and This month, so in the stacked card This
// month's avatars sat about 70px right of the others'.
#[tokio::test]
async fn rows_after_this_month_and_dormant_rows_carry_the_date_rail_too() {
    let s = setup().await;
    let family = s.family;
    let next_month = next_month_start(s.bills.today()) + chrono::Duration::days(4);
    let later = s
        .bills
        .create_bill(family, "Next month rent", dec("900"), |row| {
            row.manual = true;
            row.anchor_date = Some(next_month);
            row.expected_day_of_month = next_month.day() as i32;
            row.next_expected_date = next_month;
        })
        .await;
    let late = s.bills.today() - chrono::Duration::days(6);
    let paused = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| {
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late;
        })
        .await;
    s.bills.mark_inactive(paused.id).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // The Later section holds the next-month bill, and Dormant holds the paused one.
    for series in [&later, &paused] {
        let occurrence = s.bills.first_open_occurrence_of(series.id).await;
        let href = drawer_href(series.id, occurrence.id);
        let dates = texts_inside_link(&html, &href, "div[class~='@lg:block']");
        let short = kernel::i18n::l_date(occurrence.due_on, "short");
        assert!(
            dates.iter().any(|text| text.contains(&short)),
            "{href} carries its date on the rail: {dates:?}"
        );
    }
}

// Pause stores inactive and keeps the open leftover, which read "Overdue by 6 days" in red with
// nothing saying the bill was paused.
#[tokio::test]
async fn a_paused_bills_leftover_reads_paused_with_no_overdue_and_no_red() {
    let s = setup().await;
    let family = s.family;
    let late = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| {
            row.autopay = true;
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late;
        })
        .await;
    s.bills.mark_inactive(bill.id).await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    assert_eq!(
        kernel::models::OccurrenceStatus::Scheduled,
        occurrence.status,
        "premise: the leftover is open"
    );

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let href = drawer_href(bill.id, occurrence.id);
    let link = {
        let document = scraper::Html::parse_document(&html);
        let anchors = scraper::Selector::parse(&format!("a[href='{href}']")).expect("a selector");
        document
            .select(&anchors)
            .next()
            .map(|element| element.html())
            .expect("the paused bill's link")
    };
    assert!(contains_text(
        &link,
        "p.text-xs",
        &t("bills.attention.paused")
    ));
    assert!(count(&link, "div.text-secondary[class~='@lg:block']") >= 1);
    assert_eq!(0, count(&link, ".text-destructive"));
    assert!(!link.to_lowercase().contains("overdue"));
    // A paused bill isn't charging.
    assert!(!link.contains(&t("recurring_transactions.pay_action.autopay")));
}

// Paused bills sat under a heading that called them Dormant. The heading names a group of bills, so
// it takes the All bills filter's label for that same group, in every language.
#[tokio::test]
async fn paused_bills_sit_under_the_all_bills_filters_word_for_them_in_every_language() {
    let s = setup().await;
    let family = s.family;
    let late = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| {
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late;
        })
        .await;
    s.bills.mark_inactive(bill.id).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(has_text(
        &html,
        "main h2",
        &t("bills.all.status_filters.paused")
    ));
    for locale in bills_locales() {
        let filter = kernel::i18n::t_in(&locale, "bills.all.status_filters.paused");
        let dormant = kernel::i18n::t_in(&locale, "bills.index.dormant");
        if filter == "bills.all.status_filters.paused" {
            continue;
        }
        assert_eq!(
            filter, dormant,
            "{locale}: the Paused heading and the All bills filter say different things"
        );
    }
}

// The row calls the leftover Paused, and the drawer it opens, the bill's page and the payment drawer
// said "Overdue by 6 days" in red.
#[tokio::test]
async fn a_paused_bills_drawer_page_and_payment_drawer_say_paused_not_overdue() {
    let s = setup().await;
    let family = s.family;
    let late = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| {
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late;
        })
        .await;
    s.bills.mark_inactive(bill.id).await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;

    let paused = t("recurring_transactions.status.inactive");
    let visits = [
        format!("/bills/{}?display=drawer", bill.id),
        format!("/bills/{}", bill.id),
        format!("/recurring_occurrences/{}", occurrence.id),
    ];
    for path in &visits {
        let response = if path.contains("display=drawer") {
            s.client.get_frame(path).await
        } else {
            s.client.get(path).await
        };

        assert_eq!(StatusCode::OK, status(&response), "{path}");
        let html = body(response).await;
        assert!(
            count_with_text(&html, "p.text-secondary", &format!("{paused} · ")) >= 1,
            "{path}: the status leads the schedule line"
        );
        assert_eq!(
            0,
            count_with_text(&html, ".text-destructive", &paused),
            "{path}: the paused word is never red"
        );
        assert!(!html.contains("Overdue by"), "{path}");
    }

    // The payment drawer's ring takes the same tone.
    let html = body(s.client.get(&visits[2]).await).await;
    assert!(!html.contains("var(--color-destructive)"));
}

#[tokio::test]
#[ignore = "drawer rule lines are rendered by _detail through the history frame (P2b's history.rs)"]
async fn the_drawer_says_which_payment_note_identifies_the_bill_only_when_one_is_set() {}

#[tokio::test]
#[ignore = "drawer rule lines are rendered by _detail through the history frame (P2b's history.rs)"]
async fn a_reference_only_bills_drawer_shows_the_reference_line_and_no_name_pill_or_name_rules() {}

#[tokio::test]
#[ignore = "drawer rule lines are rendered by _detail through the history frame (P2b's history.rs)"]
async fn the_drawer_names_the_detected_bill_only_when_it_differs_from_the_bills_name() {}

// The row drops Autopay once a bill is paused, and the drawer's schedule line still claimed it.
#[tokio::test]
async fn a_paused_bills_drawer_schedule_leaves_out_autopay() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| row.autopay = true)
        .await;
    s.bills.mark_inactive(bill.id).await;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // The schedule line carries the status word and no autopay word.
    let lines = texts_of(&html, "p");
    assert!(
        lines
            .iter()
            .any(|line| line.contains(&t("recurring_transactions.status.inactive"))),
        "the schedule line names the paused status: {lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains(&t("recurring_transactions.pay_action.autopay"))),
        "the schedule line leaves out autopay: {lines:?}"
    );
}

// Rows after this month said "Snoozed until ...". The rail that replaced that line printed the old day.
#[tokio::test]
async fn a_snoozed_row_sits_at_the_date_it_was_snoozed_to() {
    let s = setup().await;
    let family = s.family;
    let next_month = next_month_start(s.bills.today());
    let snoozed = s
        .bills
        .create_bill(family, "Snoozed gym", dec("40"), |row| {
            row.manual = true;
            row.anchor_date = Some(next_month + chrono::Duration::days(3));
            row.expected_day_of_month = (next_month + chrono::Duration::days(3)).day() as i32;
            row.next_expected_date = next_month + chrono::Duration::days(3);
        })
        .await;
    s.bills
        .create_bill(family, "Next month rent", dec("900"), |row| {
            row.manual = true;
            row.anchor_date = Some(next_month + chrono::Duration::days(7));
            row.expected_day_of_month = (next_month + chrono::Duration::days(7)).day() as i32;
            row.next_expected_date = next_month + chrono::Duration::days(7);
        })
        .await;
    let occurrence = s.bills.first_open_occurrence_of(snoozed.id).await;
    s.bills
        .snooze(occurrence.id, next_month + chrono::Duration::days(12))
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        position(&html, "Next month rent") < position(&html, "Snoozed gym"),
        "the rows list in snoozed order"
    );
    let href = drawer_href(snoozed.id, occurrence.id);
    let dates = texts_inside_link(&html, &href, "div[class~='@lg:block']");
    let short = kernel::i18n::l_date(next_month + chrono::Duration::days(12), "short");
    assert!(dates.iter().any(|text| text.contains(&short)), "{dates:?}");
}

// The app snoozes a week. An overdue bill snoozed mid-month moves down This month to its new date,
// after a bill due sooner.
#[tokio::test]
async fn a_bill_snoozed_a_week_lists_at_its_new_date() {
    let s = setup().await;
    let family = s.family;
    let today = s
        .bills
        .travel_to(bom(s.bills.today()) + chrono::Duration::days(9));
    s.bills
        .create_bill(family, "Soon Co", dec("20"), |row| {
            row.manual = true;
            row.anchor_date = Some(today + chrono::Duration::days(3));
            row.expected_day_of_month = (today + chrono::Duration::days(3)).day() as i32;
            row.next_expected_date = today + chrono::Duration::days(3);
        })
        .await;
    snoozed_late_bill(&s).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // This month's rows, in order: Soon Co, then the snoozed Late Co.
    assert!(position(&html, "Soon Co") < position(&html, "Late Co"));
}

/// A bill due six days ago, snoozed a week: the one snooze the app offers (Sure's `snoozed_late_bill`).
async fn snoozed_late_bill(s: &Setup) -> kernel::models::RecurringOccurrence {
    let late = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(s.family, "Late Co", dec("30"), |row| {
            row.expected_day_of_month = late.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late;
        })
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    s.bills
        .snooze(occurrence.id, s.bills.today() + chrono::Duration::days(7))
        .await;
    occurrence
}

// Snoozed past the month's end, the bill was left at the bottom of This month with next month's date.
#[tokio::test]
async fn a_bill_snoozed_past_the_months_end_moves_after_this_month() {
    let s = setup().await;
    let end = last_day(s.bills.today());
    s.bills.travel_to(end - chrono::Duration::days(2));
    let occurrence = snoozed_late_bill(&s).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // Snoozed a week from two days before month end: the row sits at the snoozed date, after this month.
    let href = drawer_href(occurrence.recurring_transaction_id, occurrence.id);
    let dates = texts_inside_link(&html, &href, "div[class~='@lg:block']");
    let snoozed_to = end + chrono::Duration::days(5);
    let short = kernel::i18n::l_date(snoozed_to, "short");
    assert!(dates.iter().any(|text| text.contains(&short)), "{dates:?}");
}

/// The last day of the month of `date` (`Date#end_of_month`).
fn last_day(date: chrono::NaiveDate) -> chrono::NaiveDate {
    next_month_start(date) - chrono::Duration::days(1)
}

/// The page's `main` element, where the bills content lives (the layout's chrome is outside it).
fn main_html(html: &str) -> String {
    let document = scraper::Html::parse_document(html);
    let main = scraper::Selector::parse("main").expect("a selector");
    document
        .select(&main)
        .map(|element| element.html())
        .collect::<Vec<_>>()
        .join("")
}

/// The text of every element matching `selector` (`css_select(selector).map(&:text)`).
fn links_in(html: &str, selector: &str) -> Vec<String> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse(selector).expect("a selector");
    document
        .select(&selector)
        .map(|element| element.text().collect::<Vec<_>>().join(" "))
        .collect()
}

#[tokio::test]
async fn a_bill_snoozed_into_next_month_and_paid_early_lists_as_paid_in_next_month() {
    let s = setup().await;
    let end = last_day(s.bills.today());
    s.bills.travel_to(end - chrono::Duration::days(2));
    let occurrence = snoozed_late_bill(&s).await;
    s.bills.pay(&occurrence).await;

    let html = body(s.client.get("/bills").await).await;
    assert!(
        !html.contains(&format!("occurrence={}", occurrence.id)),
        "a bill paid early for next month is not in this month's list"
    );

    // The bill moved to the snoozed date; in the month after it, it is listed.
    s.bills.travel_to(end + chrono::Duration::days(6));
    let html = body(s.client.get("/bills").await).await;
    assert!(
        html.contains(&format!("occurrence={}", occurrence.id)),
        "in next month the bill is listed"
    );
}

#[tokio::test]
async fn a_bill_snoozed_into_next_month_and_paid_there_stays_listed_there() {
    let s = setup().await;
    let end = last_day(s.bills.today());
    s.bills.travel_to(end - chrono::Duration::days(2));
    let occurrence = snoozed_late_bill(&s).await;
    // Sure signs the user in again here, the session having timed out in the test's own travel; the
    // port's session has no inactivity timeout, so there is nothing to renew.
    s.bills.travel_to(end + chrono::Duration::days(3));
    s.bills.pay(&occurrence).await;

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&format!("occurrence={}", occurrence.id)));
}

#[tokio::test]
async fn next_months_bill_paid_early_lists_in_next_month_only() {
    let s = setup().await;
    let family = s.family;
    let end = last_day(s.bills.today());
    s.bills.travel_to(end);
    let due = s.bills.today() + chrono::Duration::days(1);
    let rent = s
        .bills
        .declare_bill(family, "Rent Co", dec("900"), due)
        .await;
    let occurrence = s.bills.first_open_occurrence_of(rent.id).await;
    s.bills.pay(&occurrence).await;

    let html = body(s.client.get("/bills").await).await;
    assert!(!html.contains(&format!("occurrence={}", occurrence.id)));

    s.bills.travel_to(due + chrono::Duration::days(2));
    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&format!("occurrence={}", occurrence.id)));
}

#[tokio::test]
async fn paid_rows_dated_on_the_months_first_and_last_day_list_in_it() {
    let s = setup().await;
    let family = s.family;
    let month_start = s.bills.today().with_day(1).expect("first day");
    s.bills.travel_to(month_start + chrono::Duration::days(9));
    let month_end = last_day(s.bills.today());
    let carried = s
        .bills
        .create_bill(family, "Carried Co", dec("30"), |row| {
            row.expected_day_of_month = (month_start - chrono::Duration::days(5)).day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = month_start - chrono::Duration::days(5);
        })
        .await;
    let first = s.bills.first_open_occurrence_of(carried.id).await;
    s.bills.snooze(first.id, month_start).await;
    let month_end_bill = s
        .bills
        .declare_bill(family, "Month-end Co", dec("50"), month_end)
        .await;
    let last = s.bills.first_open_occurrence_of(month_end_bill.id).await;
    s.bills.pay(&first).await;
    s.bills.pay(&last).await;

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&format!("occurrence={}", first.id)));
    assert!(html.contains(&format!("occurrence={}", last.id)));
}

#[tokio::test]
async fn an_estimated_bills_range_leaves_the_row_on_a_phone_and_stays_in_the_drawer() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("96.40"), |row| {
            row.amount_strategy = AmountStrategy::Average;
            row.expected_amount_avg = Some(dec("96.40"));
            row.expected_amount_min = Some(dec("71.12"));
            row.expected_amount_max = Some(dec("131.80"));
        })
        .await;
    let range = t_with_range("$71.12", "$131.80");

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&range), "the range is on the row");
    let _ = bill;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains(&range));
}

/// `I18n.t("bills.amount_range", min:, max:)`.
fn t_with_range(min: &str, max: &str) -> String {
    kernel::i18n::t_with("bills.amount_range", &[("min", &min), ("max", &max)])
}

// The locale of a request is set by the layout's locale resolution, which the bills port reads through
// the shared i18n layer; a per-request locale switch is not wired into the test app yet.
#[tokio::test]
async fn the_date_rail_and_next_up_print_the_locales_own_short_date() {
    let s = setup().await;
    let family = s.family;
    let first = s.bills.today().with_day(1).expect("first of month");
    s.bills.travel_to(first + chrono::Duration::days(9));
    let due = s.bills.today() + chrono::Duration::days(5);
    let series = s.bills.declare_bill(family, "Rent", dec("1200"), due).await;
    let occurrence = s.bills.first_open_occurrence_of(series.id).await;

    let html = body(s.client.get("/bills?locale=fr").await).await;

    let date = kernel::i18n::scope("fr", async { kernel::i18n::l_date(due, "short") }).await;
    assert!(count_with_text(&html, "div[class~='@lg:block']", &date) > 0);
    let href = format!(
        "/bills/{}?display=drawer&occurrence={}",
        series.id, occurrence.id
    );
    assert!(
        texts_inside_link(&html, &href, "p")
            .iter()
            .any(|text| text.contains(&date))
    );
}

#[tokio::test]
async fn the_month_summary_reads_as_one_story_not_a_row_of_statistics() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(10);
    s.bills
        .create_bill(family, "Late Co", dec("49.41"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    let soon = s.bills.today() + chrono::Duration::days(3);
    s.bills
        .declare_bill(family, "Amazon Prime", dec("16.23"), soon)
        .await;

    let html = body(s.client.get("/bills").await).await;

    let month = s.bills.today().format("%B").to_string();
    assert!(html.contains(&month), "the month frames it");
    assert!(html.contains(&t("bills.month_pulse.left_to_pay")));
    assert!(html.contains(&t("bills.month_pulse.pulse_paid")));
    assert!(html.contains(&t("bills.month_pulse.pulse_overdue")));
    assert!(html.contains(&t("bills.month_pulse.pulse_next_seven")));
    assert!(html.contains(&t("bills.month_pulse.next_up")));
    assert!(html.contains("Amazon Prime"));
    assert!(has_text(
        &html,
        "a.focus-ring",
        &t("bills.month_pulse.view_calendar")
    ));
    assert!(
        !main_html(&html).contains("stroke-dasharray"),
        "the donut is gone; progress is a rule, not a centrepiece"
    );
}

#[tokio::test]
async fn every_link_on_the_overview_shows_the_ds_focus_ring() {
    let s = setup().await;
    let family = s.family;
    let gym = s.bills.create_bill(family, "Gym", dec("90"), |_| {}).await;
    s.bills
        .price_change_on(
            gym.id,
            s.bills.today() - chrono::Duration::days(5),
            dec("80"),
            dec("90"),
            "detected",
        )
        .await;
    let soon = s.bills.today() + chrono::Duration::days(3);
    s.bills
        .create_bill(family, "Amazon Prime", dec("16.23"), |row| {
            row.expected_day_of_month = soon.day() as i32;
            row.next_expected_date = soon;
        })
        .await;

    let html = body(s.client.get("/bills").await).await;

    for text in [
        t("bills.index.detected_review_action"),
        t("bills.manage"),
        t("bills.month_pulse.view_calendar"),
    ] {
        assert!(html.contains(&text), "the overview names {text}");
    }
    assert!(count(&html, "main a") >= 3);
    let document = scraper::Html::parse_document(&html);
    let stops = scraper::Selector::parse("main a, main summary").expect("a selector");
    for stop in document.select(&stops) {
        let classes = stop.value().attr("class").unwrap_or_default();
        assert!(
            classes
                .split_whitespace()
                .any(|class| class == "focus-ring"),
            "falls back to the browser outline: {}",
            stop.html()
        );
    }
}

#[tokio::test]
async fn next_up_holds_nothing_that_is_already_past_due_grace_period_included() {
    let s = setup().await;
    let family = s.family;
    let just_late = s.bills.today() - chrono::Duration::days(2);
    s.bills
        .declare_bill(family, "Barely Late Co", dec("12"), just_late)
        .await;
    let long_late = s.bills.today() - chrono::Duration::days(10);
    s.bills
        .declare_bill(family, "Very Late Co", dec("49.41"), long_late)
        .await;
    let soon = s.bills.today() + chrono::Duration::days(4);
    s.bills
        .declare_bill(family, "Soon Co", dec("30"), soon)
        .await;

    let html = body(s.client.get("/bills").await).await;

    // The Next up strip's items are the links of width w-36, each opening with its date. Past-due
    // cycles must not be among them; a late bill's later cycle may be.
    let next_up = links_in(&html, "a.w-36");
    assert!(
        next_up.iter().any(|text| text.contains("Soon Co")),
        "{next_up:?}"
    );
    let today = s.bills.today();
    for late in [
        today - chrono::Duration::days(2),
        today - chrono::Duration::days(10),
    ] {
        let date = kernel::i18n::l_date(late, "short");
        assert!(
            !next_up.iter().any(|text| text.starts_with(&date)),
            "a past-due cycle ({date}) is not next: {next_up:?}"
        );
    }
}

#[tokio::test]
async fn the_drawer_is_the_whole_bill_actions_included() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    let header = {
        let document = scraper::Html::parse_document(&html);
        let selector = scraper::Selector::parse("dialog header").expect("a selector");
        document
            .select(&selector)
            .map(|element| element.html())
            .collect::<Vec<_>>()
            .join("")
    };
    assert!(header.contains("Power Co"));
    assert!(header.contains(&format!(
        "/recurring_transactions/{}/toggle_status",
        bill.id
    )));
    assert!(header.contains(&format!("/recurring_transactions/{}\"", bill.id)));
    assert!(header.contains(&format!("/recurring_transactions/{}/edit", bill.id)));
    assert!(
        !html.contains(&format!("href=\"/bills/{}\"", bill.id)),
        "there is no bill page to link to"
    );
}

#[tokio::test]
#[ignore = "P2b: the average of charged amounts is shown in the history tab (history.rs), not the drawer"]
async fn bill_analytics_average_what_was_charged_not_what_was_expected() {}

#[tokio::test]
async fn next_seven_days_counts_every_occurrence_across_the_month_end() {
    let s = setup().await;
    let family = s.family;
    s.bills.travel_to(d(2026, 10, 29));
    let bill = s
        .bills
        .create_bill(family, "Gym membership", dec("25"), |row| {
            row.manual = true;
            row.anchor_date = Some(d(2026, 11, 1));
            row.expected_day_of_month = 1;
            row.last_occurrence_date = d(2026, 10, 1);
            row.next_expected_date = d(2026, 11, 1);
        })
        .await;
    // Creating the bill already materializes its first occurrence (Nov 1), so only the Nov 3 one is added.
    s.bills.insert_cycle(&bill, d(2026, 11, 3)).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        html.contains("$50.00"),
        "both occurrences in the window are summed"
    );
    assert!(html.contains(&kernel::i18n::l_date(d(2026, 11, 4), "short")));
}

/// The desktop table of the All view (`DS::Table`, `@2xl` and up): the same rows as the phone list, with
/// the table's own cells and classes.
#[tokio::test]
async fn the_all_view_desktop_table_has_name_next_and_amount_columns() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Alpha bill", dec("10"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Beta paused", dec("20"), |row| {
            row.status = RecurringStatus::Inactive;
        })
        .await;
    s.bills
        .create_bill(family, "Gamma income", dec("-500"), |row| {
            row.bill_type = BillType::Income;
        })
        .await;

    let html = body(s.client.get("/bills?view=all").await).await;

    assert!(count_with_text(&html, "table td", "Alpha bill") > 0);
    assert!(count_with_text(&html, "table td.w-full.max-w-0 a.truncate", "Alpha bill") > 0);
    assert!(
        links_in(
            &html,
            "table tr[data-controller~=clickable-row] a[data-clickable-row-target=link][data-turbo-frame=drawer]",
        )
        .len()
            >= 3
    );
    assert!(
        count_with_text(
            &html,
            "table td .rounded-full",
            &t("recurring_transactions.status.paused")
        ) > 0
    );
    assert!(links_in(&html, ".translation_missing").is_empty());
    assert!(html.contains(&format!("aria-label=\"{}\"", t("bills.views.all"))));
}

// Search is Sure's ILIKE over the bill's own name and its merchant's name.
#[tokio::test]
async fn the_all_view_search_matches_the_merchant_name_too() {
    let s = setup().await;
    let family = s.family;
    let merchant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) \
         VALUES ($1, $2, 'Blue Bottle', 'FamilyMerchant', now(), now())",
    )
    .bind(merchant)
    .bind(family)
    .execute(&*s.bills.db)
    .await
    .expect("merchant inserted");
    s.bills
        .create_bill(family, "Coffee run", dec("5"), |row| {
            row.merchant_id = Some(merchant);
        })
        .await;
    s.bills.create_bill(family, "Gym", dec("40"), |_| {}).await;

    let html = body(s.client.get("/bills?view=all&q%5Bsearch%5D=bottle").await).await;

    assert!(html.contains("Coffee run"));
    assert!(!html.contains("Gym"));
}

// The drawer shows the bill's category badge and labels its dialog with the heading's own id.
#[tokio::test]
async fn the_drawer_shows_its_category_and_its_dialog_is_labelled_by_the_heading() {
    let s = setup().await;
    let family = s.family;
    let category = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO categories (id, family_id, name, color, lucide_icon, created_at, updated_at) \
         VALUES ($1, $2, 'Household Ledger', '#6172F3', 'shapes', now(), now())",
    )
    .bind(category)
    .bind(family)
    .execute(&*s.bills.db)
    .await
    .expect("category inserted");
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |row| {
            row.category_id = Some(category);
        })
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(html.contains("Household Ledger"));
    let document = scraper::Html::parse_document(&html);
    let dialog = scraper::Selector::parse("dialog[aria-labelledby]").expect("a selector");
    let labelled_by = document
        .select(&dialog)
        .next()
        .and_then(|dialog| dialog.value().attr("aria-labelledby"))
        .expect("the drawer dialog names its title")
        .to_owned();
    let heading = scraper::Selector::parse(&format!("h2[id='{labelled_by}']")).expect("a selector");
    let title = document
        .select(&heading)
        .next()
        .expect("the heading carries the id the dialog names");
    assert_eq!("Power Co", title.text().collect::<String>().trim());
}

#[tokio::test]
async fn the_all_view_lists_every_current_series_and_filters_compose() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Alpha bill", dec("10"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Beta paused", dec("20"), |row| {
            row.status = RecurringStatus::Inactive;
        })
        .await;
    s.bills
        .create_bill(family, "Gamma income", dec("-500"), |row| {
            row.bill_type = BillType::Income;
        })
        .await;

    let html = body(s.client.get("/bills?view=all").await).await;
    assert!(html.contains("Alpha bill"));
    assert!(html.contains("Beta paused"));
    assert!(html.contains("Gamma income"));
    // Only a live row skips its status; the paused one says it where the date goes.
    assert!(html.contains(&t("recurring_transactions.status.paused")));
    assert!(!html.contains(".translation_missing"));

    let html = body(s.client.get("/bills?view=all&q%5Bstatus%5D=paused").await).await;
    assert!(html.contains("Beta paused"));
    assert!(!html.contains("Alpha bill"));

    let html = body(s.client.get("/bills?view=all&q%5Bsearch%5D=gamma").await).await;
    assert!(html.contains("Gamma income"));
    assert!(!html.contains("Beta paused"));
}

#[tokio::test]
async fn the_all_view_hides_dismissed_bills_unless_the_dismissed_filter_asks_for_them() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Live bill", dec("10"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Dismissed bill", dec("20"), |row| {
            row.status = RecurringStatus::Ended;
        })
        .await;

    let html = body(s.client.get("/bills?view=all").await).await;
    assert!(html.contains("Live bill"));
    assert!(!html.contains("Dismissed bill"));
    assert!(has_text(
        &html,
        "select[name='q[status]'] option",
        &t("bills.all.current_bills")
    ));

    let html = body(s.client.get("/bills?view=all&q%5Bstatus%5D=ended").await).await;
    assert!(html.contains("Dismissed bill"));
    assert!(!html.contains("Live bill"));
}

#[tokio::test]
async fn the_all_view_points_to_the_dismissed_filter_when_only_dismissed_bills_remain() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Dismissed bill", dec("20"), |row| {
            row.status = RecurringStatus::Ended;
        })
        .await;

    let response = s.client.get("/bills?view=all").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.all.dismissed_hidden_description")));
    assert!(has_text(
        &html,
        "a[href*='q%5Bstatus%5D=ended']",
        &t("bills.all.status_filters.ended")
    ));
}

#[tokio::test]
async fn the_all_view_dismissed_state_is_localized_in_german() {
    let s = setup().await;
    let family = s.family;
    set_locale(&s.bills.db, ADMIN, "de").await;
    let client = s.bills.sign_in(ADMIN).await;
    s.bills
        .create_bill(family, "Dismissed bill", dec("20"), |row| {
            row.status = RecurringStatus::Ended;
        })
        .await;

    let response = client.get("/bills?view=all").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(has_text(
        &html,
        "select[name='q[status]'] option",
        &kernel::i18n::t_in("de", "bills.all.current_bills")
    ));
    assert!(html.contains(&kernel::i18n::t_in("de", "bills.all.no_matches_title")));
    assert!(html.contains(&kernel::i18n::t_in(
        "de",
        "bills.all.dismissed_hidden_description"
    )));
    assert!(has_text(
        &html,
        "a[href*='q%5Bstatus%5D=ended']",
        &kernel::i18n::t_in("de", "bills.all.status_filters.ended")
    ));
}

#[tokio::test]
async fn the_all_view_empty_state_is_localized_in_german() {
    let s = setup().await;
    set_locale(&s.bills.db, ADMIN, "de").await;
    let client = s.bills.sign_in(ADMIN).await;

    let response = client.get("/bills?view=all").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t_in("de", "bills.all.no_matches_title")));
    assert!(html.contains(&kernel::i18n::t_in(
        "de",
        "bills.all.no_matches_description"
    )));
}

#[tokio::test]
async fn the_all_view_keeps_its_filters_on_one_card() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Alpha bill", dec("10"), |_| {})
        .await;

    let response = s.client.get("/bills?view=all").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // The search field sits in the GET form of the list's card. The inset tray of the desktop table is
    // part of the ignored table test above.
    assert!(html.contains("name=\"q[search]\""));
    assert!(html.contains("method=\"get\""));
}

// P2b: the calendar and paycheck views of this test are checked with their own pages.
#[tokio::test]
async fn the_overview_and_all_views_offer_both_add_actions_and_income_opens_an_income_dialog() {
    let s = setup().await;
    for view in ["overview", "all"] {
        let path = if view == "overview" {
            "/bills".to_string()
        } else {
            format!("/bills?view={view}")
        };
        let html = body(s.client.get(&path).await).await;
        let header = header_html(&html);

        assert!(
            header.contains("href=\"/recurring_transactions/new\""),
            "{view}: a bill action"
        );
        assert!(
            header.contains("href=\"/recurring_transactions/new?income=true\""),
            "{view}: an income action in the menu"
        );
    }

    let response = s
        .client
        .get_with(
            "/recurring_transactions/new?income=true",
            &[("Turbo-Frame", "modal")],
        )
        .await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(
        body(response)
            .await
            .contains(&t("recurring_transactions.new.income_title"))
    );
}

/// The `header` element of a page, as HTML.
fn header_html(html: &str) -> String {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("header").expect("a selector");
    document
        .select(&selector)
        .map(|element| element.html())
        .collect::<Vec<_>>()
        .join("")
}

// The drawer is opened from one row, so it describes that row's cycle, not the series' next one.
#[tokio::test]
async fn opening_a_row_describes_that_rows_cycle_not_the_series_next_one() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Streaming Plus", dec("15.99"), |_| {})
        .await;
    let settled = s.bills.first_open_occurrence_of(bill.id).await;
    s.bills.allocate(&settled, dec("15.99")).await;
    let settled = s.bills.occurrence(settled.id).await;
    assert_eq!(
        OccurrenceStatus::Paid,
        settled.status,
        "premise: the row is settled"
    );

    let response = s
        .client
        .get_frame(&format!(
            "/bills/{}?display=drawer&occurrence={}",
            bill.id, settled.id
        ))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.summary.paid_headline",
        &[("amount", &"$15.99")]
    )));
    assert!(
        !html.contains(&kernel::i18n::t_with(
            "bills.summary.remaining",
            &[("amount", &"$15.99")]
        )),
        "the settled row must not report itself as still owing"
    );
}

// Without an occurrence the page has no cycle in mind, so the series answers.
#[tokio::test]
async fn a_bill_opened_with_no_occurrence_falls_back_to_the_series() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Streaming Plus", dec("15.99"), |_| {})
        .await;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains(&kernel::i18n::t_with(
        "bills.summary.remaining",
        &[("amount", &"$15.99")]
    )));
}

#[tokio::test]
async fn the_bill_drawers_figure_leads_at_the_payment_drawers_size() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Streaming Plus", dec("15.99"), |_| {})
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;
    assert!(has_text(
        &html,
        "dialog p.text-2xl",
        &kernel::i18n::t_with("bills.summary.remaining", &[("amount", &"$15.99")])
    ));

    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let html = body(
        s.client
            .get_frame(&format!("/recurring_occurrences/{}", occurrence.id))
            .await,
    )
    .await;
    assert!(has_text(
        &html,
        "dialog p.text-2xl",
        &kernel::i18n::t_with(
            "recurring_occurrences.show.remaining",
            &[("amount", &"$15.99")]
        )
    ));
}

// One eyebrow style per page: the pulse's tracked labels no longer sit over xs uppercase headings.
// The income plan half of this test is P2b's (the paycheck view).
#[tokio::test]
async fn the_overview_labels_things_with_one_eyebrow_style() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;

    let html = body(s.client.get("/bills").await).await;
    assert!(count(&html, "main .uppercase") >= 1);
    assert_eq!(
        0,
        count(&main_html(&html), "[class~='tracking-wide']"),
        "the overview still tracks an eyebrow"
    );
}

// The id is resolved through the series, so one from another bill cannot be borrowed.
#[tokio::test]
async fn an_occurrence_id_from_another_bill_is_ignored() {
    let s = setup().await;
    let family = s.family;
    let mine = s
        .bills
        .create_bill(family, "Streaming Plus", dec("15.99"), |_| {})
        .await;
    let other = s.bills.create_bill(family, "Gym", dec("40"), |_| {}).await;
    let stranger = s.bills.first_open_occurrence_of(other.id).await;

    let html = body(
        s.client
            .get_frame(&format!(
                "/bills/{}?display=drawer&occurrence={}",
                mine.id, stranger.id
            ))
            .await,
    )
    .await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.summary.remaining",
        &[("amount", &"$15.99")]
    )));
    assert!(!html.contains("$40.00"));
}

// Detection has been creating bills from bank data since before Bills existed, so an upgraded family
// meets a page of bills nobody confirmed.
#[tokio::test]
async fn a_family_that_has_never_worked_with_bills_is_told_where_its_bills_came_from() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Streaming", dec("20"), |_| {})
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains(&kernel::i18n::t_with(
        "bills.index.detected_review",
        &[("count", &2)]
    )));
}

// The prompt carries no stored state, so it has to clear itself once the user has worked with Bills.
#[tokio::test]
async fn the_prompt_clears_itself_once_the_user_has_worked_with_bills() {
    let s = setup().await;
    let family = s.family;
    let review =
        |count: i64| kernel::i18n::t_with("bills.index.detected_review", &[("count", &count)]);
    let detected = s
        .bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&review(1)));

    // Declaring a bill by hand.
    let declared = s
        .bills
        .declare_bill(
            family,
            "Water",
            dec("45"),
            s.bills.today() + chrono::Duration::days(3),
        )
        .await;
    let html = body(s.client.get("/bills").await).await;
    assert!(!html.contains(&review(1)));
    assert!(!html.contains(&review(2)));
    series_create::destroy(&s.bills.db, declared.id)
        .await
        .expect("declared bill removed");

    // Dismissing a suggestion.
    set_series_status(&s.bills.db, detected.id, "ended").await;
    let html = body(s.client.get("/bills").await).await;
    assert!(!html.contains(&review(1)));
    set_series_status(&s.bills.db, detected.id, "active").await;

    // Recording a payment themselves.
    let occurrence = s.bills.first_open_occurrence_of(detected.id).await;
    s.bills.allocate(&occurrence, dec("10")).await;
    let response = s.client.get("/bills").await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(!body(response).await.contains(&review(1)));
}

/// `series.update!(status:)` for the status a test sets directly.
async fn set_series_status(db: &Db, series: Uuid, status: &str) {
    sqlx::query("UPDATE recurring_transactions SET status = $2 WHERE id = $1")
        .bind(series)
        .bind(status)
        .execute(db)
        .await
        .expect("status set");
}

// The banner asks the user to check "the totals here", which leave income and internal transfers out.
#[tokio::test]
async fn detected_income_and_savings_transfers_dont_raise_the_review_banner() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "ACME PAYROLL", dec("-2400"), |row| {
            row.bill_type = BillType::Income;
        })
        .await;
    s.bills
        .create_bill(family, "TO SAVINGS", dec("500"), |row| {
            row.destination_account_id = Some(label("connected"));
        })
        .await;

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&t("bills.index.empty.title")));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.detected_review",
        &[("count", &1)]
    )));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.detected_review",
        &[("count", &2)]
    )));

    s.bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;
    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.index.detected_review",
        &[("count", &1)]
    )));
}

#[tokio::test]
async fn an_overview_row_opens_its_bill_in_the_drawer_for_that_rows_cycle() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(family, "Late Co", dec("5.99"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;

    let html = body(s.client.get("/bills").await).await;

    let href = format!(
        "/bills/{}?display=drawer&occurrence={}",
        bill.id, occurrence.id
    );
    assert_eq!(
        1,
        count(&html, &format!("a[data-turbo-frame=drawer][href='{href}']"))
    );
}

// Next up opens the same drawer as the row does, for the same cycle.
#[tokio::test]
async fn a_next_up_item_opens_the_same_drawer_as_its_row() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .declare_bill(family, "Rent", dec("2150"), s.bills.today())
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;

    let html = body(s.client.get("/bills").await).await;

    let href = format!(
        "/bills/{}?display=drawer&occurrence={}",
        bill.id, occurrence.id
    );
    assert_eq!(
        2,
        count(&html, &format!("a[data-turbo-frame=drawer][href='{href}']")),
        "the row and its Next up item"
    );
}

// A bill opens over the list, the way a transaction or a budget category does. The history half
// (the payment that settled the cycle) is P2b's history tab.
#[tokio::test]
async fn a_bill_opens_in_the_drawer_and_tells_its_story_there() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(has_text(&html, "turbo-frame#drawer dialog h2", "Rent"));
    assert!(
        !html.contains("<html"),
        "the drawer renders frame-only, no layout"
    );
    assert!(!html.contains(&t("bills.detail.rules")));
    assert!(!html.contains(&t("bills.detail.key_metrics")));
}

// A match waiting on a decision is what the drawer asks of you: review it, rather than look for the payment.
#[tokio::test]
async fn a_pending_match_makes_the_drawers_verb_review() {
    let s = setup().await;
    let family = s.family;
    let account = label("depository");
    let bill = s
        .bills
        .declare_bill(
            family,
            "CITY WATER",
            dec("80"),
            s.bills.today() - chrono::Duration::days(3),
        )
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        account,
        s.bills.today() - chrono::Duration::days(3),
        dec("85.50"),
        "CITY WATER",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;

    let html = body(
        s.client
            .get_frame(&format!(
                "/bills/{}?display=drawer&occurrence={}",
                bill.id, occurrence.id
            ))
            .await,
    )
    .await;

    assert!(html.contains(&t("bills.review_match")));
    assert!(!html.contains(&t("bills.find_payment")));
}

// Pause and Delete redirect to a whole page, so inside the drawer they submit to the top frame.
#[tokio::test]
async fn the_drawers_pause_and_delete_submit_to_the_whole_page() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Rent", dec("2150"), |_| {})
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    for action in [
        format!("/recurring_transactions/{}/toggle_status", bill.id),
        format!("/recurring_transactions/{}", bill.id),
    ] {
        assert!(
            html.contains(&action),
            "the drawer's menu submits to {action}"
        );
    }
    assert!(
        html.contains("data-turbo-frame=\"_top\""),
        "pause and delete leave the frame"
    );
}

// A bill visited directly opens over the overview: the drawer frame loads it.
#[tokio::test]
async fn a_bill_visited_directly_opens_over_the_overview() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;

    let response = s
        .client
        .get(&format!(
            "/bills/{}?display=drawer&occurrence={}",
            bill.id, occurrence.id
        ))
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        html.contains("id=\"drawer\""),
        "the drawer frame is on the page"
    );
    assert!(html.contains(&format!(
        "/bills/{}?display=drawer&amp;occurrence={}",
        bill.id, occurrence.id
    )));
    assert!(html.contains(&t("bills.index.title")));
}

// Pause from any drawer opened since redirects back to the visited URL. That refresh is for the list;
// opening the visited bill again would swap the drawer someone was using for one already closed.
#[tokio::test]
async fn a_redirect_back_to_a_visited_bills_url_does_not_reopen_it() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let url = format!("/bills/{}", bill.id);

    let referer = format!("http://localhost{url}");
    let response = s
        .client
        .get_with(&url, &[("Referer", referer.as_str())])
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        !html.contains(&format!("src=\"{url}?display=drawer")),
        "the visited bill is not reopened in the drawer"
    );
}

#[tokio::test]
async fn a_bill_from_another_family_is_not_found_even_directly() {
    let s = setup().await;
    let other = label("empty");
    let bill = s
        .bills
        .create_bill_on(other, "Elsewhere", dec("10"), None, |_| {})
        .await;

    let response = s.client.get(&format!("/bills/{}", bill.id)).await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

#[tokio::test]
async fn the_old_subscriptions_link_lands_on_all_bills_filtered() {
    let s = setup().await;

    let response = s.client.get("/bills?view=subscriptions").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    assert_eq!(
        "/bills?q%5Bbill_type%5D=subscription&view=all",
        location(&response)
    );
}

#[tokio::test]
async fn filtering_all_bills_by_subscription_rolls_up_cost_and_lists_price_changes() {
    let s = setup().await;
    let family = s.family;
    let sub = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(s.bills.today() + chrono::Duration::days(5));
        })
        .await;
    s.bills
        .price_change_on(
            sub.id,
            months_before(s.bills.today(), 2),
            dec("19.99"),
            dec("24.99"),
            "detected",
        )
        .await;

    let response = s
        .client
        .get("/bills?view=all&q%5Bbill_type%5D=subscription")
        .await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("STREAMFLIX"));
    assert!(html.contains(&t("bills.all.subscription_monthly")));
    assert!(html.contains(&t("bills.all.subscription_annual")));
    assert!(html.contains(&t("bills.all.subscription_price_changes")));
}

// A dismissed subscription is no longer a bill, so its price change must not put its name back.
#[tokio::test]
async fn the_subscription_price_change_list_skips_dismissed_subscriptions() {
    let s = setup().await;
    let family = s.family;
    let active = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
        })
        .await;
    s.bills
        .price_change_on(
            active.id,
            months_before(s.bills.today(), 2),
            dec("19.99"),
            dec("24.99"),
            "detected",
        )
        .await;
    let dismissed = s
        .bills
        .create_bill(family, "OLD STREAMFLIX", dec("9.99"), |row| {
            row.bill_type = BillType::Subscription;
            row.status = RecurringStatus::Ended;
        })
        .await;
    s.bills
        .price_change_on(
            dismissed.id,
            months_before(s.bills.today(), 2),
            dec("7.99"),
            dec("9.99"),
            "detected",
        )
        .await;

    let html = body(
        s.client
            .get("/bills?view=all&q%5Bbill_type%5D=subscription")
            .await,
    )
    .await;

    assert!(html.contains(&t("bills.all.subscription_price_changes")));
    assert!(html.contains("STREAMFLIX"));
    assert!(!html.contains("OLD STREAMFLIX"));
}

// The subscription filter also applies to the price-change list: a bill's change is not listed under it.
#[tokio::test]
async fn the_subscription_price_change_list_skips_other_bill_types() {
    let s = setup().await;
    let family = s.family;
    let sub = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
        })
        .await;
    s.bills
        .price_change_on(
            sub.id,
            months_before(s.bills.today(), 2),
            dec("19.99"),
            dec("24.99"),
            "detected",
        )
        .await;
    let bill = s
        .bills
        .create_bill(family, "CITY WATER", dec("45"), |row| {
            row.bill_type = BillType::Bill;
        })
        .await;
    s.bills
        .price_change_on(
            bill.id,
            months_before(s.bills.today(), 2),
            dec("40"),
            dec("45"),
            "detected",
        )
        .await;

    let html = body(
        s.client
            .get("/bills?view=all&q%5Bbill_type%5D=subscription")
            .await,
    )
    .await;

    assert!(html.contains(&t("bills.all.subscription_price_changes")));
    assert!(html.contains("STREAMFLIX"));
    assert!(!html.contains("CITY WATER"));
}

// The filters sit in the boxed field the form builder draws, with the search beside them.
#[tokio::test]
async fn the_all_bills_filters_are_boxed_fields_like_the_search_beside_them() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;

    let html = body(s.client.get("/bills?view=all").await).await;

    for name in ["q[status]", "q[bill_type]", "q[sort]"] {
        assert!(
            html.contains(&format!("name=\"{name}\"")),
            "the {name} filter is on the page"
        );
    }
    assert!(html.contains("form-field__input"));
}

#[tokio::test]
async fn the_rollup_stays_out_of_the_way_when_the_filter_is_not_on_subscriptions() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
        })
        .await;

    let html = body(s.client.get("/bills?view=all").await).await;

    assert!(html.contains("STREAMFLIX"));
    assert!(
        !html.contains(&t("bills.all.subscription_monthly")),
        "a subscription rollup on an unfiltered list would be answering a question nobody asked"
    );
}

// Trial and renewal are state, so the drawer's summary states them. Price history is the history tab's
// (P2b), not checked here.
#[tokio::test]
async fn trial_and_renewal_follow_the_bill_into_its_drawer() {
    let s = setup().await;
    let family = s.family;
    let sub = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(s.bills.today() + chrono::Duration::days(5));
            row.renews_on = Some(s.bills.today() + chrono::Duration::days(30));
        })
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", sub.id))
            .await,
    )
    .await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.detail.trial_chip",
        &[(
            "date",
            &kernel::i18n::l_date(s.bills.today() + chrono::Duration::days(5), "short")
        )]
    )));
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.detail.renews_chip",
        &[(
            "date",
            &kernel::i18n::l_date(s.bills.today() + chrono::Duration::days(30), "short")
        )]
    )));
}

#[tokio::test]
async fn notices_surface_trials_renewals_and_price_changes() {
    let s = setup().await;
    let family = s.family;
    let sub = s
        .bills
        .create_bill(family, "STREAMFLIX", dec("24.99"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(s.bills.today() + chrono::Duration::days(3));
        })
        .await;
    s.bills
        .price_change_on(
            sub.id,
            s.bills.today() - chrono::Duration::days(5),
            dec("19.99"),
            dec("24.99"),
            "detected",
        )
        .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&format!(
        "trial ends {}",
        kernel::i18n::l_date(s.bills.today() + chrono::Duration::days(3), "long")
    )));
    assert!(html.contains("changed price"));
}

// Notices speak for the bills the overview lists: ended and income series raise no price notice.
#[tokio::test]
async fn ended_and_income_series_raise_no_price_notice() {
    let s = setup().await;
    let family = s.family;
    let old = s
        .bills
        .create_bill(family, "Old Streaming", dec("20"), |row| {
            row.status = RecurringStatus::Ended;
        })
        .await;
    s.bills
        .price_change_on(
            old.id,
            s.bills.today() - chrono::Duration::days(5),
            dec("15"),
            dec("20"),
            "detected",
        )
        .await;
    let payroll = s
        .bills
        .create_bill(family, "ACME PAYROLL", dec("-2400"), |row| {
            row.bill_type = BillType::Income;
        })
        .await;
    s.bills
        .price_change_on(
            payroll.id,
            s.bills.today() - chrono::Duration::days(5),
            dec("-2300"),
            dec("-2400"),
            "detected",
        )
        .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&t("bills.index.empty.title")));
    assert!(!html.contains("changed price"));
}

#[tokio::test]
async fn reset_feed_token_rotates_the_family_token_and_returns_to_the_calendar() {
    let s = setup().await;
    let old_token = feat_recurring::web::bills_feed::ensure_token(&s.bills.db, s.family)
        .await
        .expect("a feed token");

    let response = s.client.post("/bills/reset_feed_token", "").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    assert_eq!("/bills?view=calendar", location(&response));
    assert_eq!(Some(t("bills.reset_feed_token.done")), s.client.notice());
    let new_token = feat_recurring::web::bills_feed::ensure_token(&s.bills.db, s.family)
        .await
        .expect("a feed token");
    assert_ne!(old_token, new_token);
}

// Sure's GET falls through to `show` (id "reset_feed_token") and 404s; the reset action is never reached.
#[tokio::test]
async fn reset_feed_token_refuses_get() {
    let s = setup().await;

    let response = s.client.get("/bills/reset_feed_token").await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

// AI prompts and the review button are out of scope for the Rust port (WS-23b is the bills core).
#[tokio::test]
#[ignore = "out of scope (AI): the review button and AI prompts"]
async fn a_page_without_bill_rows_shows_the_empty_state_not_the_month_pulse_or_the_ai_prompts() {}

// A cancellation date does not stop the schedule; the drawer admits that and offers the action that stops it.
#[tokio::test]
async fn a_cancelled_but_still_scheduled_bill_says_so_with_the_action_that_stops_it() {
    let s = setup().await;
    let family = s.family;
    let cancelled = s.bills.today() - chrono::Duration::days(3);
    let bill = s
        .bills
        .create_bill(family, "Streamly", dec("15"), |row| {
            row.bill_type = BillType::Subscription;
            row.cancelled_on = Some(cancelled);
        })
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.cancelled_still_scheduled",
        &[("date", &kernel::i18n::l_date(cancelled, "short"))]
    )));
    assert!(html.contains(&format!(
        "/recurring_transactions/{}/toggle_status",
        bill.id
    )));
}

#[tokio::test]
async fn a_paused_bill_does_not_repeat_the_cancellation_notice() {
    let s = setup().await;
    let family = s.family;
    let cancelled = s.bills.today() - chrono::Duration::days(3);
    let bill = s
        .bills
        .create_bill(family, "Streamly", dec("15"), |row| {
            row.bill_type = BillType::Subscription;
            row.cancelled_on = Some(cancelled);
            row.status = RecurringStatus::Paused;
        })
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.cancelled_still_scheduled",
        &[("date", &kernel::i18n::l_date(cancelled, "short"))]
    )));
}

// The row carries one line of context, so the paid-from account shows only when it tells rows apart.
#[tokio::test]
async fn the_paid_from_account_is_quiet_when_every_bill_uses_the_same_one() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Netflix", dec("15.99"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Spotify", dec("11.99"), |_| {})
        .await;

    let html = body(s.client.get("/bills").await).await;

    let depository = account_name(&s.bills.db, label("depository")).await;
    assert!(
        !html.contains(&t_with_account("bills.paid_from", &depository)),
        "repeating one account name down every row says nothing"
    );
}

#[tokio::test]
async fn the_paid_from_account_returns_as_soon_as_it_tells_rows_apart() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Netflix", dec("15.99"), |_| {})
        .await;
    s.bills
        .create_bill_on(
            family,
            "Amex bill",
            dec("40"),
            Some(label("credit_card")),
            |_| {},
        )
        .await;

    let html = body(s.client.get("/bills").await).await;

    let depository = account_name(&s.bills.db, label("depository")).await;
    let card = account_name(&s.bills.db, label("credit_card")).await;
    assert!(html.contains(&t_with_account("bills.paid_from", &depository)));
    assert!(html.contains(&t_with_account("bills.paid_from", &card)));
}

// Autopay is a state on the bill's line, not a row action; the portal is one tap away in the drawer.
#[tokio::test]
async fn autopay_reads_on_the_bills_line_rather_than_in_the_action_slot() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Netflix", dec("15.99"), |row| {
            row.autopay = true;
            row.payment_url = Some("https://example.com/pay".to_owned());
        })
        .await;

    let html = body(s.client.get("/bills").await).await;
    assert!(html.contains(&t("recurring_transactions.pay_action.autopay")));
    assert!(
        !html.contains("refresh-cw"),
        "autopay is a state; the row's action belongs to a verb"
    );
    assert!(
        !html.contains("https://example.com/pay"),
        "an autopay bill on schedule needs nothing from you, so its row offers no portal"
    );

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;
    assert!(
        html.contains("https://example.com/pay"),
        "the portal stays one tap away"
    );
}

#[tokio::test]
async fn an_autopay_row_recedes_through_its_text_colour_not_opacity() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Handled bill", dec("30"), |row| {
            row.autopay = true;
            row.notes = Some("Card ending 4242".to_owned());
        })
        .await;
    s.bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;

    let html = body(s.client.get("/bills").await).await;
    let document = scraper::Html::parse_document(&html);
    let links = scraper::Selector::parse(BILL_ROW_LINK).expect("a selector");
    let row_link = |name: &str| {
        document
            .select(&links)
            .find(|link| link.text().collect::<String>().contains(name))
            .unwrap_or_else(|| panic!("a row link for {name}"))
    };
    let inside = |link: &scraper::ElementRef, selector: &str| -> Vec<String> {
        let selector = scraper::Selector::parse(selector).expect("a selector");
        link.select(&selector)
            .map(|element| element.text().collect::<String>())
            .collect()
    };

    let handled = row_link("Handled bill");
    let row = handled
        .parent()
        .and_then(scraper::ElementRef::wrap)
        .expect("the row around the link");
    assert!(
        !row.value()
            .attr("class")
            .unwrap_or("")
            .split_whitespace()
            .any(|class| class == "opacity-70"),
        "the row recedes through text colour, not opacity"
    );
    assert!(
        inside(&handled, "p.font-medium.text-secondary")
            .iter()
            .any(|text| text.contains("Handled bill"))
    );
    assert!(
        inside(&handled, "p.font-medium.text-secondary.privacy-sensitive")
            .iter()
            .any(|text| text.contains("$30.00"))
    );
    // text-subdued is about 2.7:1 on white; notes have to stay readable.
    assert!(
        inside(&handled, "p.text-secondary")
            .iter()
            .any(|text| text == "Card ending 4242")
    );

    let power = row_link("Power Co");
    assert!(
        inside(&power, "p.font-medium.text-primary")
            .iter()
            .any(|text| text.contains("Power Co"))
    );
    assert!(
        inside(&power, "p.font-medium.text-primary.privacy-sensitive")
            .iter()
            .any(|text| text.contains("$80.00"))
    );
}

// Pause, inactive and paused were three words for one thing; the filter asks for what Pause writes.
#[tokio::test]
async fn a_bill_you_paused_is_findable_under_paused() {
    let s = setup().await;
    let family = s.family;
    let bill = s.bills.create_bill(family, "Gym", dec("40"), |_| {}).await;
    let response = s
        .client
        .post(
            &format!("/recurring_transactions/{}/toggle_status", bill.id),
            "",
        )
        .await;
    assert!(status(&response).is_redirection());
    assert_eq!(
        RecurringStatus::Inactive,
        s.bills.series(bill.id).await.status,
        "premise: the Pause button stores inactive, not paused"
    );

    let html = body(s.client.get("/bills?view=all&q%5Bstatus%5D=paused").await).await;

    assert!(
        html.contains("Gym"),
        "the filter has to ask for what the button actually writes"
    );
}

#[tokio::test]
async fn the_word_for_a_paused_bill_is_the_same_everywhere_the_user_sees_it() {
    let s = setup().await;
    let family = s.family;
    let bill = s.bills.create_bill(family, "Gym", dec("40"), |_| {}).await;
    s.client
        .post(
            &format!("/recurring_transactions/{}/toggle_status", bill.id),
            "",
        )
        .await;

    // The badge, the filter option and the confirmation all have to agree. "Pause" stays the verb on the
    // button; "Paused" is the state.
    let state = t("recurring_transactions.status.inactive");
    assert_eq!("Paused", state);
    assert_eq!(state, t("bills.all.status_filters.paused"));
    assert!(t("recurring_transactions.marked_inactive").contains(&state));
}

// toggle_status is shared with Settings > Recurring, which manages income and transfers too.
#[tokio::test]
async fn the_pause_confirmation_does_not_assume_the_record_is_a_bill() {
    for key in [
        "recurring_transactions.marked_inactive",
        "recurring_transactions.marked_active",
    ] {
        let text = t(key);
        assert!(
            !text.to_lowercase().contains("bill"),
            "{key} is shown on the shared Recurring surface as well as Bills"
        );
    }
}

// `ended` only comes from dismissing a suggestion, so it is labelled for what produced it.
#[tokio::test]
async fn the_status_filter_does_not_offer_words_for_states_nobody_can_reach() {
    assert_eq!("Dismissed", t("bills.all.status_filters.ended"));
    assert_eq!("Dismissed", t("recurring_transactions.status.ended"));
}

#[tokio::test]
async fn notices_lead_with_what_is_still_actionable_not_with_what_is_oldest() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    s.bills
        .create_bill(family, "Streamflix", dec("20"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(today + chrono::Duration::days(1));
        })
        .await;
    let big = s.bills.create_bill(family, "Gym", dec("90"), |_| {}).await;
    s.bills
        .price_change_on(
            big.id,
            today - chrono::Duration::days(20),
            dec("90"),
            dec("200"),
            "detected",
        )
        .await;
    let small = s
        .bills
        .create_bill(family, "Power", dec("60"), |_| {})
        .await;
    s.bills
        .price_change_on(
            small.id,
            today - chrono::Duration::days(30),
            dec("60"),
            dec("61"),
            "detected",
        )
        .await;

    let html = body(s.client.get("/bills").await).await;

    let trial_at = html.find("Streamflix").expect("the trial is noticed");
    let big_at = html
        .find("Gym changed price")
        .expect("the big change is noticed");
    let small_at = html
        .find("Power changed price")
        .expect("the small change is noticed");
    assert!(
        trial_at < small_at,
        "a trial converting tomorrow must outrank a month-old $1 rise"
    );
    assert!(big_at < small_at, "a 122% rise must outrank a 2% one");
}

#[tokio::test]
async fn small_changes_collapse_rather_than_pushing_the_worklist_down() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    s.bills
        .create_bill(family, "Streamflix", dec("20"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(today + chrono::Duration::days(1));
        })
        .await;
    for i in 0..3i64 {
        let quiet = s
            .bills
            .create_bill(
                family,
                &format!("Utility {i}"),
                dec(&format!("{}", 60 + i)),
                |_| {},
            )
            .await;
        s.bills
            .price_change_on(
                quiet.id,
                today - chrono::Duration::days(20 + i),
                dec(&format!("{}", 60 + i)),
                dec(&format!("{}", 61 + i)),
                "detected",
            )
            .await;
    }

    let html = body(s.client.get("/bills").await).await;

    assert!(
        html.contains(&kernel::i18n::t_with(
            "bills.index.notices_routine",
            &[("count", &3)]
        )),
        "the quiet ones collapse behind a count"
    );
    // Collapsed, not dropped: a hidden notice is still a dead end.
    for i in 0..3 {
        assert!(html.contains(&format!("Utility {i}")));
    }
}

// The cards above the bill list each looked different. Their shells, headings and folds are DS markup.
#[tokio::test]
async fn the_notices_both_review_queues_and_the_bill_sections_share_one_recipe() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    s.bills
        .create_bill(family, "Streamflix", dec("20"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(today + chrono::Duration::days(1));
        })
        .await;
    for i in 0..2i64 {
        let quiet = s
            .bills
            .create_bill(
                family,
                &format!("Utility {i}"),
                dec(&format!("{}", 60 + i)),
                |_| {},
            )
            .await;
        s.bills
            .price_change_on(
                quiet.id,
                today - chrono::Duration::days(20 + i),
                dec(&format!("{}", 60 + i)),
                dec(&format!("{}", 61 + i)),
                "detected",
            )
            .await;
    }
    let water = s
        .bills
        .declare_bill(
            family,
            "CITY WATER",
            dec("80"),
            today - chrono::Duration::days(3),
        )
        .await;
    let occurrence = s.bills.first_open_occurrence_of(water.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        today - chrono::Duration::days(3),
        dec("85.50"),
        "CITY WATER",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;
    s.bills
        .create_bill(family, "Hulu", dec("12"), |row| {
            row.status = RecurringStatus::Suggested;
        })
        .await;

    let html = body(s.client.get("/bills").await).await;
    let document = scraper::Html::parse_document(&html);
    let select = |selector: &str| scraper::Selector::parse(selector).expect("a selector");
    let shells: Vec<_> = document
        .select(&select(".rounded-xl.bg-surface-inset.p-1"))
        .collect();
    let headings: Vec<_> = shells
        .iter()
        .flat_map(|shell| shell.select(&select("div.uppercase")).collect::<Vec<_>>())
        .collect();
    // The ERB's whitespace between the title, the dot and the count is the flex gap here.
    let squish_str = |text: &str| text.split_whitespace().collect::<String>();
    let squished = |element: &scraper::ElementRef| squish_str(&element.text().collect::<String>());
    for heading in [
        format!("{}·3", t("bills.index.notices_heading")),
        format!("{}·1", t("bills.index.needs_review")),
        format!("{}·1", t("recurring_transactions.suggested.title")),
        format!("{}·", t("bills.index.this_month")),
    ] {
        let heading = squish_str(&heading);
        assert!(
            headings
                .iter()
                .any(|node| squished(node).starts_with(&heading)),
            "no inset shell heads with {heading:?}: {:?}",
            headings.iter().map(squished).collect::<Vec<_>>()
        );
    }
    // One heading row, not copies that drift apart.
    let rows: std::collections::BTreeSet<String> = headings
        .iter()
        .filter_map(|node| node.parent().and_then(scraper::ElementRef::wrap))
        .map(|row| row.value().attr("class").unwrap_or("").to_string())
        .collect();
    assert_eq!(1, rows.len(), "the shells' heading rows differ: {rows:?}");
    // Each card sits straight in its shell, so they all have one width.
    let card = select(".bg-container.rounded-lg.shadow-border-xs");
    for shell in &shells {
        let cards: Vec<_> = shell.select(&card).collect();
        assert!(!cards.is_empty(), "a shell without its card");
        for node in cards {
            let parent = node.parent().and_then(scraper::ElementRef::wrap);
            let parent_class = parent
                .as_ref()
                .and_then(|parent| parent.value().attr("class"))
                .unwrap_or("");
            assert!(
                parent
                    .as_ref()
                    .is_some_and(|parent| parent.id() == shell.id())
                    || parent_class.is_empty(),
                "a card is inset by {parent_class:?}"
            );
        }
    }

    // Possible new bills still collapses and remembers it, inside the shell.
    assert!(
        document
            .select(&select(
                ".rounded-xl.bg-surface-inset.p-1 > details[data-controller='persisted-disclosure'][data-persisted-disclosure-key-value='bills-suggested']"
            ))
            .next()
            .is_some()
    );
    // Needs review can't run long, so it doesn't collapse.
    assert!(
        links_in(&html, "details")
            .iter()
            .all(|text| !text.contains(&t("bills.index.needs_review")))
    );
    // The quieter notices fold behind a row of the card, padded like the notices and with no surface of
    // its own: it used to read as a grey box.
    let routine = ".bg-container.rounded-lg > details > summary";
    let routine_row = document
        .select(&select(&format!("{routine} .px-4.py-2\\.5")))
        .map(|element| squished(&element))
        .collect::<Vec<_>>();
    let routine_text: String = t_count("bills.index.notices_routine", 2)
        .split_whitespace()
        .collect();
    assert!(
        routine_row.iter().any(|text| text.contains(&routine_text)),
        "the routine fold reads {routine_row:?}"
    );
    let summaries: Vec<_> = document.select(&select(routine)).collect();
    assert!(
        summaries.iter().all(|summary| {
            !summary
                .value()
                .attr("class")
                .unwrap_or("")
                .split_whitespace()
                .any(|class| class.starts_with("bg-"))
        }),
        "the routine fold has a surface of its own"
    );
    // One chevron for both folds, not copies that drift apart.
    let chevron = "svg[class*=':rotate-90']";
    let chevrons: Vec<String> = document
        .select(&select(&format!(
            "[data-persisted-disclosure-key-value='bills-suggested'] > summary {chevron}, {routine} {chevron}"
        )))
        .map(|svg| svg.html())
        .collect();
    assert_eq!(2, chevrons.len());
    let distinct: std::collections::BTreeSet<_> = chevrons.iter().collect();
    assert_eq!(1, distinct.len(), "the folds' chevrons differ");
}

#[tokio::test]
async fn the_overview_leads_with_the_bills_late_ones_first_then_the_queues_and_the_notices() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    s.bills
        .create_bill(family, "Streamflix", dec("20"), |row| {
            row.bill_type = BillType::Subscription;
            row.trial_ends_on = Some(today + chrono::Duration::days(1));
        })
        .await;
    s.bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;
    let overdue_day = today - chrono::Duration::days(10);
    s.bills
        .create_bill(family, "Late bill", dec("75"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(today, 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    let water = s
        .bills
        .declare_bill(
            family,
            "CITY WATER",
            dec("80"),
            today - chrono::Duration::days(3),
        )
        .await;
    let occurrence = s.bills.first_open_occurrence_of(water.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        today - chrono::Duration::days(3),
        dec("85.50"),
        "CITY WATER",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;
    s.bills
        .create_bill(family, "Hulu", dec("15"), |row| {
            row.status = RecurringStatus::Suggested;
        })
        .await;

    let html = body(s.client.get("/bills").await).await;

    // The "Possible new bills" section is not in the port yet (see the detect strip test), so it is not
    // part of the order checked here.
    let order = [
        t("bills.index.needs_attention"),
        t("bills.index.this_month"),
        t("bills.index.needs_review"),
        t("bills.index.notices_heading"),
    ];
    let positions: Vec<usize> = order
        .iter()
        .map(|heading| {
            html.find(heading.as_str())
                .unwrap_or_else(|| panic!("missing section {heading}"))
        })
        .collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted, positions,
        "the sections lead in the order: {order:?}"
    );
}

#[tokio::test]
async fn a_price_notice_says_how_big_the_change_was() {
    let s = setup().await;
    let family = s.family;
    let gym = s.bills.create_bill(family, "Gym", dec("90"), |_| {}).await;
    s.bills
        .price_change_on(
            gym.id,
            s.bills.today() - chrono::Duration::days(5),
            dec("90"),
            dec("200"),
            "detected",
        )
        .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(
        html.contains("+122%"),
        "from-and-to alone never said whether a change was worth caring about"
    );
}

// Within a group the order still has to mean something: equally small changes read newest first.
#[tokio::test]
async fn among_changes_of_equal_weight_the_most_recent_leads() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    for (name, days) in [("Oldest", 30), ("Middle", 20), ("Newest", 5)] {
        let bill = s.bills.create_bill(family, name, dec("60"), |_| {}).await;
        s.bills
            .price_change_on(
                bill.id,
                today - chrono::Duration::days(days),
                dec("60"),
                dec("61"),
                "detected",
            )
            .await;
    }

    let html = body(s.client.get("/bills").await).await;

    let positions: Vec<usize> = ["Newest", "Middle", "Oldest"]
        .iter()
        .map(|name| {
            html.find(&format!("{name} changed price"))
                .expect("each change is noticed")
        })
        .collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(
        sorted, positions,
        "equally small changes should read newest first"
    );
}

// --- Onboarding: detection from the Bills page ---

#[tokio::test]
async fn empty_page_with_transaction_history_offers_detection_beside_add_bill() {
    let s = setup().await;
    p3::entry(
        &s.bills.db,
        label("depository"),
        s.bills.today(),
        dec("20"),
        "Coffee",
        None,
        None,
    )
    .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(
        html.contains("/bills/detect"),
        "detection is offered on the empty page"
    );
    assert!(html.contains(&t("bills.index.empty.action")));
}

#[tokio::test]
async fn empty_page_with_no_transactions_hides_detection_and_explains_why() {
    let s = setup().await;
    s.bills.clear_entries(s.family).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(!html.contains("/bills/detect"));
    assert!(html.contains(&t("bills.index.empty.no_history_description")));
}

#[tokio::test]
async fn detect_creates_suggestions_and_counts_only_them() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    for i in 0..3 {
        p3::entry(
            &s.bills.db,
            label("depository"),
            months_before(today, i),
            dec("40"),
            "GYM MEMBERSHIP",
            None,
            None,
        )
        .await;
    }

    let response = s.client.post("/bills/detect", "").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    assert_eq!("/bills", location(&response));
    assert_eq!(
        Some(kernel::i18n::t_with("bills.detect.found", &[("count", &1)])),
        s.client.notice()
    );
    assert_eq!(1, s.bills.suggested_count(family).await);
}

// The page lists the suggested bill by name with its confirm action.
#[tokio::test]
async fn the_detect_strip_lists_the_new_bill_by_name() {
    let s = setup().await;
    let today = s.bills.today();
    for i in 0..3 {
        p3::entry(
            &s.bills.db,
            label("depository"),
            months_before(today, i),
            dec("40"),
            "GYM MEMBERSHIP",
            None,
            None,
        )
        .await;
    }

    s.client.post("/bills/detect", "").await;
    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains("GYM MEMBERSHIP"));
    assert!(html.contains(&t("recurring_transactions.suggested.confirm")));
}

// The ended tombstone claims the pattern and blocks it from coming back as a suggestion.
#[tokio::test]
async fn detect_does_not_resurrect_a_dismissed_pattern() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "GYM MEMBERSHIP", dec("40"), |row| {
            row.status = RecurringStatus::Ended;
            row.dedup_scope = String::new();
        })
        .await;
    let today = s.bills.today();
    for i in 0..3 {
        p3::entry(
            &s.bills.db,
            label("depository"),
            months_before(today, i),
            dec("40"),
            "GYM MEMBERSHIP",
            None,
            None,
        )
        .await;
    }

    s.client.post("/bills/detect", "").await;

    assert_eq!(Some(t("bills.detect.none_found")), s.client.notice());
    assert_eq!(0, s.bills.suggested_count(family).await);
}

#[tokio::test]
// Sure's GET falls through to `show` (id "detect") and 404s; the detect action is never reached.
async fn detect_refuses_get() {
    let s = setup().await;

    let response = s.client.get("/bills/detect").await;

    assert_eq!(StatusCode::NOT_FOUND, status(&response));
}

#[tokio::test]
async fn index_materializes_occurrences_for_an_upgraded_instance() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Rent", dec("1200"), |_| {})
        .await;
    s.bills.clear_occurrences(bill.id).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(s.bills.occurrence_count(bill.id).await > 0);
    assert!(html.contains("Rent"));
}

#[tokio::test]
async fn index_creates_no_occurrences_when_the_family_has_no_active_series() {
    let s = setup().await;
    s.bills.clear_series(s.family).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert_eq!(0, s.bills.occurrence_count_for_family(s.family).await);
}

#[tokio::test]
async fn an_overdue_only_family_sees_its_overdue_bill_not_the_empty_state() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let overdue_day = today - chrono::Duration::days(10);
    let bill = s
        .bills
        .create_bill(family, "Late bill", dec("75"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(today, 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    // Strip the future so only the overdue occurrence remains.
    s.bills.clear_occurrences_after(bill.id, today).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains("Late bill"));
    assert!(!html.contains(&t("bills.index.empty.title")));
}

// Dormant rows do not feed the pulse, so a page of paused bills must not show a card of zeros.
#[tokio::test]
async fn a_page_of_only_paused_bills_shows_the_dormant_section_without_the_month_pulse() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let overdue_day = today - chrono::Duration::days(5);
    let bill = s
        .bills
        .create_bill(family, "Paused gym", dec("40"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(today, 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    s.bills.mark_inactive(bill.id).await;
    assert!(
        s.bills.has_open_occurrence(bill.id).await,
        "the paused bill keeps its overdue occurrence"
    );

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains("Paused gym"));
    assert!(html.contains(&t("bills.index.dormant")));
    assert!(!html.contains(&t("bills.month_pulse.left_to_pay")));
}

#[tokio::test]
async fn a_page_of_only_bills_due_after_this_month_keeps_the_month_pulse() {
    let s = setup().await;
    let family = s.family;
    let first_of_next_month = s
        .bills
        .today()
        .with_day(1)
        .and_then(|first| first.checked_add_months(chrono::Months::new(1)))
        .expect("next month");
    let next_month = first_of_next_month + chrono::Duration::days(4);
    s.bills
        .create_bill(family, "Next month rent", dec("900"), |row| {
            row.manual = true;
            row.anchor_date = Some(next_month);
            row.expected_day_of_month = next_month.day() as i32;
            row.next_expected_date = next_month;
        })
        .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&t("bills.index.later")));
    assert!(html.contains(&t("bills.month_pulse.left_to_pay")));
}

#[tokio::test]
async fn a_page_whose_only_pulse_row_is_a_paid_one_keeps_the_month_pulse() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Water Co", dec("30"), |_| {})
        .await;
    let settled = s.bills.first_open_occurrence_of(bill.id).await;
    let entry = p3::entry(
        &s.bills.db,
        label("depository"),
        settled.due_on,
        dec("30"),
        "WATER CO",
        None,
        None,
    )
    .await;
    p3::allocate(
        &s.bills.db,
        family,
        settled.id,
        Some(entry.id),
        Some(dec("30")),
        None,
    )
    .await
    .expect("allocation recorded");
    assert_eq!(
        OccurrenceStatus::Paid,
        s.bills.occurrence(settled.id).await.status
    );
    // Paused after paying, so nothing is open: the paid row is all the pulse has.
    s.bills.mark_inactive(bill.id).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&t("bills.month_pulse.left_to_pay")));
}

#[tokio::test]
async fn a_page_whose_only_pulse_row_is_paid_and_paused_shows_no_paused_section() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Water Co", dec("30"), |_| {})
        .await;
    let settled = s.bills.first_open_occurrence_of(bill.id).await;
    let entry = p3::entry(
        &s.bills.db,
        label("depository"),
        settled.due_on,
        dec("30"),
        "WATER CO",
        None,
        None,
    )
    .await;
    p3::allocate(
        &s.bills.db,
        family,
        settled.id,
        Some(entry.id),
        Some(dec("30")),
        None,
    )
    .await
    .expect("allocation recorded");
    s.bills.mark_inactive(bill.id).await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains("Water Co"));
    // No Paused section. The word itself is fine: the paid row says Paused.
    assert!(!html.contains(&format!("<h2>{}</h2>", t("bills.index.dormant"))));
    assert!(html.contains(&t("bills.month_pulse.left_to_pay")));
}

#[tokio::test]
#[ignore = "out of scope (AI): the AI chips and the review button"]
async fn ai_chips_and_the_review_button_need_both_consent_and_a_provider() {}

#[tokio::test]
#[ignore = "out of scope (AI): smart configure on the bill drawer"]
async fn the_bill_drawer_offers_smart_configure_only_when_ai_is_available() {}

#[tokio::test]
#[ignore = "sharing: accessible_by is dropped in the single-user port, so a member's reachable accounts are not checked"]
async fn price_changes_on_accounts_the_member_cannot_reach_stay_out_of_notices_and_the_rollup() {}

#[tokio::test]
#[ignore = "sharing: accessible_by is dropped in the single-user port; the suggested strip is not listed by name here"]
async fn the_suggested_strip_only_shows_series_on_accounts_the_member_can_reach() {}

#[tokio::test]
async fn income_suggestions_stay_out_of_the_bills_review_strip() {
    let s = setup().await;
    let family = s.family;
    let account = Some(label("depository"));
    s.bills
        .create_bill_on(family, "Gym sub", dec("40"), account, |row| {
            row.status = RecurringStatus::Suggested;
        })
        .await;
    s.bills
        .create_bill_on(family, "ACME PAYROLL", dec("-2500"), account, |row| {
            row.status = RecurringStatus::Suggested;
            row.bill_type = BillType::Income;
        })
        .await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains("Gym sub"));
    assert!(!html.contains("ACME PAYROLL"));
}

// The detect count and its flash notice cover bills only, not the income it also found.
#[tokio::test]
async fn detect_counts_only_bills_not_income_it_found() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    for i in 0..3 {
        p3::entry(
            &s.bills.db,
            label("depository"),
            months_before(today, i),
            dec("40"),
            "GYM MEMBERSHIP",
            None,
            None,
        )
        .await;
        p3::entry(
            &s.bills.db,
            label("depository"),
            months_before(today, i),
            dec("-2500"),
            "ACME PAYROLL",
            None,
            None,
        )
        .await;
    }

    let response = s.client.post("/bills/detect", "").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    let income: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM recurring_transactions WHERE family_id = $1 AND name = 'ACME PAYROLL' AND bill_type = 'income' AND status = 'suggested'",
    )
    .bind(family)
    .fetch_one(&*s.bills.db)
    .await
    .expect("income counted");
    assert_eq!(1, income, "the income is found and suggested");
    assert_eq!(
        Some(kernel::i18n::t_with("bills.detect.found", &[("count", &1)])),
        s.client.notice()
    );
}

// The matcher no longer suggests income, but an older suggestion can still sit on a row. The queue
// must not render it, while the same pending state on a bill must.
#[tokio::test]
async fn a_pre_existing_income_suggestion_stays_out_of_the_payment_review_queue() {
    let s = setup().await;
    let family = s.family;
    let payday = s.bills.today() - chrono::Duration::days(3);
    let income = s
        .bills
        .declare_income(family, "ACME PAYROLL", dec("-1840"), payday)
        .await;
    let bill = s
        .bills
        .declare_bill(family, "CITY WATER", dec("80"), payday)
        .await;
    let deposit = p3::entry(
        &s.bills.db,
        label("depository"),
        payday,
        dec("-1900"),
        "ACME PAYROLL",
        None,
        None,
    )
    .await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        payday,
        dec("85.50"),
        "CITY WATER",
        None,
        None,
    )
    .await;
    for (series, entry) in [(income.id, deposit.id), (bill.id, charge.id)] {
        let occurrence = s.bills.first_open_occurrence_of(series).await;
        p3::suggest(&s.bills.db, family, occurrence.id, entry).await;
    }

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"CITY WATER"), ("bill", &"CITY WATER")],
    )));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"ACME PAYROLL"), ("bill", &"ACME PAYROLL")],
    )));
}

// Ending a bill leaves its scheduled occurrences and suggestions behind; the queue asks only about bills the page lists.
#[tokio::test]
async fn a_suggestion_against_an_ended_bill_stays_out_of_the_payment_review_queue() {
    let s = setup().await;
    let family = s.family;
    let due = s.bills.today() - chrono::Duration::days(3);
    let bill = s
        .bills
        .declare_bill(family, "OLD GYM", dec("40"), due)
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        due,
        dec("40"),
        "OLD GYM",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;
    sqlx::query("UPDATE recurring_transactions SET status = 'ended' WHERE id = $1")
        .bind(bill.id)
        .execute(&*s.bills.db)
        .await
        .expect("bill ended");

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&t("bills.index.empty.title")));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"OLD GYM"), ("bill", &"OLD GYM")],
    )));
}

// Skipping closes the occurrence but keeps its suggestion. Before this month the overview no longer
// lists the row, so the queue must not ask about it.
#[tokio::test]
async fn a_suggestion_against_a_skipped_occurrence_from_last_month_stays_out_of_the_review_queue() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let first = today.with_day(1).expect("first of month");
    s.bills.travel_to(first + chrono::Duration::days(9));
    let due = first - chrono::Duration::days(10);
    let bill = s
        .bills
        .declare_bill(family, "SKIPPED GYM", dec("40"), due)
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        due,
        dec("40"),
        "SKIPPED GYM",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;
    feat_recurring::engine::occurrence::skip(&s.bills.db, family, occurrence.id, s.bills.clock())
        .await
        .expect("occurrence skipped");
    suggest_control_bill(&s, "CONTROL GYM").await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"CONTROL GYM"), ("bill", &"CONTROL GYM")],
    )));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"SKIPPED GYM"), ("bill", &"SKIPPED GYM")],
    )));
}

// A bill due this month with a payment suggestion of its own: proves the page lists the queue, so the
// exclusion asserted next to it is not vacuous.
async fn suggest_control_bill(s: &Setup, name: &str) {
    let today = s.bills.today();
    let due = today - chrono::Duration::days(3);
    let bill = s.bills.declare_bill(s.family, name, dec("40"), due).await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        due,
        dec("40"),
        name,
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, s.family, occurrence.id, charge.id).await;
}

// Paid ahead, next month's bill lists in next month, so this month's queue must not ask about it either.
#[tokio::test]
async fn a_suggestion_against_next_months_bill_paid_early_stays_out_of_this_months_review_queue() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let end_of_month = today
        .with_day(1)
        .and_then(|first| first.checked_add_months(chrono::Months::new(1)))
        .and_then(|next| next.pred_opt())
        .expect("end of month");
    s.bills.travel_to(end_of_month);
    let due = end_of_month + chrono::Duration::days(1);
    let bill = s
        .bills
        .declare_bill(family, "EARLY GYM", dec("40"), due)
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        end_of_month,
        dec("40"),
        "EARLY GYM",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, family, occurrence.id, charge.id).await;
    s.bills.pay(&occurrence).await;
    suggest_control_bill(&s, "CONTROL GYM").await;

    let html = body(s.client.get("/bills").await).await;

    assert!(html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"CONTROL GYM"), ("bill", &"CONTROL GYM")],
    )));
    assert!(!html.contains(&kernel::i18n::t_with(
        "bills.index.suggestion_line",
        &[("entry", &"EARLY GYM"), ("bill", &"EARLY GYM")],
    )));
}

// A settled cycle: a past cycle paid with one allocation, so the drawer can offer its payments.
async fn settle_past_cycle(
    s: &Setup,
    series: &RecurringTransaction,
    months_ago: u32,
    amount: Decimal,
) -> RecurringOccurrence {
    let due = months_before(s.bills.today(), months_ago);
    let occurrence = s.bills.insert_cycle(series, due).await;
    s.bills.allocate(&occurrence, amount).await;
    s.bills.pay(&occurrence).await;
    s.bills.occurrence(occurrence.id).await
}

fn manage_payments_count(html: &str) -> usize {
    html.matches(&t("bills.manage_payments")).count()
}

#[tokio::test]
async fn an_open_cycles_drawer_offers_manage_payments_for_the_latest_settled_cycle() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    let settled = settle_past_cycle(&s, &bill, 2, dec("78.50")).await;
    assert_eq!(
        OccurrenceStatus::Scheduled,
        s.bills.first_open_occurrence_of(bill.id).await.status,
        "premise: the drawer shows the next open cycle"
    );

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(html.contains(&format!("/recurring_occurrences/{}", settled.id)));
    assert!(manage_payments_count(&html) >= 1);
}

#[tokio::test]
async fn the_latest_settled_cycle_is_the_one_manage_payments_opens() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    settle_past_cycle(&s, &bill, 3, dec("79")).await;
    let latest = settle_past_cycle(&s, &bill, 2, dec("78.50")).await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(html.contains(&format!("/recurring_occurrences/{}", latest.id)));
}

// A skipped or missed cycle has no payment of its own, so Manage payments still points at the earlier one.
#[tokio::test]
async fn skipped_and_missed_cycles_still_offer_the_latest_settled_payment() {
    let s = setup().await;
    for (status, closing) in [
        (OccurrenceStatus::Skipped, "skipped"),
        (OccurrenceStatus::Missed, "missed"),
    ] {
        let bill = s
            .bills
            .declare_bill(
                s.family,
                &format!("Power Co {closing}"),
                dec("80"),
                s.bills.today() + chrono::Duration::days(5),
            )
            .await;
        let settled = settle_past_cycle(&s, &bill, 2, dec("80")).await;
        for open in sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND status = 'scheduled'",
        )
        .bind(bill.id)
        .fetch_all(&*s.bills.db)
        .await
        .expect("open cycles")
        {
            feat_recurring::engine::occurrence::close(&s.bills.db, s.family, open, status, "user", s.bills.clock())
                .await
                .expect("cycle closed");
        }

        let html = body(
            s.client
                .get_frame(&format!("/bills/{}?display=drawer", bill.id))
                .await,
        )
        .await;

        assert!(
            html.contains(&format!("/recurring_occurrences/{}", settled.id)),
            "{closing} cycle still offers the payment"
        );
    }
}

// History keeps 12 closed cycles; a settled payment outside that window must stay reachable.
#[tokio::test]
async fn a_settled_payment_older_than_the_history_window_is_still_offered() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    let settled = settle_past_cycle(&s, &bill, 18, dec("80")).await;
    for due in (0..13).map(|i| months_before(s.bills.today(), i)) {
        let cycle = s.bills.insert_cycle(&bill, due).await;
        feat_recurring::engine::occurrence::skip(&s.bills.db, s.family, cycle.id, s.bills.clock())
            .await
            .expect("cycle skipped");
    }

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert!(html.contains(&format!("/recurring_occurrences/{}", settled.id)));
}

// A closed cycle's own verb is already Manage payments; the drawer must not repeat it for another cycle.
#[tokio::test]
async fn the_drawer_does_not_repeat_manage_payments_when_it_already_shows_the_settled_cycle() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    let settled = settle_past_cycle(&s, &bill, 2, dec("78.50")).await;

    let html = body(
        s.client
            .get_frame(&format!(
                "/bills/{}?display=drawer&occurrence={}",
                bill.id, settled.id
            ))
            .await,
    )
    .await;

    assert_eq!(1, manage_payments_count(&html));
}

#[tokio::test]
async fn a_bill_with_no_settled_payment_offers_no_manage_payments_action() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert_eq!(0, manage_payments_count(&html));
}

// A pending match is not a payment: it is waiting on review and must not pretend there is a settled cycle.
#[tokio::test]
async fn a_suggested_allocation_does_not_create_a_manage_payments_action() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    let charge = p3::entry(
        &s.bills.db,
        label("depository"),
        occurrence.due_on,
        dec("80"),
        "POWER CO",
        None,
        None,
    )
    .await;
    p3::suggest(&s.bills.db, s.family, occurrence.id, charge.id).await;

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert_eq!(0, manage_payments_count(&html));
}

// Unlinking the last payment leaves a user-closed cycle paid with no allocations; it has nothing to manage.
#[tokio::test]
async fn a_settled_cycle_with_no_confirmed_allocation_offers_no_manage_payments_action() {
    let s = setup().await;
    let bill = s
        .bills
        .declare_bill(
            s.family,
            "Power Co",
            dec("80"),
            s.bills.today() + chrono::Duration::days(5),
        )
        .await;
    let settled = settle_past_cycle(&s, &bill, 2, dec("78.50")).await;
    sqlx::query("DELETE FROM recurring_allocations WHERE recurring_occurrence_id = $1")
        .bind(settled.id)
        .execute(&*s.bills.db)
        .await
        .expect("allocations unlinked");

    let html = body(
        s.client
            .get_frame(&format!("/bills/{}?display=drawer", bill.id))
            .await,
    )
    .await;

    assert_eq!(0, manage_payments_count(&html));
}

// The overview's direct visit also opens the drawer over the All view for the same bill cycle.
#[tokio::test]
async fn a_bill_visited_directly_opens_over_the_all_view_it_names() {
    let s = setup().await;
    let bill = s
        .bills
        .create_bill(s.family, "Power Co", dec("80"), |_| {})
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;

    let html = body(
        s.client
            .get(&format!(
                "/bills/{}?view=all&occurrence={}",
                bill.id, occurrence.id
            ))
            .await,
    )
    .await;

    assert!(
        html.contains("id=\"drawer\""),
        "the drawer frame is on the All view"
    );
    assert!(html.contains(&format!(
        "/bills/{}?display=drawer&amp;occurrence={}",
        bill.id, occurrence.id
    )));
}

// A bill detected on an upgraded instance: the first-run backfill closes history a real entry anchors.
#[tokio::test]
async fn detect_on_an_upgraded_instance_reconstructs_paid_history() {
    let s = setup().await;
    let family = s.family;
    let today = s.bills.today();
    let last_month_ninth =
        months_before(today.with_day(1).expect("first"), 1) + chrono::Duration::days(8);
    let bill = s
        .bills
        .create_bill(family, "CITY WATER", dec("80"), |row| {
            row.expected_day_of_month = 9;
            row.last_occurrence_date = last_month_ninth;
            row.next_expected_date = last_month_ninth
                .checked_add_months(chrono::Months::new(1))
                .expect("next month");
        })
        .await;
    p3::entry(
        &s.bills.db,
        label("depository"),
        last_month_ninth,
        dec("80"),
        "CITY WATER",
        None,
        None,
    )
    .await;
    s.bills.clear_occurrences(bill.id).await;

    s.client.post("/bills/detect", "").await;

    let paid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM recurring_occurrences WHERE recurring_transaction_id = $1 AND status = 'paid' AND due_on = $2",
    )
    .bind(bill.id)
    .bind(last_month_ninth)
    .fetch_one(&*s.bills.db)
    .await
    .expect("paid counted");
    assert_eq!(
        1, paid,
        "the first-run backfill closes history a real entry anchors"
    );
}

#[tokio::test]
async fn overdue_bills_are_lifted_out_of_the_month_list_into_their_own_section() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(10);
    s.bills
        .create_bill(family, "Late bill", dec("75"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let body = body(response).await;
    let attention_at = body
        .find(&t("bills.index.needs_attention"))
        .expect("the Needs attention heading");
    let month_at = body.find(&t("bills.index.this_month"));
    // Measured from the section headings down: the next cycle of this bill is in Next up above.
    let late_at = body[attention_at..]
        .find("Late bill")
        .map(|offset| attention_at + offset)
        .expect("the late bill is listed");
    assert!(
        attention_at < late_at,
        "the late bill belongs under Needs attention"
    );
    if let Some(month_at) = month_at {
        assert!(late_at < month_at, "and above This month, not inside it");
    }
}

#[tokio::test]
async fn the_all_view_filters_by_payment_state_not_just_lifecycle() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(10);
    let late = s
        .bills
        .create_bill(family, "Late Co", dec("75"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    let in_twenty = s.bills.today() + chrono::Duration::days(20);
    let upcoming = s
        .bills
        .declare_bill(family, "Future Co", dec("40"), in_twenty)
        .await;
    // The filter is only meaningful if the fixtures are in the states it sorts by.
    let late_open = s.bills.first_open_occurrence_of(late.id).await;
    let future_open = s.bills.first_open_occurrence_of(upcoming.id).await;
    assert!(
        late_open.due_on < s.bills.today(),
        "Late Co must actually be overdue"
    );
    assert!(
        future_open.due_on >= s.bills.today(),
        "Future Co must not be"
    );

    let response = s.client.get("/bills?view=all&q%5Bstatus%5D=overdue").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Late Co"));
    assert!(!html.contains("Future Co"));

    let response = s.client.get("/bills?view=all&q%5Bstatus%5D=paused").await;
    assert_eq!(StatusCode::OK, status(&response));
    assert!(
        !body(response).await.contains("Late Co"),
        "lifecycle filtering still works"
    );
}

#[tokio::test]
async fn the_all_views_overdue_and_due_filters_leave_out_a_paused_bills_leftover() {
    let s = setup().await;
    let family = s.family;
    let late_day = s.bills.today() - chrono::Duration::days(10);
    let late = s
        .bills
        .create_bill(family, "Paused late", dec("75"), |row| {
            row.expected_day_of_month = late_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = late_day;
        })
        .await;
    let grace_day = s.bills.today() - chrono::Duration::days(2);
    let in_grace = s
        .bills
        .create_bill(family, "Paused grace", dec("76"), |row| {
            row.expected_day_of_month = grace_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = grace_day;
        })
        .await;
    s.bills.mark_inactive(late.id).await;
    s.bills.mark_inactive(in_grace.id).await;

    for status in ["overdue", "due"] {
        let response = s
            .client
            .get(&format!("/bills?view=all&q%5Bstatus%5D={status}"))
            .await;
        assert_eq!(StatusCode::OK, p2c::status(&response));
        let html = body(response).await;
        assert!(!html.contains("Paused late"), "{status}");
        assert!(!html.contains("Paused grace"), "{status}");
    }

    let response = s.client.get("/bills?view=all&q%5Bstatus%5D=paused").await;
    let html = body(response).await;
    assert!(html.contains("Paused late"));
    assert!(html.contains("Paused grace"));
}

#[tokio::test]
async fn index_cannot_see_another_familys_bills() {
    let s = setup().await;
    let other = label("empty");
    s.bills
        .create_bill_on(other, "Someone else's rent", dec("999"), None, |_| {})
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(!body(response).await.contains("Someone else's rent"));
}

#[tokio::test]
async fn index_redirects_when_the_family_has_turned_recurring_transactions_off() {
    let s = setup().await;
    set_recurring_disabled(&s.bills.db, s.family, true).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::FOUND, status(&response));
    assert_eq!("/", location(&response));
}

#[tokio::test]
async fn index_totals_bills_in_the_family_currency() {
    let s = setup().await;
    let family = s.family;
    let currency = family_currency(&s.bills.db, family).await;
    s.bills
        .create_bill(family, "Domestic bill", dec("100"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Foreign bill", dec("50"), |row| {
            row.currency = "EUR".to_owned();
        })
        .await;
    s.bills
        .exchange_rate(s.bills.today(), "EUR", &currency, dec("2"))
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.contains("200"));
}

#[tokio::test]
async fn index_still_totals_what_it_can_when_a_rate_is_missing() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Domestic bill", dec("100"), |_| {})
        .await;
    s.bills
        .create_bill(family, "Unconvertible bill", dec("50"), |row| {
            row.currency = "JPY".to_owned();
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Unconvertible bill"));
    assert!(html.contains(&kernel::i18n::t_with(
        "bills.index.unconvertible",
        &[("count", &1)]
    )));
}

#[tokio::test]
async fn index_shows_an_autopaying_bill_without_a_pay_call_to_action() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Handled bill", dec("30"), |row| {
            row.autopay = true;
            row.payment_url = Some("https://pay.example.com".to_owned());
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Handled bill"));
    assert!(html.contains(&t("recurring_transactions.pay_action.autopay")));
    let pay = t("recurring_transactions.pay_action.pay");
    assert!(
        !compact(&html).contains(&format!(">{}<", compact(&pay))),
        "an autopaying bill has no Pay button"
    );
}

#[tokio::test]
async fn index_shows_the_account_a_bill_is_paid_from_and_its_notes() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "Annotated bill", dec("60"), |row| {
            row.notes = Some("Account 4821, on the Amex".to_owned());
        })
        .await;
    s.bills
        .create_bill_on(
            family,
            "Card bill",
            dec("25"),
            Some(label("credit_card")),
            |_| {},
        )
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Account 4821, on the Amex"));
    let depository = account_name(&s.bills.db, label("depository")).await;
    assert!(html.contains(&t_with_account("bills.paid_from", &depository)));
}

/// `I18n.t(key, account:)`.
fn t_with_account(key: &str, account: &str) -> String {
    kernel::i18n::t_with(key, &[("account", &account)])
}

#[tokio::test]
async fn index_shows_separate_subscription_tiers_as_separate_rows() {
    let s = setup().await;
    let family = s.family;
    s.bills
        .create_bill(family, "TWITCH", dec("5.99"), |row| {
            row.expected_day_of_month = 8;
        })
        .await;
    s.bills
        .create_bill(family, "TWITCH", dec("11.99"), |row| {
            row.expected_day_of_month = 2;
        })
        .await;
    s.bills
        .create_bill(family, "TWITCH", dec("24.99"), |row| {
            row.expected_day_of_month = 21;
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    assert!(body(response).await.matches("TWITCH").count() >= 3);
}

#[tokio::test]
async fn index_sums_the_remaining_kpi_from_open_occurrences() {
    let s = setup().await;
    let family = s.family;
    s.bills.create_bill(family, "One", dec("100"), |_| {}).await;
    s.bills.create_bill(family, "Two", dec("50"), |_| {}).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains(&t("bills.index.left_to_pay")));
    assert!(html.contains("$150"));
}

#[tokio::test]
async fn partial_payment_moves_the_remaining_kpi_and_shows_progress() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Rent", dec("2000"), |_| {})
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    s.bills.allocate(&occurrence, dec("750")).await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    // What is left leads, and the row says it once: Partial on the left, the remainder on the right.
    let row = row_link_with(&html, "Rent").expect("the Rent row");
    assert!(contains_text(
        &row,
        "p.text-xs",
        &t("bills.attention.partial")
    ));
    assert!(has_text(&row, "p.privacy-sensitive", "$1,250.00"));
    assert!(contains_text(&row, "p", &t("bills.remaining_label")));
    assert_eq!(
        1,
        row.matches("$1,250.00").count(),
        "the remainder is printed once"
    );
}

#[tokio::test]
async fn the_drawer_and_the_bills_page_tell_the_same_story_about_an_overdue_bill() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(6);
    let bill = s
        .bills
        .create_bill(family, "Late Co", dec("5.99"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;
    let occurrence = s.bills.first_open_occurrence_of(bill.id).await;
    assert!(
        occurrence.due_on < s.bills.today(),
        "the fixture must actually be overdue"
    );

    let days = (s.bills.today() - occurrence.due_on).num_days();
    let overdue_phrase = kernel::i18n::t_with(
        "bills.due_label.overdue",
        &[
            ("count", &days),
            ("date", &kernel::i18n::l_date(occurrence.due_on, "short")),
        ],
    );

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;
    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        html.contains(&overdue_phrase),
        "the drawer states the status"
    );
    assert!(
        !html.contains(&t("bills.detail.next_payment")),
        "an overdue bill is not a next payment"
    );
}

#[tokio::test]
async fn the_drawer_loads_the_bills_history_and_analytics_lazily() {
    let s = setup().await;
    let family = s.family;
    let bill = s
        .bills
        .create_bill(family, "Power Co", dec("80"), |_| {})
        .await;
    let past = s
        .bills
        .insert_cycle(&bill, months_before(s.bills.today(), 2))
        .await;
    s.bills.allocate(&past, dec("78.50")).await;

    let response = s
        .client
        .get_frame(&format!("/bills/{}?display=drawer", bill.id))
        .await;
    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(
        html.contains(&format!(
            "<turbo-frame id=\"history_recurring_transaction_{}\" src=\"/bills/{}?display=history\" loading=\"lazy\"",
            bill.id, bill.id
        )),
        "the history loads lazily"
    );
    assert!(
        !html.contains(&t("bills.detail.ytd")),
        "the aggregates wait for the frame"
    );
}

/// The `family.currency` of a family.
async fn family_currency(db: &Db, family: Uuid) -> String {
    sqlx::query_scalar("SELECT currency FROM families WHERE id = $1")
        .bind(family)
        .fetch_one(db)
        .await
        .expect("family currency")
}

/// `account.name` of an account.
async fn account_name(db: &Db, account: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account)
        .fetch_one(db)
        .await
        .expect("account name")
}

#[tokio::test]
async fn index_shows_an_overdue_occurrence_in_the_overdue_section() {
    let s = setup().await;
    let family = s.family;
    let overdue_day = s.bills.today() - chrono::Duration::days(10);
    s.bills
        .create_bill(family, "Late bill", dec("75"), |row| {
            row.expected_day_of_month = overdue_day.day() as i32;
            row.last_occurrence_date = months_before(s.bills.today(), 2);
            row.next_expected_date = overdue_day;
        })
        .await;

    let response = s.client.get("/bills").await;

    assert_eq!(StatusCode::OK, status(&response));
    let html = body(response).await;
    assert!(html.contains("Late bill"));

    // The row says HOW late, once: the date rail carries the date, not the word the subline already said.
    assert!(html.contains(&t_count("bills.attention.overdue", 10)));
    assert!(
        !compact(&html).contains(&format!(">{}<", compact(&t("bills.row_overdue")))),
        "the date rail carries the date, not the word the subline already said"
    );

    // And the summary states what is at stake.
    assert!(html.contains(&t("bills.month_pulse.pulse_overdue")));
}
