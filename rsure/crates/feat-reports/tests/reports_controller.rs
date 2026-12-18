use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    response::IntoResponse,
};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, Months, NaiveDate, Utc};
use kernel::{
    auth::{cookie_key, session_cookie},
    models::{Family, Session},
    test_support::{self, TestDb, identify},
};
use tower::ServiceExt;

struct Reports {
    db: TestDb,
    router: Router,
    cookie: String,
}

impl Reports {
    async fn signed_in() -> Self {
        kernel::i18n::ensure_loaded();
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.expect("Sure fixtures");
        let state = test_support::app_state(&db);
        let session = Session::create(
            &db,
            identify("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .expect("authenticated session");
        let cookie = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id))
            .into_response()
            .headers()[header::SET_COOKIE]
            .to_str()
            .expect("signed cookie")
            .split(';')
            .next()
            .expect("session cookie")
            .to_owned();
        let router =
            kernel::auth::protect(ui::context::layer(feat_reports::routes(), &state), &state)
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    kernel::localize::localize,
                ))
                .with_state(state);
        Self { db, router, cookie }
    }

    async fn get(&self, path: &str) -> String {
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::COOKIE, &self.cookie)
                    .body(Body::empty())
                    .expect("GET request"),
            )
            .await
            .expect("route response");
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("report body");
        String::from_utf8(bytes.to_vec()).expect("UTF-8 report")
    }

    async fn spend(
        &self,
        name: &str,
        amount: i32,
        category: Option<uuid::Uuid>,
        tag: Option<uuid::Uuid>,
    ) {
        let now = Utc::now().naive_utc();
        let transaction: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (category_id, kind, created_at, updated_at)
             VALUES ($1, 'standard', $2, $2) RETURNING id",
        )
        .bind(category)
        .bind(now)
        .fetch_one(&*self.db)
        .await
        .expect("report transaction");
        sqlx::query(
            "INSERT INTO entries (account_id, name, date, amount, currency, entryable_type, entryable_id, created_at, updated_at)
             VALUES ($1, $2, $3, $4, 'USD', 'Transaction', $5, $6, $6)",
        )
        .bind(identify("depository"))
        .bind(name)
        .bind(self.today().await)
        .bind(amount)
        .bind(transaction)
        .bind(now)
        .execute(&*self.db)
        .await
        .expect("report entry");
        if let Some(tag) = tag {
            sqlx::query(
                "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at)
                 VALUES ($1, 'Transaction', $2, $3, $3)",
            )
            .bind(tag)
            .bind(transaction)
            .bind(now)
            .execute(&*self.db)
            .await
            .expect("report entry tag");
        }
    }

    async fn enable_preview(&self) {
        sqlx::query(
            "UPDATE users SET preferences = jsonb_set(COALESCE(preferences, '{}'::jsonb),
             '{preview_features_enabled}', 'true') WHERE id = $1",
        )
        .bind(identify("family_admin"))
        .execute(&*self.db)
        .await
        .expect("enable preview features");
    }

    async fn today(&self) -> NaiveDate {
        Family::find(&self.db, identify("dylan_family"))
            .await
            .expect("query family")
            .expect("fixture family")
            .local_date(Utc::now())
    }

    async fn page(&self, path: &str) -> scraper::Html {
        scraper::Html::parse_document(&self.get(path).await)
    }
}

#[tokio::test]
async fn each_report_period_renders_screen_print_and_picker() {
    let reports = Reports::signed_in().await;
    for kind in [
        "monthly",
        "quarterly",
        "ytd",
        "last_6_months",
        "last_12_months",
        "all_time",
    ] {
        let screen = reports.get(&format!("/reports?period_type={kind}")).await;
        let print = reports
            .get(&format!("/reports/print?period_type={kind}"))
            .await;
        assert!(
            screen.contains("data-section-key=\"transactions_breakdown\""),
            "{kind}"
        );
        assert!(screen.contains("data-section-key=\"net_worth\""), "{kind}");
        assert!(print.contains("tufte-report"), "{kind}");
        assert!(print.contains("Financial Report"), "{kind}");
        assert!(!print.contains("data-sortable-list-id"), "{kind}");
    }
    for kind in ["monthly", "quarterly", "ytd"] {
        let picker = reports
            .get(&format!("/reports/picker?period_type={kind}"))
            .await;
        assert!(picker.contains("id=\"reports_picker\""), "{kind}");
        assert!(picker.contains("start_date="), "{kind}");
    }
}

