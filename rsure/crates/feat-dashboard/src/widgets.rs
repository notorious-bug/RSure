use analytics::income_statement::{CategoryTotal, IncomeStatement};
use chrono::{Datelike, Days, Months, NaiveDate};
use kernel::{
    auth::CurrentUser,
    error::AppError,
    i18n::l_date,
    money::{Money, round},
    period::Period,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) async fn build(
    statement: &IncomeStatement,
    _current: &CurrentUser,
    period: &Period,
    params: &[(String, String)],
    visible: &[&str],
) -> Result<BTreeMap<String, Value>, AppError> {
    let mut result = BTreeMap::new();
    let today = statement.family().today;
    let currency = &statement.family().currency;
    if visible.contains(&"cashflow_sankey") {
        let sankey = legacy_sankey(statement, period).await?;
        result.insert("cashflow_sankey".into(), json!({"sankey_data": sankey}));
    }
    if visible.contains(&"outflows_donut") {
        let net = statement.net_category_totals(period).await?;
        let mut categories = segments(
            &net.net_expense_categories,
            "expense",
            net.total_net_expense,
        );
        for category in &mut categories {
            if let Some(id) = category["id"]
                .as_str()
                .and_then(|id| id.strip_prefix("expense_"))
            {
                category["id"] = json!(id.to_owned());
            }
            category["percentage"] = json!(category["percentage"].to_string());
        }
        result.insert(
            "outflows_donut".into(),
            json!({
                "categories": categories,
                "total": net.total_net_expense.to_string(),
                "total_formatted": formatted(net.total_net_expense, currency),
                "currency": currency, "currency_symbol": symbol(currency)
            }),
        );
    }
    if visible.contains(&"cashflow_donut") {
        let month = selected_month(params, "cashflow_month", today);
        let period = month_period(month, today);
        let eligible = statement.eligible_accounts().await?;
        let ids = selected_accounts(params, "cashflow_account_ids", &eligible);
        let options = account_options(statement, &eligible).await?;
        let filtered = IncomeStatement::new(
            statement.db().clone(),
            statement.family().clone(),
            ids.clone(),
        );
        let net = filtered.net_category_totals(&period).await?;
        let ring = net.total_net_income.max(net.total_net_expense);
        let mut inflows = segments(&net.net_income_categories, "income", ring);
        let mut outflows = segments(&net.net_expense_categories, "expense", ring);
        let has_categories = !inflows.is_empty() || !outflows.is_empty();
        let difference = net.total_net_income - net.total_net_expense;
        if difference > Decimal::ZERO {
            outflows.push(balance_segment(
                "unused",
                "pages.dashboard.cashflow_donut.left",
                difference,
                ring,
                "var(--budget-unused-fill)",
                "piggy-bank",
                currency,
            ));
        } else if difference < Decimal::ZERO {
            inflows.push(balance_segment(
                "overage",
                "pages.dashboard.cashflow_donut.over",
                -difference,
                ring,
                "var(--color-destructive)",
                "trending-down",
                currency,
            ));
        }
        let drilldown = drilldown_account_ids(statement, ids.as_deref(), &eligible).await?;
        result.insert("cashflow_donut".into(), json!({"cashflow_data": {
            "inflows": inflows, "outflows": outflows, "has_categories": has_categories,
            "total_income": net.total_net_income.to_string(), "total_expense": net.total_net_expense.to_string(),
            "net": difference.to_string(), "total_income_formatted": formatted(net.total_net_income, currency),
            "total_expense_formatted": formatted(net.total_net_expense, currency),
            "net_formatted": formatted(difference, currency), "currency": currency, "month": month,
            "period": {"start_date": period.start_date(), "end_date": period.end_date()}, "account_ids": ids, "account_options": options,
            "drilldown_account_ids": drilldown
        }}));
    }
    if visible.contains(&"money_flow") {
        let month = selected_month(params, "money_flow_month", today);
        let eligible = statement.eligible_accounts().await?;
        let ids = selected_accounts(params, "money_flow_account_ids", &eligible);
        let options = account_options(statement, &eligible).await?;
        let mut bars = Vec::new();
        let mut selected = Value::Null;
        for offset in (0..6).rev() {
            let start = month
                .checked_sub_months(Months::new(offset))
                .unwrap_or(month);
            let period = month_period(start, today);
            let totals = statement.totals_for(&period, ids.as_deref(), None).await?;
            let income = totals.income_money.amount();
            let expense = totals.expense_money.amount();
            if offset == 0 {
                selected = json!({
                    "period": {"start_date": period.start_date(), "end_date": period.end_date()},
                    "month": month, "income": income.to_string(), "expense": expense.to_string(),
                    "balance": (income - expense).to_string(),
                    "income_formatted": formatted(income, currency), "expense_formatted": formatted(expense, currency),
                    "balance_formatted": formatted(income - expense, currency), "account_ids": ids
                });
            }
            bars.push(
                json!({"date": start, "label": l_date(start, "short_month_year"),
                    "short_label": l_date(start, "%b"), "income": number(round(income, 2)),
                    "expense": number(round(expense, 2)), "highlighted": offset == 0,
                    "partial": period.end_date() == today && today.day() < month_end(start).day()
                }),
            );
        }
        selected["bars"] = json!(bars);
        selected["account_options"] = json!(options);
        selected["drilldown_account_ids"] =
            drilldown_account_ids(statement, ids.as_deref(), &eligible).await?;
        result.insert("money_flow".into(), selected);
    }
    if visible.contains(&"spending_trend") {
        result.insert(
            "spending_trend".into(),
            spending(statement, params, today).await?,
        );
    }
    Ok(result)
}

