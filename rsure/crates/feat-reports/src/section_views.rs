use analytics::{
    category::Category,
    income_statement::{
        IncomeStatement,
        spending_comparison::{self, Row, SpendingComparison},
    },
    investment_statement::InvestmentStatement,
    scope::FamilyScope,
};
use chrono::{DateTime, NaiveDate, Utc};
use engine_balances::{balance_sheet, net_worth};
use kernel::{
    AppError,
    db::Db,
    i18n::l_date,
    money::{FormatOptions, Money, round},
    period::{Period, Trend},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde_json::{Value, json};
use ui::i18n::{t, t_with};

use crate::{
    calculations::{CategorySelection, CategoryTrend, Granularity, bucket_periods},
    investments,
    preferences::OFFERED_LIMITS,
    report_data::Output,
    report_period::{PeriodType, month_end, month_start},
    report_transactions::{BreakdownGroup, ExpenseRow},
    request::{ReportRequest, granularity_key, url},
    views::{
        ChartView, FilterOption, GainItem, GainView, Metric, ReportLink, SectionBody,
        SpendingChange, TableRow, TableView, TrendView,
    },
};

pub(crate) fn tone(positive: bool) -> &'static str {
    if positive {
        "text-success"
    } else {
        "text-destructive"
    }
}

fn total(label: &str, value: Money) -> Metric {
    Metric {
        label: t(label),
        value: value.format(),
        ..Default::default()
    }
}

fn trend_metric(label: &str, value: Option<Trend<Money>>) -> Metric {
    let Some(value) = value else {
        return Metric {
            label: t(label),
            value: "--".into(),
            ..Default::default()
        };
    };
    let difference = value.value();
    let positive = !difference.amount().is_sign_negative();
    Metric {
        label: t(label),
        value: format!("{}{}", if positive { "+" } else { "" }, difference.format()),
        change: value.percent().is_finite().then(|| {
            format!(
                "{}{}",
                if positive { "+" } else { "" },
                value.percent_formatted()
            )
        }),
        tone: tone(positive).into(),
        ..Default::default()
    }
}

pub(crate) async fn net_worth(
    db: &Db,
    scope: &FamilyScope,
    period: &Period,
    now: DateTime<Utc>,
) -> Result<SectionBody, AppError> {
    let balance = balance_sheet::balance_sheet(db, scope.id, None, now.naive_utc()).await?;
    let series = balance_sheet::net_worth_series(db, scope.id, None, period, None).await?;
    let breakdown = net_worth::breakdown_series(db, scope.id, None, period).await?;
    let chart = (breakdown.values.len() >= 2).then(|| ChartView {
        controller: "net-worth-chart".into(),
        data: breakdown.as_json().to_string(),
        ..Default::default()
    });
    let current = balance.net_worth_money();
    let metrics = vec![
        Metric {
            tone: tone(current.amount() >= Decimal::ZERO).into(),
            ..total("reports.net_worth.current_net_worth", current)
        },
        {
            let mut metric = trend_metric("reports.net_worth.period_change", series.trend());
            if let Some(value) = metric.value.strip_prefix('+') {
                metric.value = value.to_owned();
            }
            metric
        },
        Metric {
            label: t("reports.net_worth.assets_vs_liabilities"),
            value: format!(
                "{} - {}",
                balance.assets.money_total().format(),
                balance.liabilities.money_total().format()
            ),
            ..Default::default()
        },
    ];
    let groups = |classification: &balance_sheet::ClassificationGroup, label: &str| TableView {
        title: t(label),
        headers: vec![t(label), t("reports.transactions_breakdown.table.amount")],
        total: classification.money_total().format(),
        rows: classification
            .account_groups()
            .iter()
            .filter(|group| !group.total().is_zero())
            .map(|group| {
                let label = net_worth::group_name(&group.accountable_type);
                TableRow {
                    cells: vec![label, group.money_total().format()],
                    ..Default::default()
                }
            })
            .collect(),
        ..Default::default()
    };
    Ok(SectionBody::NetWorth {
        metrics,
        chart,
        assets: groups(&balance.assets, "reports.net_worth.total_assets"),
        liabilities: groups(&balance.liabilities, "reports.net_worth.total_liabilities"),
    })
}
fn transaction_url(value: &str, period: &Period, tags: &[&str]) -> String {
    let mut args = vec![
        ("q[categories][]".into(), value.into()),
        ("q[start_date]".into(), period.start_date().to_string()),
        ("q[end_date]".into(), period.end_date().to_string()),
    ];
    args.extend(tags.iter().map(|name| ("q[tags][]".into(), (*name).into())));
    url("/transactions", &args)
}