#[tokio::test]
async fn index_swaps_reversed_custom_dates_and_omits_all_time_previous_comparison() {
    let reports = Reports::signed_in().await;
    let html = reports
        .get("/reports?period_type=custom&start_date=2026-06-30&end_date=2026-06-01")
        .await;
    assert!(html.contains("The dates have been swapped."));
    assert!(html.contains("value=\"2026-06-01\""));
    assert!(html.contains("value=\"2026-06-30\""));
    let all_time = reports.get("/reports?period_type=all_time").await;
    assert!(!all_time.contains("vs previous period"));
}
#[tokio::test]
async fn preview_sections_require_the_current_members_preview_preference() {
    let reports = Reports::signed_in().await;
    let uri = "/reports?period_type=all_time";
    sqlx::query("UPDATE users SET preferences = jsonb_build_object('preview_features_enabled', false) WHERE id = $1")
        .bind(identify("family_admin")).execute(&*reports.db).await.expect("turn preview off");
    let page = reports.get(uri).await;
    assert!(!page.contains("data-section-key=\"spending_vs_normal\""));
    assert!(!page.contains("trend_category_ids[]"));
    sqlx::query("UPDATE users SET preferences = jsonb_build_object('preview_features_enabled', true) WHERE id = $1")
        .bind(identify("family_admin")).execute(&*reports.db).await.expect("turn preview on");
    let page = reports.get(uri).await;
    assert!(page.contains("data-section-key=\"spending_vs_normal\""));
    assert!(page.contains("trend_category_ids[]"));
}

#[tokio::test]
async fn loading_the_current_month_without_a_budget_is_read_only() {
    let reports = Reports::signed_in().await;
    let family = Family::find(&reports.db, identify("dylan_family"))
        .await
        .expect("query family")
        .expect("fixture family");
    let today = family.local_date(Utc::now());
    let start = today.with_day(1).expect("first of month");
    let end = (start + Months::new(1)).pred_opt().expect("last of month");
    sqlx::query("UPDATE budgets SET start_date = start_date - 4000, end_date = end_date - 4000 WHERE family_id = $1 AND start_date = $2 AND end_date = $3")
        .bind(family.id).bind(start).bind(end).execute(&*reports.db).await.expect("move fixture budget out of the current month");
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM budgets WHERE family_id = $1")
        .bind(family.id)
        .fetch_one(&*reports.db)
        .await
        .expect("budgets counted");
    let budget: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM budgets WHERE family_id = $1 AND start_date = $2 AND end_date = $3",
    )
    .bind(family.id)
    .bind(start)
    .bind(end)
    .fetch_one(&*reports.db)
    .await
    .expect("current budget counted");
    assert_eq!(budget, 0, "fixtures do not have a budget for this month");
    let html = reports.get("/reports").await;
    assert!(html.contains("0%"));
    assert!(html.contains("of budget used"));
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM budgets WHERE family_id = $1")
        .bind(family.id)
        .fetch_one(&*reports.db)
        .await
        .expect("budgets counted after request");
    assert_eq!(after, before);
}