fn symbol(currency: &str) -> String {
    Money::new(Decimal::ZERO, currency)
        .currency()
        .symbol
        .clone()
}

fn formatted(amount: Decimal, currency: &str) -> String {
    Money::new(amount, currency).format()
}

fn segments(categories: &[CategoryTotal], prefix: &str, ring: Decimal) -> Vec<Value> {
    let mut sorted: Vec<_> = categories.iter().filter(|c| !c.total.is_zero()).collect();
    sorted.sort_by_key(|c| std::cmp::Reverse(c.total));
    sorted.into_iter().map(|c| {
        let id = c.category.id.map(|id| id.to_string()).unwrap_or_else(|| {
            if c.category.is_uncategorized() { "uncategorized".into() } else { "other_investments".into() }
        });
        let percentage = if ring.is_zero() { Decimal::ZERO } else { round(c.total / ring * Decimal::ONE_HUNDRED, 1) };
        json!({"id": format!("{prefix}_{id}"), "name": c.category.name,
            "filter_value": if c.category.is_other_investments() { None } else { Some(c.category.filter_value()) },
            "amount": number(round(c.total, 2)), "amount_formatted": formatted(c.total, &c.currency),
            "currency": c.currency, "percentage": number(percentage), "color": c.category.color,
            "icon": c.category.lucide_icon, "clickable": !c.category.is_other_investments()})
    }).collect()
}

fn balance_segment(
    id: &str,
    key: &str,
    amount: Decimal,
    ring: Decimal,
    color: &str,
    icon: &str,
    currency: &str,
) -> Value {
    json!({"id": id, "name": kernel::i18n::t(key), "filter_value": null,
        "amount": number(round(amount, 2)), "amount_formatted": formatted(amount, currency),
        "currency": currency, "percentage": number(if ring.is_zero() { Decimal::ZERO } else { round(amount / ring * Decimal::ONE_HUNDRED, 1) }),
        "color": color, "icon": icon, "clickable": false})
}

fn selected_month(params: &[(String, String)], key: &str, today: NaiveDate) -> NaiveDate {
    let current = today.with_day(1).unwrap();
    params
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, value)| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .and_then(|date| date.with_day(1))
        .unwrap_or(current)
        .min(current)
}

fn month_end(start: NaiveDate) -> NaiveDate {
    start
        .checked_add_months(Months::new(1))
        .and_then(|d| d.checked_sub_days(Days::new(1)))
        .unwrap_or(start)
}

fn month_period(start: NaiveDate, today: NaiveDate) -> Period {
    Period::custom(start, month_end(start).min(today)).expect("clamped month")
}

