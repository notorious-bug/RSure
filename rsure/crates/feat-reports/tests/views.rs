use chrono::NaiveDate;
use feat_reports::views::{
    Metric, ReportLink, ReportSection, ReportView, SectionBody, TableRow, TableView, render_picker,
    render_print, render_report,
};

fn report() -> ReportView {
    ReportView {
        period_type: "monthly".into(),
        start_date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        end_date: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        period_label: "December 2026".into(),
        print_url: "/reports/print?period_type=monthly".into(),
        export_url: "/reports/export_transactions?format=csv".into(),
        picker_url: "/reports/picker?period_type=monthly".into(),
        has_transactions: true,
        tabs: vec![ReportLink {
            label: "Monthly".into(),
            href: "/reports?period_type=monthly".into(),
            active: true,
        }],
        summary: vec![Metric {
            label: "Total income".into(),
            value: "$12.00".into(),
            ..Default::default()
        }],
        sections: vec![ReportSection {
            key: "transactions_breakdown".into(),
            title: "Transactions".into(),
            collapsed: true,
            body: SectionBody::Breakdown {
                tables: vec![TableView {
                    title: "Expenses".into(),
                    headers: vec!["Category".into(), "Amount".into()],
                    rows: vec![TableRow {
                        cells: vec!["<script>".into(), "$12.00".into()],
                        href: Some("/transactions?category=1".into()),
                        indented: false,
                        ..Default::default()
                    }],
                    sort_url: Some("/reports?sort_by=amount".into()),
                    ..Default::default()
                }],
                trend: None,
            },
        }],
        ..Default::default()
    }
}

#[test]
fn index_sections_keep_data_section_key_next_to_sortable_id() {
    let html = render_report(&report()).0;
    assert!(html.contains("data-sortable-list-id=\"transactions_breakdown\""));
    assert!(html.contains("data-section-key=\"transactions_breakdown\""));
    assert!(html.contains("data-reports-section-collapsed-value=\"true\""));
}

#[test]
fn index_links_income_and_expense_categories_to_filtered_transactions() {
    let html = render_report(&report()).0;
    assert!(html.contains("/transactions?category=1"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>"));
    assert!(html.contains("/reports?sort_by=amount"));
    assert!(html.contains("/reports/export_transactions?format=csv"));
}

#[test]
fn index_shows_empty_state_when_no_transactions() {
    let mut data = report();
    data.has_transactions = false;
    let html = render_report(&data).0;
    assert!(!html.contains("data-sortable-list-id"));
    assert!(
        html.contains("No transactions")
            || html.contains("No Transactions")
            || html.contains("No Data Available")
    );
}

#[test]
fn printed_report_includes_period_and_summary() {
    let html = render_print(&report()).0;
    assert!(html.contains("tufte-report"));
    assert!(html.contains("$12.00"));
    assert!(html.contains("2026"));
    assert!(!html.contains("data-sortable-list-id"));
}

#[test]
fn picker_returns_the_reports_picker_frame() {
    let html = render_picker(&report()).0;
    assert!(html.contains("<turbo-frame id=\"reports_picker\""));
}

#[test]
fn expenses_save_limit_and_open_the_entry_drawer() {
    let mut data = report();
    data.sections[0].body = SectionBody::BiggestExpenses {
        table: TableView {
            rows: vec![TableRow {
                cells: vec![
                    "Coffee".into(),
                    "December 3 · Checking".into(),
                    "Food".into(),
                    "$12.00".into(),
                ],
                href: Some("/entries/123".into()),
                badge: Some("One time".into()),
                ..Default::default()
            }],
            ..Default::default()
        },
        limits: vec![ReportLink {
            label: "10".into(),
            active: true,
            ..Default::default()
        }],
    };
    let html = render_report(&data).0;
    assert!(html.contains("reports-section#savePreferenceValue"));
    assert!(html.contains("reports_biggest_expenses_limit"));
    assert!(html.contains("data-turbo-frame=\"drawer\""));
    assert!(html.contains("One time"));
}

#[test]
fn report_screen_snapshot() {
    kernel::i18n::ensure_loaded();
    let html = render_report(&report()).0;
    let html = html
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(html);
}