#[tokio::test]
async fn a_family_without_active_accounts_gets_the_empty_state() {
    let reports = Reports::signed_in().await;
    sqlx::query("UPDATE accounts SET status = 'closed' WHERE family_id = $1")
        .bind(identify("dylan_family"))
        .execute(&*reports.db)
        .await
        .expect("close fixture accounts");
    let html = reports.get("/reports").await;
    assert!(html.contains("No Data Available"));
    assert!(!html.contains("data-section-key=\"transactions_breakdown\""));
}
#[tokio::test]
async fn index_shows_the_share_of_this_months_budget_allocation_already_spent() {
    use analytics::{income_statement::IncomeStatement, scope::FamilyScope};
    use kernel::{money::round, period::Period};
    use rust_decimal::Decimal;
    use uuid::Uuid;

    let reports = Reports::signed_in().await;
    let family = Family::find(&reports.db, identify("dylan_family"))
        .await
        .expect("query family")
        .expect("fixture family");
    let today = family.local_date(Utc::now());
    let start = today.with_day(1).expect("first of month");
    let end = (start + Months::new(1)).pred_opt().expect("last of month");
    let budget: Uuid = sqlx::query_scalar("SELECT id FROM budgets WHERE family_id = $1 AND start_date = $2 AND end_date = $3 AND user_id IS NULL")
        .bind(family.id).bind(start).bind(end).fetch_one(&*reports.db).await.expect("fixture budget");
    let allocation = sqlx::query(
        "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at)
         SELECT $1, id, 500, $2, $3, $3 FROM categories
         WHERE family_id = $4 AND parent_id IS NULL ORDER BY id LIMIT 1",
    )
    .bind(budget)
    .bind(&family.currency)
    .bind(Utc::now().naive_utc())
    .bind(family.id)
    .execute(&*reports.db)
    .await
    .expect("one parent category allocated");
    assert_eq!(allocation.rows_affected(), 1);

    let scope = FamilyScope::load(&reports.db, family.id, today)
        .await
        .expect("analytics scope");
    let period = Period::custom(start, end).expect("current month");
    let statement = IncomeStatement::new((*reports.db).clone(), scope, None);
    let spent = statement
        .net_category_totals(&period)
        .await
        .expect("budget actual spending")
        .total_net_expense;
    let percent = round(spent / Decimal::from(5), 1).normalize();
    let html = reports.get("/reports").await;
    let page = scraper::Html::parse_document(&html);
    assert!(
        page.root_element()
            .text()
            .any(|text| text.trim() == format!("{percent}%")),
        "allocated percentage {percent}%, page cards: {:?}",
        page.select(&selector("p.privacy-sensitive"))
            .map(|node| node.text().collect::<String>())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn period_links_keep_the_family_tags_and_explicit_trend_granularity() {
    use uuid::Uuid;

    let reports = Reports::signed_in().await;
    let tags: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM tags WHERE family_id = $1 ORDER BY id LIMIT 2")
            .bind(identify("dylan_family"))
            .fetch_all(&*reports.db)
            .await
            .expect("fixture tags");
    let first = tags.first().expect("at least one fixture tag");
    let foreign = Uuid::new_v4();
    let html = reports.get(&format!("/reports?period_type=quarterly&filter_tag_ids%5B%5D={first}&filter_tag_ids%5B%5D={foreign}&trend_granularity=month")).await;
    let page = scraper::Html::parse_document(&html);
    let anchors = scraper::Selector::parse("a[href]").expect("link selector");
    assert!(
        page.select(&anchors)
            .filter_map(|anchor| anchor.value().attr("href"))
            .any(|href| href.starts_with("/reports?period_type=monthly")
                && href.contains(&first.to_string())
                && href.contains("trend_granularity=month")
                && !href.contains(&foreign.to_string()))
    );
    let checked =
        scraper::Selector::parse("input[name='filter_tag_ids[]'][checked]").expect("tag selector");
    assert!(
        page.select(&checked)
            .any(|input| input.value().attr("value") == Some(&first.to_string()))
    );
}

fn selector(value: &str) -> scraper::Selector {
    scraper::Selector::parse(value).unwrap_or_else(|_| panic!("invalid selector {value}"))
}

fn report_period_url(kind: &str, start: NaiveDate, end: NaiveDate) -> String {
    format!("/reports?period_type={kind}&start_date={start}&end_date={end}")
}

fn calendar_month(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("first of month")
}

fn window_end(start: NaiveDate, months: u32) -> NaiveDate {
    (start + Months::new(months))
        .pred_opt()
        .expect("last day in window")
}

fn assert_report_link(page: &scraper::Html, href: &str) {
    assert!(
        page.select(&selector("a[href]"))
            .any(|element| element.value().attr("href") == Some(href)),
        "missing link to {href}"
    );
}

#[tokio::test]
async fn monthly_period_navigation_shows_previous_month_link() {
    let reports = Reports::signed_in().await;
    let previous = calendar_month(reports.today().await) - Months::new(1);
    let page = reports.page("/reports?period_type=monthly").await;
    assert_report_link(
        &page,
        &report_period_url("monthly", previous, window_end(previous, 1)),
    );
    assert_eq!(
        page.select(&selector("a[aria-label='Previous period']"))
            .count(),
        1
    );
}

#[tokio::test]
async fn monthly_period_navigation_disables_next_arrow_on_current_month() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports?period_type=monthly").await;
    assert_eq!(
        page.select(&selector("button[disabled][aria-label='Next period']"))
            .count(),
        1
    );
}

#[tokio::test]
async fn monthly_period_navigation_shows_next_month_link_on_past_month() {
    let reports = Reports::signed_in().await;
    let start = calendar_month(reports.today().await) - Months::new(2);
    let page = reports
        .page(&report_period_url("monthly", start, window_end(start, 1)))
        .await;
    let next = start + Months::new(1);
    assert_report_link(
        &page,
        &report_period_url("monthly", next, window_end(next, 1)),
    );
}

#[tokio::test]
async fn period_arrows_carry_their_keyboard_shortcuts() {
    let reports = Reports::signed_in().await;
    let start = calendar_month(reports.today().await) - Months::new(2);
    let page = reports
        .page(&report_period_url("monthly", start, window_end(start, 1)))
        .await;
    for (shortcut, label) in [
        ("ArrowLeft", "Previous period (←)"),
        ("ArrowRight", "Next period (→)"),
    ] {
        assert_eq!(
            page.select(&selector(&format!(
                "a[aria-keyshortcuts='{shortcut}'][data-hotkey='{shortcut}']"
            )))
            .count(),
            1
        );
        assert!(
            page.select(&selector("[role='tooltip']")).any(|node| node
                .text()
                .collect::<String>()
                .trim()
                == label),
            "missing tooltip {label}"
        );
    }
}

#[tokio::test]
async fn quarterly_period_navigation_shows_previous_and_next_quarter_links() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let current = calendar_month(today) - Months::new(today.month0() % 3);
    let previous = current - Months::new(3);
    let current_page = reports.page("/reports?period_type=quarterly").await;
    let past_url = report_period_url("quarterly", previous, window_end(previous, 3));
    assert_report_link(&current_page, &past_url);
    let past_page = reports.page(&past_url).await;
    assert_report_link(
        &past_page,
        &report_period_url("quarterly", current, window_end(current, 3)),
    );
}

