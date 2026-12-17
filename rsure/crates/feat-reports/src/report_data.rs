use analytics::{category::Category, income_statement::IncomeStatement, scope::FamilyScope};
use chrono::{NaiveDate, Utc};
use kernel::{
    AppError,
    auth::CurrentUser,
    db::Db,
    money::{Money, round},
    period::Period,
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use ui::i18n::t;
use uuid::Uuid;

use crate::{
    calculations::{CategorySelection, SummaryMetrics},
    investments, preferences,
    report_period::{PeriodType, month_start},
    report_transactions::ReportTransactions,
    request::{ReportRequest, url},
    section_views,
    views::{
        FilterField, FilterOption, Metric, ReportLink, ReportSection, ReportView, SectionBody,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    Page,
    Print,
}

pub(crate) async fn load(
    db: &Db,
    current: &CurrentUser,
    query: Option<&str>,
    output: Output,
) -> Result<ReportView, AppError> {
    let now = Utc::now();
    let today = current.family.local_date(now);
    let mut request = ReportRequest::parse(query);
    let report_period = request.resolve_period(db, &current.family, today).await?;
    let tags = request.resolve_tags(db, current.family.id).await?;
    let period = &report_period.period;
    let start = period.start_date();
    let end = period.end_date();
    let scope = FamilyScope::load(db, current.family.id, today).await?;
    let currency = &scope.currency;
    let section_preferences = &current.user.preferences;
    let categories = Category::for_family(db, current.family.id).await?;
    let category_selection = CategorySelection::new(&categories, &request.trend_categories);
    request.trend_categories = category_selection.values().to_vec();
    let accounts: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, COALESCE(name, '') FROM accounts
         WHERE family_id = $1 AND status IN ('draft', 'active') ORDER BY LOWER(name), id",
    )
    .bind(current.family.id)
    .fetch_all(db)
    .await?;
    let query_params = request.link_params(request.kind, Some(start), Some(end));
    let export_url = url("/reports/export_transactions.csv", &query_params);
    let print_url = url("/reports/print", &query_params);
    let mut view = ReportView {
        period_type: request.kind.key().to_owned(),
        start_date: start,
        end_date: end,
        period_label: request.kind.label(period, today),
        print_url,
        export_url,
        query_params,
        has_transactions: !accounts.is_empty(),
        family_name: current.family.name.clone().unwrap_or_default(),
        generated_date: today,
        exchange_rate_notes: if output == Output::Page {
            ui::exchange_rate_notes::render(db, &current.family, today).await?
        } else {
            Default::default()
        },
        tags: tags
            .iter()
            .map(|tag| FilterOption {
                value: tag.id.to_string(),
                label: tag.name.clone(),
                checked: request.tag_ids.contains(&tag.id),
                ..Default::default()
            })
            .collect(),
        alert: (report_period.swapped && output == Output::Page)
            .then(|| t("reports.invalid_date_range")),
        ..Default::default()
    };
    set_navigation(&mut view, &request, period, today);
    if !view.has_transactions && output == Output::Page {
        return Ok(view);
    }

    let statement = IncomeStatement::new(db.clone(), scope.clone(), None);
    let tag_ids = (!request.tag_ids.is_empty()).then_some(request.tag_ids.as_slice());
    let limit = preferences::saved_limit(section_preferences);
    let filters = request.transaction_filters(period);
    let previous = (request.kind != PeriodType::AllTime).then_some(&report_period.previous);
    let budget = budget_percent(&statement, current, request.kind, start).await?;
    let summary = SummaryMetrics::load(&statement, period, previous, tag_ids, budget).await?;
    view.summary = summary_metrics(&summary, currency);
    if summary.income > Decimal::ZERO {
        view.savings_rate = round(summary.net_savings / summary.income * Decimal::from(100), 0)
            .to_i64()
            .unwrap_or_default();
    }
    view.filters = filter_fields(&request, &categories, &accounts);

    let mut sections = Vec::new();
    let mut add = |key: &str, body| {
        sections.push(ReportSection {
            key: key.to_owned(),
            title: if key == "trends_insights" {
                t("reports.trends.title")
            } else {
                t(&format!("reports.{key}.title"))
            },
            collapsed: preferences::collapsed(section_preferences, key),
            body,
        });
    };
    add(
        "net_worth",
        section_views::net_worth(db, &scope, period, now).await?,
    );
    let preview = current.user.preferences().preview_features_enabled();
    let (mut monthly, averages) =
        section_views::monthly_trends(&statement, &request, period, today, output).await?;
    if output == Output::Print {
        view.monthly_trends = Some(monthly);
    } else {
        monthly.title = t("reports.trends.monthly_breakdown");
        let trend = if preview {
            Some(
                section_views::category_trend(
                    &statement,
                    period,
                    &request,
                    &categories,
                    &category_selection,
                )
                .await?,
            )
        } else {
            None
        };
        add(
            "trends_insights",
            SectionBody::Trends {
                monthly,
                trend,
                averages,
            },
        );
    }
    if preview && output == Output::Page {
        add(
            "spending_vs_normal",
            section_views::spending(&statement, period, today).await?,
        );
    }
    if let Some(metrics) = investments::load(db, &scope, period).await? {
        let flow = section_views::investment_flow(&metrics);
        add(
            "investment_performance",
            section_views::investments(&metrics, db, &scope, output).await?,
        );
        if let Some(flow) = flow {
            add("investment_flows", flow);
        }
    }

    let transactions = ReportTransactions::load(
        &statement,
        period,
        &filters,
        request.sort(),
        request.direction(),
        limit,
    )
    .await?;
    let selected_tags: Vec<_> = tags
        .iter()
        .filter(|tag| request.tag_ids.contains(&tag.id))
        .map(|tag| tag.name.as_str())
        .collect();
    let tables = section_views::breakdown(
        &transactions.breakdown,
        &request,
        period,
        currency,
        &selected_tags,
    );
    add(
        "transactions_breakdown",
        SectionBody::Breakdown {
            tables,
            trend: None,
        },
    );
    if !transactions.biggest_expenses.is_empty() {
        add(
            "biggest_expenses",
            section_views::biggest_expenses(
                &transactions.biggest_expenses,
                &categories,
                limit,
                currency,
                current.family.date_format.as_deref(),
            ),
        );
    }
    if output == Output::Page {
        let order = preferences::section_order(section_preferences);
        sections.sort_by_key(|section| {
            order
                .iter()
                .position(|key| key == &section.key)
                .unwrap_or(usize::MAX)
        });
    }
    view.sections = sections;
    Ok(view)
}
fn set_navigation(
    view: &mut ReportView,
    request: &ReportRequest,
    period: &Period,
    today: NaiveDate,
) {
    let kind = request.kind;
    view.tabs = PeriodType::ALL
        .into_iter()
        .map(|tab| ReportLink {
            label: t(&format!("reports.index.periods.{}", tab.key())),
            href: request.url("/reports", tab, None, None),
            active: tab == kind,
        })
        .collect();
    if let Some(navigation) = kind.navigation(period, today) {
        let (start, end) = navigation.previous;
        view.previous_url = Some(request.url("/reports", kind, Some(start), Some(end)));
        view.next_url = navigation
            .next
            .map(|(start, end)| request.url("/reports", kind, Some(start), Some(end)));
        view.today_url = request.url("/reports", kind, None, None);
    }
    if matches!(
        kind,
        PeriodType::Monthly | PeriodType::Quarterly | PeriodType::Ytd
    ) {
        view.picker_url = request.url("/reports/picker", kind, Some(period.start_date()), None);
    }
}

fn filter_fields(
    request: &ReportRequest,
    categories: &[Category],
    accounts: &[(Uuid, String)],
) -> Vec<FilterField> {
    let select = |name: &str, key: &str, all_key: &str, entries: Vec<(String, String)>| {
        let selected = request.get(name);
        let options = std::iter::once((String::new(), filter_label(all_key)))
            .chain(entries)
            .map(|(value, label)| FilterOption {
                checked: selected == value,
                value,
                label,
                ..Default::default()
            })
            .collect();
        FilterField {
            name: name.into(),
            label: filter_label(key),
            kind: "select".into(),
            options,
            value: selected.into(),
        }
    };
    let mut fields = vec![
        select(
            "filter_category_id",
            "category",
            "all_categories",
            categories
                .iter()
                .filter_map(|category| Some((category.id?.to_string(), category.name.clone())))
                .collect(),
        ),
        select(
            "filter_account_id",
            "account",
            "all_accounts",
            accounts
                .iter()
                .map(|(id, name)| (id.to_string(), name.clone()))
                .collect(),
        ),
    ];
    fields.extend(
        [
            ("filter_amount_min", filter_label("amount_min"), "number"),
            ("filter_amount_max", filter_label("amount_max"), "number"),
            (
                "filter_date_start",
                t("reports.index.date_range.from"),
                "date",
            ),
            ("filter_date_end", t("reports.index.date_range.to"), "date"),
        ]
        .map(|(name, label, kind)| FilterField {
            name: name.into(),
            label,
            value: request.get(name).into(),
            kind: kind.into(),
            options: Vec::new(),
        }),
    );
    fields
}

fn filter_label(key: &str) -> String {
    t(&format!("reports.transactions_breakdown.filters.{key}"))
}

async fn budget_percent(
    statement: &IncomeStatement,
    current: &CurrentUser,
    kind: PeriodType,
    start: NaiveDate,
) -> Result<Option<Decimal>, AppError> {
    let family = &current.family;
    let start = month_start(start);
    if kind != PeriodType::Monthly || start != month_start(statement.family().today) {
        return Ok(None);
    }
    let period = budget_period(start, family.month_start_day)?;
    let owner = family.personal_budgets.then_some(current.user.id);
    let allocation: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(bc.budgeted_spending), 0)
         FROM budgets b JOIN budget_categories bc ON bc.budget_id = b.id
         JOIN categories c ON c.id = bc.category_id AND c.family_id = b.family_id
         WHERE b.family_id = $1 AND b.start_date = $2 AND b.end_date = $3
           AND b.user_id IS NOT DISTINCT FROM $4 AND c.parent_id IS NULL",
    )
    .bind(family.id)
    .bind(period.start_date())
    .bind(period.end_date())
    .bind(owner)
    .fetch_one(statement.db())
    .await?;
    if allocation.is_zero() {
        return Ok(Some(Decimal::ZERO));
    }
    let actual = if let Some(owner) = owner {
        let owned_accounts =
            sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1 AND owner_id = $2")
                .bind(family.id)
                .bind(owner)
                .fetch_all(statement.db())
                .await?;
        IncomeStatement::new(
            statement.db().clone(),
            statement.family().clone(),
            Some(owned_accounts),
        )
        .net_category_totals(&period)
        .await?
        .total_net_expense
    } else {
        statement
            .net_category_totals(&period)
            .await?
            .total_net_expense
    };
    Ok(Some(round(actual / allocation * Decimal::from(100), 1)))
}
fn budget_period(first: NaiveDate, day: i32) -> Result<Period, kernel::period::PeriodRangeError> {
    use chrono::{Datelike, Months};
    let adjusted = if day > 1 {
        (first - Months::new(1))
            .with_day(day as u32)
            .unwrap_or(first)
    } else {
        first
    };
    Period::custom(adjusted, crate::report_period::span_end(adjusted, 1))
}