/// The accounts a drill-down link pins the transactions page to: the ones behind the totals,
/// unless those are everything the page would show anyway (`null`). A long account list breaks
/// forward-auth proxies in front of self-hosted installs.
async fn drilldown_account_ids(
    statement: &IncomeStatement,
    selected: Option<&[Uuid]>,
    eligible: &[Uuid],
) -> sqlx::Result<Value> {
    let mut selected_ids = selected.unwrap_or(eligible).to_vec();
    let mut accessible: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE family_id = $1 AND status IN ('draft', 'active')",
    )
    .bind(statement.family().id)
    .fetch_all(statement.db())
    .await?;
    selected_ids.sort();
    accessible.sort();
    Ok(if selected_ids == accessible {
        Value::Null
    } else {
        json!(selected_ids)
    })
}

fn selected_accounts(
    params: &[(String, String)],
    key: &str,
    eligible: &[Uuid],
) -> Option<Vec<Uuid>> {
    let ids: Vec<_> = params
        .iter()
        .filter(|(k, _)| k == key || k == &format!("{key}[]"))
        .filter_map(|(_, value)| Uuid::parse_str(value).ok())
        .filter(|id| eligible.contains(id))
        .collect();
    (!ids.is_empty()).then_some(ids)
}

/// The compact range for narrow viewports ("Sep 01 - 6, 2026"). The period never spans months,
/// so the end date only needs its day.
fn compact_date_range(start: NaiveDate, end: NaiveDate) -> String {
    if start == end {
        kernel::i18n::t_with(
            "pages.dashboard.spending_trend.date_range_short_single",
            &[("date", &l_date(start, "short")), ("year", &end.year())],
        )
    } else {
        kernel::i18n::t_with(
            "pages.dashboard.spending_trend.date_range_short",
            &[
                ("start_date", &l_date(start, "short")),
                ("end_day", &end.day()),
                ("year", &end.year()),
            ],
        )
    }
}

/// The month the spending widget shows, how many earlier months it overlays, and the periods
/// those make: the selected month (capped at today) followed by each compared month.
fn spending_periods(
    params: &[(String, String)],
    today: NaiveDate,
) -> (NaiveDate, u32, Vec<kernel::period::Period>) {
    let month = selected_month(params, "spending_month", today);
    let count = params
        .iter()
        .find(|(k, _)| k == "spending_compare_months")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .filter(|n| (1..=5).contains(n))
        .unwrap_or(1);
    let periods = (0..=count)
        .map(|offset| {
            let start = month
                .checked_sub_months(Months::new(offset))
                .unwrap_or(month);
            month_period(start, today)
        })
        .collect();
    (month, count, periods)
}

/// The submitted `spending_category_ids`, narrowed to the family's own categories and the
/// uncategorized sentinel, so another family's or a malformed id selects nothing.
fn category_selection(
    params: &[(String, String)],
    categories: &[analytics::category::Category],
) -> Vec<analytics::income_statement::expense_category_filter::CategoryFilter> {
    use analytics::{
        category::UNCATEGORIZED_FILTER_VALUE,
        income_statement::expense_category_filter::CategoryFilter,
    };
    params
        .iter()
        .filter(|(k, _)| k == "spending_category_ids" || k == "spending_category_ids[]")
        .filter_map(|(_, v)| {
            if v == UNCATEGORIZED_FILTER_VALUE {
                Some(CategoryFilter::Uncategorized)
            } else {
                Uuid::parse_str(v)
                    .ok()
                    .filter(|id| categories.iter().any(|c| c.id == Some(*id)))
                    .map(CategoryFilter::Category)
            }
        })
        .collect()
}

fn filter_values(
    ids: &[analytics::income_statement::expense_category_filter::CategoryFilter],
) -> Vec<String> {
    use analytics::{
        category::UNCATEGORIZED_FILTER_VALUE,
        income_statement::expense_category_filter::CategoryFilter,
    };
    ids.iter()
        .map(|id| match id {
            CategoryFilter::Category(id) => id.to_string(),
            CategoryFilter::Uncategorized => UNCATEGORIZED_FILTER_VALUE.to_owned(),
        })
        .collect()
}