#[tokio::test]
async fn custom_period_hides_period_display() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let page = reports
        .page(&report_period_url("custom", today - Months::new(1), today))
        .await;
    assert_eq!(
        page.select(&selector(
            "a[aria-label='Previous period'], a[aria-label='Next period']"
        ))
        .count(),
        0
    );
}

#[tokio::test]
async fn ytd_period_navigation_shows_previous_year_link() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let previous = NaiveDate::from_ymd_opt(today.year() - 1, 1, 1).expect("previous year");
    let page = reports.page("/reports?period_type=ytd").await;
    assert_report_link(
        &page,
        &report_period_url("ytd", previous, window_end(previous, 12)),
    );
}

#[tokio::test]
async fn ytd_period_navigation_disables_next_arrow_on_current_year() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports?period_type=ytd").await;
    assert_eq!(
        page.select(&selector("button[disabled][aria-label='Next period']"))
            .count(),
        1
    );
}

#[tokio::test]
async fn last_12_months_navigation_shifts_by_twelve_months() {
    let reports = Reports::signed_in().await;
    let start = calendar_month(reports.today().await) - Months::new(35);
    let page = reports
        .page(&report_period_url(
            "last_12_months",
            start,
            window_end(start, 12),
        ))
        .await;
    for adjacent in [start - Months::new(12), start + Months::new(12)] {
        assert_report_link(
            &page,
            &report_period_url("last_12_months", adjacent, window_end(adjacent, 12)),
        );
    }
}

#[tokio::test]
async fn last_12_months_next_link_clamps_at_the_latest_window() {
    let reports = Reports::signed_in().await;
    let latest = calendar_month(reports.today().await) - Months::new(11);
    let start = latest - Months::new(5);
    let page = reports
        .page(&report_period_url(
            "last_12_months",
            start,
            window_end(start, 12),
        ))
        .await;
    assert_report_link(
        &page,
        &report_period_url("last_12_months", latest, window_end(latest, 12)),
    );
    let unclamped = start + Months::new(12);
    let unclamped_url = report_period_url("last_12_months", unclamped, window_end(unclamped, 12));
    assert!(
        page.select(&selector("a[href]"))
            .all(|element| element.value().attr("href") != Some(&unclamped_url))
    );
}