fn summary_metrics(summary: &SummaryMetrics, currency: &str) -> Vec<Metric> {
    let summary_key = |key| t(&format!("reports.summary.{key}"));
    let metric = |key, amount, change: Option<Decimal>, favorable: bool| Metric {
        label: summary_key(key),
        value: Money::new(amount, currency).format(),
        change: change.map(|value| {
            if value.scale() == 0 {
                format!("{value:+}%")
            } else {
                format!("{value:+.1}%")
            }
        }),
        tone: change.map_or(String::new(), |value| {
            section_views::tone((value >= Decimal::ZERO) == favorable).to_owned()
        }),
        description: change.map(|_| summary_key("vs_previous")),
    };
    let mut savings = metric("net_savings", summary.net_savings, None, true);
    savings.tone = section_views::tone(summary.net_savings >= Decimal::ZERO).into();
    savings.description = Some(summary_key("income_minus_expenses"));
    vec![
        metric("total_income", summary.income, summary.income_change, true),
        metric(
            "total_expenses",
            summary.expenses,
            summary.expense_change,
            false,
        ),
        savings,
        Metric {
            label: summary_key("budget_performance"),
            value: summary.budget_percent.map_or_else(
                || summary_key("no_budget_data"),
                |value| format!("{}%", value.normalize()),
            ),
            description: summary
                .budget_percent
                .map(|_| summary_key("of_budget_used")),
            ..Default::default()
        },
    ]
}