/// The category selection as the spending widget resolves it, for callers that build links
/// without rendering the widget. A selection covering every category with spending is the
/// unfiltered state (`None`). While the widget is hidden its ids are only checked against the
/// family's categories, so its queries never run.
pub(crate) async fn resolve_category_ids(
    state: &kernel::AppState,
    current: &kernel::auth::CurrentUser,
    params: &[(String, String)],
    widget_hidden: bool,
) -> Result<Option<Vec<String>>, AppError> {
    use analytics::income_statement::expense_category_filter::ExpenseCategoryFilter;
    let categories =
        analytics::category::Category::for_family(&state.db, current.family.id).await?;
    let ids = category_selection(params, &categories);
    if widget_hidden {
        return Ok((!ids.is_empty()).then(|| filter_values(&ids)));
    }
    let today = current.family.local_date(chrono::Utc::now());
    let family = analytics::scope::FamilyScope::load(&state.db, current.family.id, today).await?;
    let statement = IncomeStatement::new(state.db.clone(), family, None);
    let (_, _, periods) = spending_periods(params, today);
    let filter =
        ExpenseCategoryFilter::new(&statement, &periods, (!ids.is_empty()).then_some(ids)).await?;
    Ok(filter.category_ids.as_deref().map(filter_values))
}

async fn spending(
    statement: &IncomeStatement,
    params: &[(String, String)],
    today: NaiveDate,
) -> Result<Value, AppError> {
    use analytics::{
        category::{Category, UNCATEGORIZED_FILTER_VALUE},
        income_statement::{
            daily_expense_totals::DailyExpenseTotals,
            expense_category_filter::{CategoryFilter, ExpenseCategoryFilter},
        },
        scope::TransactionScope,
    };
    let (month, count, periods) = spending_periods(params, today);
    let categories = Category::for_family(statement.db(), statement.family().id).await?;
    let ids = category_selection(params, &categories);
    let filter =
        ExpenseCategoryFilter::new(statement, &periods, (!ids.is_empty()).then_some(ids)).await?;
    let currency = &statement.family().currency;
    let axis_days = month_end(month).day();
    let mut series = Vec::new();
    let mut totals = Vec::new();
    for period in &periods {
        let scope = TransactionScope::reportable(statement.family().id, today)
            .in_period(period.start_date(), period.end_date());
        let rows = DailyExpenseTotals::new(statement.family(), scope, None)
            .call_by_category(statement.db())
            .await?;
        let mut daily = BTreeMap::<NaiveDate, Decimal>::new();
        for row in rows {
            let include = filter.category_ids.as_ref().is_none_or(|selected| {
                selected.iter().any(|id| match id {
                    CategoryFilter::Uncategorized => row.category_id.is_none(),
                    CategoryFilter::Category(id) => {
                        row.category_id == Some(*id)
                            || categories
                                .iter()
                                .any(|c| c.id == row.category_id && c.parent_id == Some(*id))
                    }
                })
            });
            if include {
                *daily.entry(row.date).or_default() += row.total;
            }
        }
        let mut cumulative = Decimal::ZERO;
        let mut points = Vec::new();
        let mut date = period.start_date();
        while date <= period.end_date() {
            cumulative += daily.get(&date).copied().unwrap_or_default();
            points.push(json!({"day": date.day(), "value": number(round(cumulative, 2)), "date": date, "date_formatted": l_date(date, "short")}));
            date = date.succ_opt().unwrap_or(date);
        }
        totals.push((cumulative, points.clone()));
        if points.len() > axis_days as usize {
            let last = points.last().cloned().unwrap_or_default();
            points.truncate(axis_days as usize);
            let day = axis_days;
            points[axis_days as usize - 1] = last;
            points[axis_days as usize - 1]["day"] = json!(day);
        }
        series.push(points);
    }
    let current = series.first().cloned().unwrap_or_default();
    let elapsed = current.len().min(totals[1].1.len());
    let previous = if month == today.with_day(1).unwrap() && elapsed > 0 {
        totals[1].1[elapsed - 1]["value"]
            .to_string()
            .parse::<Decimal>()
            .ok()
            .unwrap_or_default()
    } else {
        totals[1].0
    };
    let current_total = totals[0].0;
    let comparisons: Vec<_> = periods.iter().skip(1).zip(series.iter().skip(1)).map(|(period, points)| {
        json!({"label": l_date(period.start_date(), "month_year"), "series": points})
    }).collect();
    let labels: Vec<_> = (0..axis_days)
        .filter_map(|day| month.checked_add_days(Days::new(u64::from(day))))
        .map(|date| l_date(date, "short"))
        .collect();
    Ok(json!({"spending_trend_data": {
        "days": axis_days, "current_days": axis_days, "axis_labels": labels,
        "current": current, "comparisons": comparisons, "month": month,
        "current_total": current_total.to_string(), "previous_total": previous.to_string(),
        "delta": (current_total - previous).to_string(),
        "current_total_formatted": formatted(current_total, currency),
        "previous_total_formatted": formatted(previous, currency),
        "delta_formatted": formatted(current_total - previous, currency),
        "previous_label": l_date(periods[1].start_date(), "month_year"),
        "previous_comparison_day": (month == today.with_day(1).unwrap() && elapsed < totals[1].1.len()).then_some(elapsed),
        "current_period": {"start_date": periods[0].start_date(), "end_date": periods[0].end_date()},
        "date_range_short": compact_date_range(periods[0].start_date(), periods[0].end_date()),
        "date_range_long": kernel::i18n::t_with("pages.dashboard.spending_trend.date_range", &[
            ("start_date", &l_date(periods[0].start_date(), "long")), ("end_date", &l_date(periods[0].end_date(), "long"))]),
        "category_ids": filter.category_ids.as_ref().map(|ids| ids.iter().map(|id| match id {
            CategoryFilter::Category(id) => id.to_string(),
            CategoryFilter::Uncategorized => UNCATEGORIZED_FILTER_VALUE.to_owned(),
        }).collect::<Vec<_>>()),
        "category_options": filter.options.iter().map(|option| json!({"id": option.category.id,
            "name": option.category.name, "parent_id": option.category.parent_id,
            "color": option.category.color, "icon": option.category.lucide_icon, "checked": option.checked,
            "value": match option.value { CategoryFilter::Category(id) => id.to_string(), CategoryFilter::Uncategorized => UNCATEGORIZED_FILTER_VALUE.to_owned() }
        })).collect::<Vec<_>>(),
        "selected_category_count": filter.selected_count(), "compare_months": count
    }}))
}