#[tokio::test]
async fn last_6_months_default_start_date_is_consistent_with_navigation() {
    let reports = Reports::signed_in().await;
    let latest = calendar_month(reports.today().await) - Months::new(5);
    let start = latest - Months::new(6);
    let page = reports
        .page(&report_period_url(
            "last_6_months",
            start,
            window_end(start, 6),
        ))
        .await;
    assert_report_link(
        &page,
        &report_period_url("last_6_months", latest, window_end(latest, 6)),
    );
}

#[tokio::test]
async fn last_6_months_next_window_extends_to_current_month_end_when_crossing_boundary() {
    let reports = Reports::signed_in().await;
    let current = calendar_month(reports.today().await);
    let start = current - Months::new(12);
    let page = reports
        .page(&report_period_url(
            "last_6_months",
            start,
            window_end(start, 6),
        ))
        .await;
    assert_report_link(
        &page,
        &report_period_url(
            "last_6_months",
            current - Months::new(5),
            window_end(current, 1),
        ),
    );
}

#[tokio::test]
async fn all_time_runs_from_the_first_transaction_or_trade_to_today() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let first: NaiveDate = sqlx::query_scalar(
        "SELECT MIN(e.date) FROM entries e JOIN accounts a ON a.id = e.account_id
         WHERE a.family_id = $1 AND e.entryable_type IN ('Transaction', 'Trade') AND e.date <= $2",
    )
    .bind(identify("dylan_family"))
    .bind(today)
    .fetch_one(&*reports.db)
    .await
    .expect("first activity");
    let page = reports.page("/reports?period_type=all_time").await;
    let print = selector("a[href^='/reports/print']");
    let expected =
        report_period_url("all_time", first, today).replacen("/reports", "/reports/print", 1);
    assert!(
        page.select(&print)
            .any(|element| element.value().attr("href") == Some(&expected)),
        "print URL should retain the first activity date and today"
    );
}

#[tokio::test]
async fn all_time_ignores_scheduled_entries_after_today() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let scheduled = today + Months::new(1);
    sqlx::query(
        "UPDATE entries SET date = $2
         FROM accounts a WHERE entries.account_id = a.id AND a.family_id = $1
         AND entries.entryable_type IN ('Transaction', 'Trade')",
    )
    .bind(identify("dylan_family"))
    .bind(scheduled)
    .execute(&*reports.db)
    .await
    .expect("schedule fixture activity");
    let page = reports.page("/reports?period_type=all_time").await;
    let print = selector("a[href^='/reports/print']");
    let expected = report_period_url("all_time", calendar_month(today), today).replacen(
        "/reports",
        "/reports/print",
        1,
    );
    assert!(
        page.select(&print)
            .any(|element| element.value().attr("href") == Some(&expected)),
        "scheduled entries should not define the range"
    );
}

#[tokio::test]
async fn index_handles_invalid_date_parameters_gracefully() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let html = reports
        .get("/reports?period_type=custom&start_date=invalid&end_date=2026-99-99")
        .await;
    assert!(html.contains(&format!("value=\"{}\"", today - Months::new(1))));
    assert!(html.contains(&format!("value=\"{today}\"")));
}

fn form_with_checkbox<'a>(page: &'a scraper::Html, name: &str) -> scraper::ElementRef<'a> {
    let checkbox = selector(&format!("input[type='checkbox'][name='{name}']"));
    page.select(&selector("form[action='/reports']"))
        .find(|form| form.select(&checkbox).next().is_some())
        .unwrap_or_else(|| panic!("missing reports form with checkbox {name}"))
}

fn assert_hidden(form: scraper::ElementRef<'_>, name: &str, value: &str) {
    assert!(
        form.select(&selector(&format!("input[type='hidden'][name='{name}']")))
            .any(|element| element.value().attr("value") == Some(value)),
        "missing hidden {name}={value}"
    );
}