pub(crate) fn breakdown(
    groups: &[BreakdownGroup],
    request: &ReportRequest,
    period: &Period,
    currency: &str,
    tags: &[&str],
) -> Vec<TableView> {
    let base = "reports.transactions_breakdown.table";
    let header = |key| t(&format!("{base}.{key}"));
    let sort_url = |sort: &str| {
        let mut query = request.link_params(
            request.kind,
            Some(period.start_date()),
            Some(period.end_date()),
        );
        query.retain(|(key, _)| !matches!(key.as_str(), "sort_by" | "sort_direction"));
        let selected = match request.sort() {
            crate::report_transactions::BreakdownSort::Amount => "amount",
            crate::report_transactions::BreakdownSort::Count => "count",
        };
        let direction = if selected == sort && request.get("sort_direction") != "asc" {
            "asc"
        } else {
            "desc"
        };
        query.extend([
            ("sort_by".into(), sort.into()),
            ("sort_direction".into(), direction.into()),
        ]);
        url("/reports", &query)
    };

    [false, true]
        .into_iter()
        .filter_map(|expense| {
            let selected: Vec<_> = groups
                .iter()
                .filter(|group| group.expense == expense)
                .collect();
            if selected.is_empty() {
                return None;
            }
            let total: Decimal = selected.iter().map(|group| group.total).sum();
            let row = |category: &Category,
                       amount,
                       count: usize,
                       has_transactions: bool,
                       indented: bool| TableRow {
                cells: vec![
                    category.name.clone(),
                    Money::new(amount, currency).format(),
                    format!(
                        "{:.1}%",
                        if total.is_zero() {
                            Decimal::ZERO
                        } else {
                            round(amount / total * Decimal::from(100), 1)
                        }
                    ),
                ],
                href: has_transactions
                    .then(|| transaction_url(&category.filter_value(), period, tags)),
                id: Some(match category.kind {
                    analytics::category::CategoryKind::Uncategorized => "uncategorized".into(),
                    analytics::category::CategoryKind::OtherInvestments => {
                        "other_investments".into()
                    }
                    analytics::category::CategoryKind::Persisted => {
                        category.id.map_or_else(String::new, |id| id.to_string())
                    }
                }),
                indented,
                badge: Some(format!(
                    "({})",
                    t_with(&format!("{base}.entries"), &[("count", &count)])
                )),
                entry_count: count,
                ..Default::default()
            };
            let mut rows = Vec::new();
            for group in selected {
                rows.push(row(
                    &group.category,
                    group.total,
                    group.count,
                    group.has_transactions,
                    false,
                ));
                rows.extend(group.children.iter().map(|child| {
                    row(
                        &child.category,
                        child.total,
                        child.count,
                        child.has_transactions,
                        true,
                    )
                }));
            }
            Some(TableView {
                title: format!(
                    "{}: {}",
                    header(if expense { "expense" } else { "income" }),
                    Money::new(total, currency).format()
                ),
                headers: vec![header("category"), header("amount"), header("percentage")],
                rows,
                sort_url: Some(sort_url("amount")),
                count_sort_url: Some(sort_url("count")),
                total: Money::new(total, currency).format(),
            })
        })
        .collect()
}