fn number(value: Decimal) -> Value {
    value
        .to_string()
        .parse::<serde_json::Number>()
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

async fn account_options(
    statement: &IncomeStatement,
    eligible: &[Uuid],
) -> sqlx::Result<Vec<Value>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM accounts WHERE family_id = $1 AND id = ANY($2) ORDER BY name, id",
    )
    .bind(statement.family().id)
    .bind(eligible)
    .fetch_all(statement.db())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect())
}

async fn legacy_sankey(statement: &IncomeStatement, period: &Period) -> Result<Value, AppError> {
    use analytics::category::Category;
    let net = statement.net_category_totals(period).await?;
    let income = statement.income_totals(period, None).await?;
    let expense = statement.expense_totals(period, None).await?;
    let invested = round(statement.invested_total(period).await?.amount(), 2);
    let total_income = round(net.total_net_income, 2);
    let total_expense = round(net.total_net_expense, 2);
    let capacity = total_income.max(total_expense + invested);
    let mut children = BTreeMap::<Uuid, (Category, Decimal)>::new();
    for ct in &expense.category_totals {
        if let (Some(_), Some(id)) = (ct.category.parent_id, ct.category.id) {
            children
                .entry(id)
                .or_insert_with(|| (ct.category.clone(), Decimal::ZERO))
                .1 += ct.total;
        }
    }
    for ct in &income.category_totals {
        if let (Some(_), Some(id)) = (ct.category.parent_id, ct.category.id) {
            children
                .entry(id)
                .or_insert_with(|| (ct.category.clone(), Decimal::ZERO))
                .1 -= ct.total;
        }
    }
    let mut nodes = vec![
        json!({"id": "cash_flow_node", "name": "Cash Flow", "filter_value": null,
        "value": number(capacity), "percentage": 100, "color": "var(--color-success)"}),
    ];
    let mut links = Vec::new();
    for (prefix, cats, total, inbound) in [
        ("income", &net.net_income_categories, total_income, true),
        ("expense", &net.net_expense_categories, total_expense, false),
    ] {
        for ct in cats {
            let value = round(ct.total, 2);
            if value.is_zero() {
                continue;
            }
            let pct = percent_of(value, total);
            let color = &ct.category.color;
            let key = ct
                .category
                .id
                .map(|id| id.to_string())
                .unwrap_or_else(|| ct.category.name.clone());
            let parent = nodes.len();
            nodes.push(
                json!({"id": format!("{prefix}_{key}"), "name": ct.category.name,
                "filter_value": ct.category.filter_value(), "value": number(value),
                "percentage": number(pct), "color": color}),
            );
            links.push(legacy_link(
                if inbound { parent } else { 0 },
                if inbound { 0 } else { parent },
                value,
                pct,
                color,
            ));
            if let Some(parent_id) = ct.category.id {
                for (id, (category, net)) in children
                    .iter()
                    .filter(|(_, (c, _))| c.parent_id == Some(parent_id))
                {
                    if net.is_zero() {
                        continue;
                    }
                    let same_side = (*net < Decimal::ZERO) == inbound;
                    let amount = round(net.abs(), 2);
                    if amount.is_zero() {
                        continue;
                    }
                    let child_pct = percent_of(amount, if same_side { value } else { total });
                    let child_prefix = if same_side {
                        prefix
                    } else if inbound {
                        "expense"
                    } else {
                        "income"
                    };
                    let idx = nodes.len();
                    nodes.push(
                        json!({"id": format!("{child_prefix}_sub_{id}"), "name": category.name,
                        "filter_value": category.filter_value(), "value": number(amount),
                        "percentage": number(child_pct), "color": category.color}),
                    );
                    let (source, target) = match (inbound, same_side) {
                        (true, true) => (idx, parent),
                        (false, true) => (parent, idx),
                        (true, false) => (0, idx),
                        (false, false) => (idx, 0),
                    };
                    links.push(legacy_link(
                        source,
                        target,
                        amount,
                        child_pct,
                        &category.color,
                    ));
                }
            }
        }
    }
    if invested > Decimal::ZERO {
        let pct = percent_of(invested, capacity);
        let idx = nodes.len();
        let color = "#0d9488";
        nodes.push(json!({"id": "invested_node", "name": kernel::i18n::t("pages.dashboard.cashflow_preview.node_labels.invested"),
            "filter_value": null, "value": number(invested), "percentage": number(pct), "color": color}));
        links.push(legacy_link(0, idx, invested, pct, color));
    }
    let net = total_income - total_expense - invested;
    if !net.is_zero() {
        let surplus = net > Decimal::ZERO;
        let pct = percent_of(net.abs(), if surplus { total_income } else { capacity });
        let color = if surplus {
            "var(--color-success)"
        } else {
            "var(--color-destructive)"
        };
        let idx = nodes.len();
        nodes.push(json!({"id": if surplus { "surplus_node" } else { "deficit_node" },
            "name": if surplus { "Surplus".to_owned() } else { kernel::i18n::t("pages.dashboard.cashflow_preview.node_labels.deficit") },
            "filter_value": null, "value": number(net.abs()), "percentage": number(pct), "color": color}));
        links.push(legacy_link(
            if surplus { 0 } else { idx },
            if surplus { idx } else { 0 },
            net.abs(),
            pct,
            color,
        ));
    }
    Ok(
        json!({"nodes": nodes, "links": links, "currency_symbol": symbol(&statement.family().currency)}),
    )
}