#[tokio::test]
async fn category_trend_apply_keeps_the_tag_filter() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let tag = identify("one");
    let category = identify("food_and_drink");
    let page = reports.page(&format!(
        "/reports?period_type=monthly&filter_tag_ids%5B%5D={tag}&trend_category_ids%5B%5D={category}"
    )).await;
    let form = form_with_checkbox(&page, "trend_category_ids[]");
    assert_hidden(form, "filter_tag_ids[]", &tag.to_string());
}

#[tokio::test]
async fn tag_filter_apply_keeps_the_trend_selection_and_granularity() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let category = identify("food_and_drink");
    let tag = identify("one");
    let page = reports.page(&format!(
        "/reports?period_type=monthly&trend_category_ids%5B%5D={category}&trend_granularity=year&filter_tag_ids%5B%5D={tag}"
    )).await;
    let form = form_with_checkbox(&page, "filter_tag_ids[]");
    assert_hidden(form, "trend_category_ids[]", &category.to_string());
    assert_hidden(form, "trend_granularity", "year");
}

#[tokio::test]
async fn category_trend_header_shows_the_active_tags() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let category = identify("food_and_drink");
    let tag = identify("one");
    let page = reports.page(&format!(
        "/reports?period_type=monthly&trend_category_ids%5B%5D={category}&filter_tag_ids%5B%5D={tag}"
    )).await;
    let tag_header = selector("[data-testid='category-trend-tags']");
    assert!(
        page.select(&tag_header)
            .any(|element| element.text().collect::<String>().contains("Trips"))
    );
}

#[tokio::test]
async fn period_links_keep_the_trend_selection_and_granularity() {
    let reports = Reports::signed_in().await;
    let category = identify("food_and_drink");
    let page = reports.page(&format!(
        "/reports?period_type=custom&start_date=2023-01-01&trend_category_ids%5B%5D={category}&trend_granularity=year"
    )).await;
    assert!(
        page.select(&selector(
            "a[href*='period_type=monthly'][href*='trend_granularity=year']"
        ))
        .any(|element| element
            .value()
            .attr("href")
            .is_some_and(|href| href.contains(&category.to_string())))
    );
}

#[tokio::test]
async fn custom_date_form_omits_an_automatic_granularity() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let page = reports
        .page("/reports?period_type=custom&start_date=2023-01-01")
        .await;
    assert_eq!(
        page.select(&selector("form input[name='trend_granularity']"))
            .count(),
        0
    );
}

#[tokio::test]
async fn custom_date_form_keeps_an_explicit_granularity() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let page = reports
        .page("/reports?period_type=custom&start_date=2023-01-01&trend_granularity=year")
        .await;
    let dates = page
        .select(&selector("form[data-controller='auto-submit-form']"))
        .next()
        .expect("custom date form");
    assert_hidden(dates, "trend_granularity", "year");
    assert_hidden(
        form_with_checkbox(&page, "filter_tag_ids[]"),
        "trend_granularity",
        "year",
    );
    assert_hidden(
        form_with_checkbox(&page, "trend_category_ids[]"),
        "trend_granularity",
        "year",
    );
}

#[tokio::test]
async fn trend_chart_lists_its_values_in_a_data_table() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let category = identify("food_and_drink");
    reports.spend("Trend table", 40, Some(category), None).await;
    let page = reports
        .page(&format!(
            "/reports?period_type=last_6_months&trend_category_ids%5B%5D={category}"
        ))
        .await;
    let details = page
        .select(&selector("details table"))
        .find(|table| table.select(&selector("th[scope='row']")).count() == 6)
        .expect("six month category trend fallback table");
    assert!(details.select(&selector("caption")).next().is_some());
    assert!(details.select(&selector("th[scope='col']")).count() >= 2);
}

#[tokio::test]
async fn amount_sort_link_keeps_the_trend_selection_and_granularity() {
    let reports = Reports::signed_in().await;
    let category = identify("food_and_drink");
    let page = reports.page(&format!(
        "/reports?period_type=last_6_months&trend_category_ids%5B%5D={category}&trend_granularity=year"
    )).await;
    assert!(
        page.select(&selector(
            "a[href*='sort_by=amount'][href*='trend_granularity=year']"
        ))
        .any(|element| element
            .value()
            .attr("href")
            .is_some_and(|href| href.contains(&category.to_string())))
    );
}