pub(crate) fn biggest_expenses(
    expenses: &[ExpenseRow],
    categories: &[Category],
    limit: usize,
    currency: &str,
    date_format: Option<&str>,
) -> SectionBody {
    let key = "reports.biggest_expenses";
    let table = TableView {
        headers: vec![
            t(&format!("{key}.table.name")),
            t(&format!("{key}.table.category")),
            t(&format!("{key}.table.amount")),
        ],
        rows: expenses
            .iter()
            .map(|expense| {
                let category = categories
                    .iter()
                    .find(|item| item.id == expense.category_id);
                TableRow {
                    cells: vec![
                        expense.name.clone(),
                        expense.account_name.clone(),
                        category.map_or(String::new(), |category| category.name.clone()),
                        Money::new(expense.amount, currency).format(),
                        ui::helpers::format_date(expense.date, "default", date_format),
                    ],
                    id: Some(expense.id.to_string()),
                    href: Some(format!("/transactions/{}", expense.id)),
                    badge: expense.one_time.then(|| t(&format!("{key}.one_time"))),
                    ..Default::default()
                }
            })
            .collect(),
        ..Default::default()
    };
    let limits = OFFERED_LIMITS
        .into_iter()
        .map(|count| ReportLink {
            label: count.to_string(),
            href: "/reports/update_preferences".into(),
            active: count == limit,
        })
        .collect();
    SectionBody::BiggestExpenses { table, limits }
}
pub(crate) async fn category_trend(
    statement: &IncomeStatement,
    period: &Period,
    request: &ReportRequest,
    categories: &[Category],
    selection: &CategorySelection,
) -> Result<TrendView, AppError> {
    let key = "reports.trends.category_trend";
    let granularity = request.granularity(period);
    let links = [Granularity::Month, Granularity::Year]
        .into_iter()
        .map(|value| {
            let explicit = granularity_key(value);
            let mut pairs = request.link_params(
                request.kind,
                Some(period.start_date()),
                Some(period.end_date()),
            );
            pairs.retain(|(key, _)| key != "trend_granularity");
            pairs.push(("trend_granularity".into(), explicit.into()));
            ReportLink {
                label: t(&format!("{key}.{explicit}")),
                href: url("/reports", &pairs),
                active: value == granularity,
            }
        })
        .collect();
    let options = categories
        .iter()
        .chain(std::iter::once(&Category::uncategorized()))
        .map(|category| FilterOption {
            value: category
                .id
                .map_or_else(|| category.filter_value(), |id| id.to_string()),
            label: category.name.clone(),
            checked: selection.checked(category),
            parent_id: category.parent_id.map(|id| id.to_string()),
        })
        .collect();

    let mut view = TrendView {
        options,
        granularity: links,
        ..Default::default()
    };
    if !selection.active() {
        return Ok(view);
    }
    let tags = (!request.tag_ids.is_empty()).then_some(request.tag_ids.as_slice());
    let trend = CategoryTrend::load(statement, period, selection, granularity, tags).await?;
    if let Some(first) = trend
        .series
        .first()
        .filter(|first| !first.values.is_empty())
    {
        let rows = first
            .values
            .iter()
            .enumerate()
            .map(|(index, point)| {
                let amounts = trend.series.iter().map(|series| {
                    let value = Decimal::try_from(series.values[index].value).unwrap_or_default();
                    Money::new(value, &trend.currency).format()
                });
                TableRow {
                    cells: std::iter::once(point.label.clone())
                        .chain(amounts)
                        .collect(),
                    ..Default::default()
                }
            })
            .collect();
        view.table = Some(TableView {
            title: t(&format!("{key}.data_table_caption")),
            headers: std::iter::once(t(&format!("{key}.data_table_period")))
                .chain(trend.series.iter().map(|series| series.name.clone()))
                .collect(),
            rows,
            ..Default::default()
        });
        view.chart = Some(ChartView {
            controller: "multi-series-chart".into(),
            data: serde_json::to_string(&trend)?,
            labels: trend.currency,
        });
    }
    Ok(view)
}