fn percent_of(amount: Decimal, total: Decimal) -> Decimal {
    if total.is_zero() {
        Decimal::ZERO
    } else {
        round(amount / total * Decimal::ONE_HUNDRED, 1)
    }
}

fn legacy_link(
    source: usize,
    target: usize,
    amount: Decimal,
    percentage: Decimal,
    color: &str,
) -> Value {
    json!({"source": source, "target": target, "value": number(amount), "percentage": number(percentage), "color": color})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_widget_month_is_clamped_to_current_month() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let params = vec![("money_flow_month".into(), "2027-01-20".into())];
        assert_eq!(
            selected_month(&params, "money_flow_month", today),
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
        );
    }

    #[test]
    fn selected_accounts_are_limited_to_eligible_accounts() {
        let eligible = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        let params = vec![
            ("cashflow_account_ids[]".into(), eligible.to_string()),
            ("cashflow_account_ids[]".into(), other.to_string()),
        ];
        assert_eq!(
            selected_accounts(&params, "cashflow_account_ids", &[eligible]),
            Some(vec![eligible])
        );
    }

    #[test]
    fn month_period_ends_today_or_at_month_end() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let start = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        assert_eq!(
            month_period(start, today).end_date(),
            NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()
        );
        assert_eq!(
            month_period(today.with_day(1).unwrap(), today).end_date(),
            today
        );
    }
}