#[tokio::test]
async fn no_trend_chart_renders_without_a_category_selection() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    let page = reports.page("/reports?period_type=last_6_months").await;
    assert_eq!(
        page.select(&selector("[data-controller~='multi-series-chart']"))
            .count(),
        0
    );
}

#[tokio::test]
async fn index_lets_keyboard_users_scroll_the_breakdown_table() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports?period_type=all_time").await;
    assert!(
        page.select(&selector(
            "[role='region'][tabindex='0'][aria-label='Expenses'] table"
        ))
        .next()
        .is_some()
    );
}

#[tokio::test]
async fn index_lets_keyboard_users_scroll_the_trends_and_net_worth_tables() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports?period_type=all_time").await;
    for label in ["Monthly Breakdown", "Assets", "Liabilities"] {
        assert!(
            page.select(&selector(&format!(
                "[role='region'][tabindex='0'][aria-label='{label}'] table"
            )))
            .next()
            .is_some(),
            "missing focusable region {label}"
        );
    }
}

#[tokio::test]
async fn tag_filter_lists_the_familys_tags_and_checks_the_selected_ones() {
    let reports = Reports::signed_in().await;
    let [first, second, other] = ["one", "two", "three"].map(identify);
    let page = reports
        .page(&format!(
            "/reports?filter_tag_ids%5B%5D={first}&filter_tag_ids%5B%5D={second}"
        ))
        .await;
    let form = form_with_checkbox(&page, "filter_tag_ids[]");
    for (tag, checked) in [(first, true), (second, true), (other, false)] {
        let control = selector(&format!("input[name='filter_tag_ids[]'][value='{tag}']"));
        let option = form.select(&control).next().expect("family tag checkbox");
        assert_eq!(option.value().attr("checked").is_some(), checked, "{tag}");
    }
}

#[tokio::test]
async fn monthly_breakdown_month_names_link_to_that_months_report_with_selected_tags() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let first = calendar_month(today) - Months::new(1);
    let first_end = window_end(first, 1);
    let tag = identify("one");
    let page = reports
        .page(&format!(
            "/reports?period_type=last_6_months&filter_tag_ids%5B%5D={tag}"
        ))
        .await;
    let links =
        selector("[role='region'][aria-label='Monthly Breakdown'] a[href*='period_type=monthly']");
    assert!(
        page.select(&links)
            .filter_map(|element| element.value().attr("href"))
            .any(|href| href.contains(&format!("start_date={first}"))
                && href.contains(&format!("end_date={first_end}"))
                && href.contains(&format!("filter_tag_ids%5B%5D={tag}")))
    );
}

#[tokio::test]
async fn section_list_posts_to_the_reports_endpoint_under_the_reports_keys() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports").await;
    let list = selector(
        "[data-controller~='sortable-list'][data-sortable-list-url-value='/reports/update_preferences']",
    );
    let preference = page.select(&list).next().expect("reports section list");
    assert_eq!(
        preference.value().attr("data-sortable-list-param-value"),
        Some("preferences.reports_section_order")
    );
    let section = page
        .select(&selector("section[data-section-key='net_worth']"))
        .next()
        .expect("net worth section");
    assert_eq!(
        section.value().attr("aria-label"),
        Some(
            "Net Worth section. Press Enter or Space to grab for reordering, then use arrow keys to move."
        )
    );
    assert!(
        page.select(&selector(
            "[data-reports-section-url-value], [data-reports-section-preference-key-value]"
        ))
        .next()
        .is_none(),
        "collapse should use the controller's default URL and preference key"
    );
}

#[tokio::test]
async fn index_provides_the_download_toasts_the_desktop_app_shows() {
    let reports = Reports::signed_in().await;
    let page = reports.page("/reports").await;
    assert_eq!(
        page.select(&selector("template#desktop-download-complete[data-message='Download complete'][data-description='The file is in your Downloads folder.']"))
            .count(),
        1
    );
    assert_eq!(
        page.select(&selector(
            "template#desktop-download-failed[data-message='Download failed. Please try again.']"
        ))
        .count(),
        1
    );
}

