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

#[path = "common/p3.rs"]
mod p3;
#[path = "common/p2c.rs"]
mod p2c;

use axum::http::StatusCode;
use chrono::Datelike;
use p2c::*;
use p3::{contains_text, count, enable_preview, family_of, has_text, label};
use rust_decimal::Decimal;
use uuid::Uuid;

/// `BILL_ROW_LINK`: a bill row's drawer link (the scope leaves out Next up, whose items open the same
/// drawer URL from outside the lists).
const BILL_ROW_LINK: &str = "[class~='@container'] a[data-turbo-frame=drawer][href*='display=drawer']";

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
    s.bills
        .set_depository_balance(family, dec("5000"))
        .await;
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
        assert_eq!(0, framed, "{path} frames something in container-inset on the page");
    }

    let html = body(s.client.get("/bills").await).await;
    assert!(
        has_text(&html, "main .bg-surface-inset h2", &t("bills.index.this_month")),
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
        count(&html, "[data-controller~=clickable-row].hover\\:bg-surface-hover")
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
    assert!(contains_text(&link, "p.text-xs", &t("bills.attention.paused")));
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
    assert!(has_text(&html, "main h2", &t("bills.all.status_filters.paused")));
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
        lines.iter().any(|line| line.contains(&t("recurring_transactions.status.inactive"))),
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