pub(crate) async fn monthly_trends(
    statement: &IncomeStatement,
    request: &ReportRequest,
    period: &Period,
    today: NaiveDate,
    output: Output,
) -> Result<(TableView, Vec<Metric>), AppError> {
    let key = "reports.print.trends";
    let currency = &statement.family().currency;
    let months = Period::custom(month_start(period.start_date()), period.end_date())?;
    let totals = if request.tag_ids.is_empty() {
        statement.monthly_income_expense_totals(&months).await?
    } else {
        Default::default()
    };
    let mut rows = Vec::new();
    let mut total_income = Decimal::ZERO;
    let mut total_expense = Decimal::ZERO;
    let cells = |label, income: Decimal, expense: Decimal| {
        let net = income - expense;
        let rate = if income.is_zero() {
            Decimal::ZERO
        } else {
            round(net / income * Decimal::from(100), 1)
        };
        vec![
            label,
            Money::new(income, currency).format(),
            Money::new(expense, currency).format(),
            Money::new(net, currency).format(),
            if income.is_zero() {
                "0%".into()
            } else {
                format!("{rate:.1}%")
            },
        ]
    };
    for (month, range) in bucket_periods(&months, Granularity::Month) {
        let (income, expense) = if request.tag_ids.is_empty() {
            totals
                .get(&month)
                .map(|total| (total.income, total.expense))
                .unwrap_or_default()
        } else {
            let row = statement
                .totals_for(&range, None, Some(&request.tag_ids))
                .await?;
            (row.income_money.amount(), row.expense_money.amount())
        };
        total_income += income;
        total_expense += expense;
        let label = format!(
            "{}{}",
            month.format("%b %Y"),
            if month == month_start(today) && output == Output::Print {
                " *"
            } else {
                ""
            }
        );
        rows.push(TableRow {
            cells: cells(label, income, expense),
            print_trend: Some((month, income, expense)),
            badge: (output == Output::Page && month == month_start(today))
                .then(|| t("reports.trends.current")),
            href: Some(request.url(
                "/reports",
                PeriodType::Monthly,
                Some(month),
                Some(month_end(month)),
            )),
            ..Default::default()
        });
    }
    let count = Decimal::from(rows.len().max(1));
    let avg_income = total_income / count;
    let avg_expense = total_expense / count;
    let avg_savings = avg_income - avg_expense;
    let averages = vec![
        Metric {
            tone: "text-success".into(),
            ..total(
                "reports.trends.avg_monthly_income",
                Money::new(avg_income, currency),
            )
        },
        Metric {
            tone: "text-destructive".into(),
            ..total(
                "reports.trends.avg_monthly_expenses",
                Money::new(avg_expense, currency),
            )
        },
        Metric {
            tone: tone(avg_savings >= Decimal::ZERO).into(),
            ..total(
                "reports.trends.avg_monthly_savings",
                Money::new(avg_savings, currency),
            )
        },
    ];
    if rows.len() > 1 && output == Output::Print {
        rows.push(TableRow {
            cells: cells(t(&format!("{key}.average")), avg_income, avg_expense),
            ..Default::default()
        });
    }
    Ok((
        TableView {
            title: t(&format!("{key}.title")),
            headers: ["month", "income", "expenses", "net", "savings_rate"]
                .map(|field| t(&format!("{key}.{field}")))
                .to_vec(),
            rows,
            ..Default::default()
        },
        averages,
    ))
}
pub(crate) async fn investments(
    data: &investments::Metrics,
    db: &Db,
    scope: &FamilyScope,
    output: Output,
) -> Result<SectionBody, AppError> {
    let key = "reports.investment_performance";
    let label = |field| t(&format!("{key}.{field}"));
    let metric = |field, value| total(&format!("{key}.{field}"), value);
    let mut metrics = vec![
        metric("portfolio_value", data.portfolio_value),
        trend_metric(&format!("{key}.total_return"), data.unrealized_trend),
        trend_metric(&format!("{key}.period_return"), data.period_return_trend),
        metric("contributions", data.period_contributions),
        metric("withdrawals", data.period_withdrawals),
    ];
    for (metric, trend) in metrics[1..3]
        .iter_mut()
        .zip([data.unrealized_trend, data.period_return_trend])
    {
        if let Some(trend) = trend {
            metric.value = trend.value().format();
            metric.change = Some(format!("({})", trend.percent_formatted()));
        } else {
            metric.value = label("no_data");
        }
    }
    let mut tables = Vec::new();
    if !data.top_holdings.is_empty() {
        tables.push(TableView {
            title: label("top_holdings"),
            headers: ["holding", "weight", "value", "return"].map(label).to_vec(),
            rows: data
                .top_holdings
                .iter()
                .map(|holding| TableRow {
                    cells: vec![
                        format!("{} · {}", holding.ticker(), holding.name()),
                        ui::holding_value::weight_text(holding.weight, |weight| {
                            kernel::i18n::number_to_percentage(weight, 1, false)
                        }),
                        holding.amount.map_or_else(
                            || ui::i18n::t("shared.holding_value.unavailable"),
                            |amount| amount.format(),
                        ),
                        holding
                            .trend
                            .map_or_else(|| label("no_data"), |trend| trend.percent_formatted()),
                    ],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
    }
    let line = |line: &investments::GainLine| GainItem {
        ticker: line.ticker.clone(),
        date: l_date(line.date, "short"),
        amount: line
            .gain
            .map_or_else(|| label("no_data"), |gain| gain.format()),
        tone: line.gain.map_or_else(
            || "text-secondary".into(),
            |gain| tone(gain.amount() >= Decimal::ZERO).into(),
        ),
    };
    let gains = data
        .gains_by_tax_treatment
        .iter()
        .map(|gains| GainView {
            treatment: gains.treatment.into(),
            label: t(&format!("accounts.tax_treatments.{}", gains.treatment)),
            total: (gains.unrealized_gain + gains.realized_gain).format(),
            unrealized: gains.unrealized_gain.format(),
            realized: gains.realized_gain.format(),
            notice: (gains.unconverted_count != 0).then(|| {
                t_with(
                    &format!("{key}.unconverted_note"),
                    &[
                        ("count", &gains.unconverted_count),
                        ("currency", &scope.currency),
                    ],
                )
            }),
            realized_taxable: gains.treatment == "taxable"
                && gains.realized_gain.amount() > Decimal::ZERO,
            holdings: gains.holdings.iter().map(line).collect(),
            sales: gains.sell_trades.iter().map(line).collect(),
        })
        .collect();
    if output == Output::Page {
        let statement = InvestmentStatement::new(db.clone(), scope.clone());
        let accounts = statement.investment_accounts().await?;
        if !accounts.is_empty() {
            tables.push(TableView {
                title: label("accounts"),
                headers: vec![label("accounts"), label("value")],
                rows: accounts
                    .iter()
                    .map(|account| TableRow {
                        cells: vec![
                            account.name.clone().unwrap_or_default(),
                            Money::new(account.balance, &account.currency).format(),
                        ],
                        href: Some(format!("/accounts/{}", account.id)),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            });
        }
    }
    Ok(SectionBody::Investments {
        metrics,
        tables,
        gains,
    })
}

pub(crate) fn investment_flow(data: &investments::Metrics) -> Option<SectionBody> {
    let flows = data.flows;
    if flows.contributions.amount() <= Decimal::ZERO && flows.withdrawals.amount() <= Decimal::ZERO
    {
        return None;
    }
    let metrics = [
        ("contributions", flows.contributions),
        ("withdrawals", flows.withdrawals),
        ("net_flow", flows.net_flow),
    ]
    .into_iter()
    .map(|(field, money)| {
        let key = format!("reports.investment_flows.{field}");
        Metric {
            description: Some(t(&format!("{key}_description"))),
            ..total(&key, money)
        }
    })
    .collect();
    Some(SectionBody::InvestmentFlows { metrics })
}
pub(crate) async fn spending(
    statement: &IncomeStatement,
    period: &Period,
    today: NaiveDate,
) -> Result<SectionBody, AppError> {
    let history = spending_comparison::history_start(statement).await?;
    let comparison = SpendingComparison::load(statement, period, history, today, None).await?;
    let money = |amount, precision| spending_money(amount, precision, &comparison.currency);
    let prefix = "reports.spending_vs_normal";
    let total = money(comparison.total(), 0);
    let summary = if let (Some(baseline), Some(normal)) =
        (&comparison.baseline_period, comparison.normal_total())
    {
        let key = if comparison.in_progress() {
            "summary_so_far_html"
        } else {
            "summary_html"
        };
        t_with(
            &format!("{prefix}.{key}"),
            &[
                ("total", &total),
                ("normal", &money(normal, 0)),
                ("baseline_start", &l_date(baseline.start_date(), "long")),
                ("baseline_end", &l_date(baseline.end_date(), "long")),
            ],
        )
    } else {
        t_with(&format!("{prefix}.no_history_html"), &[("total", &total)])
    };
    let drawable = comparison.drawable_rows();
    let chart = (!drawable.is_empty()).then(|| {
        let tree: Vec<_> = drawable
            .iter()
            .map(|row| {
                let children: Vec<_> = row
                    .subcategories
                    .iter()
                    .map(|child| {
                        spending_node(
                            child,
                            &comparison.currency,
                            period,
                            Some(&row.category.name),
                            row.subcategories.len() > 1,
                        )
                    })
                    .collect();
                let mut node = spending_node(row, &comparison.currency, period, None, false);
                node["children"] = json!(children);
                node
            })
            .collect();
        let legend: serde_json::Map<_, _> = [
            "less",
            "slightly_less",
            "normal",
            "slightly_more",
            "more",
            "much_more",
        ]
        .into_iter()
        .map(|key| (key.to_owned(), json!(t(&format!("{prefix}.legend.{key}")))))
        .collect();
        ChartView {
            controller: "spending-treemap".into(),
            data: json!(tree).to_string(),
            labels: json!({"open": t(&format!("{prefix}.tooltip.open")), "legend": legend})
                .to_string(),
        }
    });
    let changes = comparison.changes();
    let max_change = changes
        .iter()
        .filter_map(|row| row.change().map(|change| change.abs()))
        .max()
        .unwrap_or(Decimal::ONE);
    let changes = changes
        .into_iter()
        .filter_map(|row| {
            let change = row.change()?;
            let negative = change.is_sign_negative();
            let width = round(change.abs() / max_change * Decimal::from(100), 1)
                .to_f64()
                .unwrap_or_default();
            Some(SpendingChange {
                name: row.category.name.clone(),
                change: format!(
                    "{}{}",
                    if negative { "−" } else { "+" },
                    money(change.abs(), 0)
                ),
                href: transaction_url(&row.category.filter_value(), period, &[]),
                width,
                negative,
            })
        })
        .collect();
    Ok(SectionBody::Spending {
        summary,
        chart,
        changes,
        comparable: comparison.comparable(),
    })
}

fn spending_money(amount: Decimal, precision: u32, currency: &str) -> String {
    Money::new(amount, currency).format_with(&FormatOptions {
        precision: Some(precision),
        ..Default::default()
    })
}
fn spending_node(
    row: &Row,
    currency: &str,
    period: &Period,
    parent: Option<&str>,
    direct_label: bool,
) -> Value {
    let key = "reports.spending_vs_normal";
    let name = if row.direct && direct_label {
        t_with(
            &format!("{key}.direct"),
            &[("category", &row.category.name)],
        )
    } else {
        row.category.name.clone()
    };
    let path = parent.filter(|parent| *parent != name).map_or_else(
        || name.clone(),
        |parent| {
            t_with(
                &format!("{key}.tooltip.path"),
                &[("parent", &parent), ("category", &name)],
            )
        },
    );
    let amount = spending_money(row.total, 2, currency);
    let mut description = vec![t_with(
        &format!("{key}.tooltip.total"),
        &[("category", &path), ("amount", &amount)],
    )];
    if let Some(normal) = row.normal {
        let normal = spending_money(normal, 2, currency);
        description.push(t_with(
            &format!("{key}.tooltip.normal"),
            &[("amount", &normal)],
        ));
        if let Some(change) = row.change().filter(|change| change.abs() >= Decimal::ONE) {
            let direction = if change.is_sign_negative() {
                "less"
            } else {
                "more"
            };
            let amount = spending_money(change.abs(), 2, currency);
            description.push(if let Some(ratio) = row.ratio() {
                let percent = format!("{}%", round(ratio.abs() * Decimal::from(100), 0));
                t_with(
                    &format!("{key}.tooltip.{direction}"),
                    &[("amount", &amount), ("percent", &percent)],
                )
            } else {
                t_with(
                    &format!("{key}.tooltip.{direction}_no_percent"),
                    &[("amount", &amount)],
                )
            });
        }
    } else {
        description.push(t(&format!("{key}.tooltip.no_normal")));
    }
    json!({
        "id": row.category.id, "name": name, "color": row.category.color,
        "filter_value": row.category.filter_value(), "direct": row.direct,
        "total": row.total.to_f64(), "total_label": spending_money(row.total, 0, currency),
        "ratio": row.ratio().and_then(|ratio| ratio.to_f64()),
        "change_sign": row.change().map(|change| if change.is_sign_negative() { -1 } else { 1 }),
        "has_normal": row.normal.is_some(), "description": description,
        "href": transaction_url(&row.category.filter_value(), period, &[]),
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    fn period() -> Period {
        Period::custom(
            NaiveDate::from_ymd_opt(2026, 9, 1).expect("start of September"),
            NaiveDate::from_ymd_opt(2026, 9, 30).expect("end of September"),
        )
        .expect("September period")
    }

    fn row(name: &str, total: Decimal, normal: Option<Decimal>, direct: bool) -> Row {
        let mut category = Category::uncategorized();
        category.name = name.into();
        Row {
            category,
            total,
            normal,
            direct,
            subcategories: Vec::new(),
        }
    }

    #[test]
    fn labels_a_parents_own_spending_beside_subcategories() {
        let food = row("Food", Decimal::from(50), None, true);
        let description = spending_node(&food, "USD", &period(), Some("Food"), true);
        assert_eq!(description["name"], "Food (no subcategory)");
        assert_eq!(
            description["description"],
            json!([
                "Food › Food (no subcategory): $50.00",
                "No earlier history to compare against"
            ])
        );
    }

    #[test]
    fn a_single_box_isnt_described_as_its_own_parent() {
        let food = row("Food", Decimal::from(50), None, true);
        let description = spending_node(&food, "USD", &period(), Some("Food"), false);
        assert_eq!(description["name"], "Food");
        assert_eq!(description["description"][0], "Food: $50.00");
    }

    #[test]
    fn describes_change_with_an_interpolated_percent_and_skips_changes_below_one() {
        let groceries = row(
            "Groceries",
            Decimal::from(20),
            Some(Decimal::from(10)),
            false,
        );
        let description = spending_node(&groceries, "USD", &period(), Some("Food"), false);
        assert_eq!(description["name"], "Groceries");
        assert_eq!(
            description["description"][2],
            "$10.00 more than normal (100%)"
        );
        let small_change = row(
            "Groceries",
            Decimal::new(1099, 2),
            Some(Decimal::from(10)),
            false,
        );
        let description = spending_node(&small_change, "USD", &period(), Some("Food"), false);
        assert_eq!(
            description["description"]
                .as_array()
                .expect("tooltip lines")
                .len(),
            2
        );
    }
}