#[tokio::test]
async fn breakdown_rows_link_to_transactions_filtered_by_category_and_selected_tags() {
    let reports = Reports::signed_in().await;
    let tag = identify("one");
    let category = identify("food_and_drink");
    reports
        .spend("Tagged groceries", 42, Some(category), Some(tag))
        .await;
    let page = reports
        .page(&format!("/reports?filter_tag_ids%5B%5D={tag}"))
        .await;
    let link = selector(&format!(
        "tr[data-category='category-{category}'] a[href^='/transactions?']"
    ));
    let href = page
        .select(&link)
        .next()
        .expect("drilldown link")
        .value()
        .attr("href")
        .expect("drilldown URL");
    let (_, query) = href.split_once('?').expect("transaction filters");
    let filters: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
    assert!(
        filters
            .iter()
            .any(|(key, value)| key == "q[tags][]" && value == "Trips")
    );
    assert!(
        filters
            .iter()
            .any(|(key, value)| key == "q[categories][]" && value == "Food & Drink")
    );
}

#[tokio::test]
async fn uncategorized_link_uses_stable_filter_value_when_its_label_is_localized() {
    let reports = Reports::signed_in().await;
    reports.spend("Uncategorized cash", 25, None, None).await;
    sqlx::query("UPDATE users SET locale = 'zh-CN' WHERE id = $1")
        .bind(identify("family_admin"))
        .execute(&*reports.db)
        .await
        .expect("localize report");
    let page = reports.page("/reports").await;
    let link = page
        .select(&selector(
            "tr[data-category='category-uncategorized'] a[href]",
        ))
        .next()
        .expect("uncategorized link");
    let href = link.value().attr("href").expect("uncategorized URL");
    assert!(href.contains("__uncategorized__"), "{href}");
    assert!(link.text().collect::<String>().contains("未分类"));
}

#[tokio::test]
async fn spending_patterns_returns_data_when_expense_transactions_exist() {
    let reports = Reports::signed_in().await;
    reports.enable_preview().await;
    reports
        .spend(
            "Grocery shopping",
            50,
            Some(identify("food_and_drink")),
            None,
        )
        .await;
    let page = reports.page("/reports?period_type=monthly").await;
    let chart = page
        .select(&selector(
            "section[data-section-key='spending_vs_normal'] [data-controller~='spending-treemap']",
        ))
        .next()
        .expect("spending treemap");
    let data = chart
        .value()
        .attr("data-spending-treemap-tree-value")
        .expect("spending data");
    assert!(data.contains("Food & Drink"), "{data}");
}

#[tokio::test]
async fn renders_sections_in_the_order_and_collapse_state_stored_under_the_reports_keys() {
    let reports = Reports::signed_in().await;
    sqlx::query(
        "UPDATE users SET preferences = jsonb_build_object(
            'reports_section_order', ARRAY['transactions_breakdown', 'net_worth'],
            'reports_collapsed_sections', jsonb_build_object('net_worth', true))
         WHERE id = $1",
    )
    .bind(identify("family_admin"))
    .execute(&*reports.db)
    .await
    .expect("save report order and collapse state");
    let page = reports.page("/reports").await;
    let sections = selector("section[data-section-key]");
    let order: Vec<_> = page
        .select(&sections)
        .filter_map(|el| el.value().attr("data-section-key"))
        .collect();
    assert_eq!(&order[..2], ["transactions_breakdown", "net_worth"]);
    assert_eq!(
        page.select(&selector(
            "section[data-section-key='net_worth'] > details[open]"
        ))
        .count(),
        0
    );
    assert_eq!(
        page.select(&selector(
            "section[data-section-key='transactions_breakdown'] > details[open]"
        ))
        .count(),
        1
    );
}

#[tokio::test]
async fn monthly_picker_displays_future_months_without_links() {
    let reports = Reports::signed_in().await;
    let today = reports.today().await;
    let picker = reports.page("/reports/picker?period_type=monthly").await;
    assert_eq!(
        picker
            .select(&selector("a[data-turbo-frame='_top']"))
            .count(),
        today.month() as usize,
        "only months that have started are selectable"
    );
    assert_eq!(
        picker
            .select(&selector(
                "a[data-turbo-frame='reports_picker'][aria-label='Previous year']"
            ))
            .count(),
        1
    );
    assert_eq!(picker.select(&selector("a[href='']")).count(), 0);
}
