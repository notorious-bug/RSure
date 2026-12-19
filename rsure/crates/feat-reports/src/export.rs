use std::collections::{BTreeMap, HashMap};

use analytics::{category::Category, income_statement::IncomeStatement};
use axum::{
    extract::{FromRequestParts, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{Months, NaiveDate, Utc};
use kernel::{
    AppError, AppState,
    auth::CurrentUser,
    encryption::{self, Mode},
    models::Family,
    money::Money,
    period::Period,
};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    report_period::month_start,
    report_transactions::{ReportRow, export_rows},
    request::ReportRequest,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_escapes_formula_triggering_category_names() {
        for (original, escaped) in [
            ("=SUM(A1)", "'=SUM(A1)"),
            ("'@NOW()", "''@NOW()"),
            ("+44 Taxis", "'+44 Taxis"),
            ("-42.5", "-42.5"),
            ("@2020", "'@2020"),
            ("\t=1", "'\t=1"),
            ("Name, with \"quotes\"", "Name, with \"quotes\""),
        ] {
            assert_eq!(sanitize_category(original), escaped);
        }
    }

    #[test]
    fn monthly_csv_keeps_category_and_total_columns_money_labels_and_blank_separators() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
        let rows = [(-12, start), (5, end)]
            .into_iter()
            .map(|(amount, date)| ReportRow {
                id: Uuid::nil(),
                name: String::new(),
                date,
                account_id: Uuid::nil(),
                category_id: None,
                amount: Decimal::from(amount),
                converted: Some(Decimal::from(amount)),
                family_currency: true,
                kind: "standard".into(),
                trade: false,
                pending: false,
            })
            .collect();
        let period = Period::custom(start, end).unwrap();
        assert_eq!(
            render(&period, "USD", rows, &[]),
            concat!(
                "\"Category\",\"Jan 2026\",\"Feb 2026\",\"Total\"\n",
                "\"INCOME\",\"\",\"\",\"\"\n",
                "\"Uncategorized\",\"$12.00\",\"$0.00\",\"$12.00\"\n",
                "\"TOTAL INCOME\",\"$12.00\",\"$0.00\",\"$12.00\"\n\n",
                "\"EXPENSES\",\"\",\"\",\"\"\n",
                "\"Uncategorized\",\"$0.00\",\"$5.00\",\"$5.00\"\n",
                "\"TOTAL EXPENSES\",\"$0.00\",\"$5.00\",\"$5.00\"\n",
            )
        );
    }
}

pub(crate) async fn download(
    State(state): State<AppState>,
    request: Request,
) -> Result<Response, AppError> {
    let (mut parts, _) = request.into_parts();
    let mut params = ReportRequest::parse(parts.uri.query());
    let header_key = parts
        .headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok());
    let key = params
        .api_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
        .or_else(|| header_key.filter(|key| !key.trim().is_empty()));
    let family = if let Some(key) = key {
        match api_key_family(&state, key).await? {
            Ok(family) => family,
            Err(response) => return Ok(response.into_response()),
        }
    } else {
        match CurrentUser::from_request_parts(&mut parts, &state).await {
            Ok(current) => current.family,
            Err(error) => return Ok(error.into_response()),
        }
    };

    let today = family.local_date(Utc::now());
    let scope = analytics::scope::FamilyScope::load(&state.db, family.id, today).await?;
    let period = params
        .resolve_period(&state.db, &family, today)
        .await?
        .period;
    params.resolve_tags(&state.db, family.id).await?;
    let filters = params.transaction_filters(&period);
    let statement = IncomeStatement::new(state.db.clone(), scope, None);
    let rows = export_rows(&statement, &period, &filters).await?;
    let categories = Category::for_family(&state.db, family.id).await?;
    let data = render(&period, &statement.family().currency, rows, &categories);
    let filename = format!(
        "transactions_breakdown_{}_to_{}.csv",
        period.start_date().format("%Y%m%d"),
        period.end_date().format("%Y%m%d")
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        data,
    )
        .into_response())
}

async fn api_key_family(
    state: &AppState,
    key: &str,
) -> Result<Result<Family, (StatusCode, &'static str)>, AppError> {
    let now = Utc::now().naive_utc();
    let encryption = encryption::active();
    let stored = encryption.as_ref().map_or_else(
        || key.to_owned(),
        |encryption| encryption.encrypt(key, Mode::Deterministic),
    );
    let plaintext = encryption
        .as_ref()
        .filter(|encryption| encryption.support_unencrypted_data())
        .map(|_| key);
    let row: Option<(Uuid, bool, Option<Uuid>, Option<bool>)> = sqlx::query_as(
        "SELECT k.id,
                (k.scopes::jsonb ?| ARRAY['read', 'read_write']) IS TRUE,
                u.family_id, u.active
           FROM api_keys k LEFT JOIN users u ON u.id = k.user_id
          WHERE (k.display_key = $1 OR k.display_key = $2)
            AND k.revoked_at IS NULL
            AND (k.expires_at IS NULL OR k.expires_at >= $3)
          ORDER BY (k.display_key = $1) DESC LIMIT 1",
    )
    .bind(stored)
    .bind(plaintext)
    .bind(now)
    .fetch_optional(&state.db)
    .await?;
    let invalid = (StatusCode::UNAUTHORIZED, "Invalid or expired API key");
    let Some((id, can_read, family_id, active)) = row else {
        return Ok(Err(invalid));
    };
    if !can_read {
        return Ok(Err((
            StatusCode::FORBIDDEN,
            "API key does not have read permission",
        )));
    }
    sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
        .bind(now)
        .bind(id)
        .execute(&state.db)
        .await?;
    let Some(family_id) = family_id else {
        return Ok(Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "User not found for API key",
        )));
    };
    if active != Some(true) {
        return Ok(Err(invalid));
    }
    Ok(Family::find(&state.db, family_id).await?.ok_or((
        StatusCode::INTERNAL_SERVER_ERROR,
        "User does not have an associated family",
    )))
}

#[derive(Default)]
struct CategoryTotals {
    months: BTreeMap<NaiveDate, Decimal>,
    total: Decimal,
}

fn render(
    period: &Period,
    currency: &str,
    rows: Vec<ReportRow>,
    categories: &[Category],
) -> String {
    let categories: HashMap<_, _> = categories
        .iter()
        .filter_map(|category| Some((category.id?, category.name.as_str())))
        .collect();
    let mut income: Vec<(&str, CategoryTotals)> = Vec::new();
    let mut expense: Vec<(&str, CategoryTotals)> = Vec::new();
    let mut indexes = HashMap::new();
    for row in rows {
        let Some(amount) = row.converted.map(|value| value.abs()) else {
            continue;
        };
        let name = row
            .category_id
            .and_then(|id| categories.get(&id).copied())
            .unwrap_or("Uncategorized");
        let is_expense = row.amount.is_sign_positive();
        let data = if is_expense {
            &mut expense
        } else {
            &mut income
        };
        let index = *indexes.entry((is_expense, name)).or_insert_with(|| {
            data.push((name, CategoryTotals::default()));
            data.len() - 1
        });
        *data[index]
            .1
            .months
            .entry(month_start(row.date))
            .or_default() += amount;
        data[index].1.total += amount;
    }
    let months: Vec<_> = std::iter::successors(Some(month_start(period.start_date())), |&month| {
        month.checked_add_months(Months::new(1))
    })
    .take_while(|month| *month <= period.end_date())
    .collect();
    let mut out = String::new();
    write_row(
        &mut out,
        std::iter::once("Category".to_owned())
            .chain(months.iter().map(|date| date.format("%b %Y").to_string()))
            .chain(["Total".to_owned()]),
    );
    for (label, total_label, mut data) in [
        ("INCOME", "TOTAL INCOME", income),
        ("EXPENSES", "TOTAL EXPENSES", expense),
    ] {
        if data.is_empty() {
            continue;
        }
        data.sort_by_key(|(_, totals)| std::cmp::Reverse(totals.total));
        write_row(
            &mut out,
            std::iter::once(label.to_owned())
                .chain(std::iter::repeat_n(String::new(), months.len() + 1)),
        );
        for (name, totals) in &data {
            write_row(
                &mut out,
                std::iter::once(sanitize_category(name))
                    .chain(months.iter().map(|month| {
                        Money::new(
                            totals.months.get(month).copied().unwrap_or_default(),
                            currency,
                        )
                        .format()
                    }))
                    .chain([Money::new(totals.total, currency).format()]),
            );
        }
        let total = data.iter().map(|(_, totals)| totals.total).sum::<Decimal>();
        write_row(
            &mut out,
            std::iter::once(total_label.to_owned())
                .chain(months.iter().map(|month| {
                    let amount = data
                        .iter()
                        .filter_map(|(_, totals)| totals.months.get(month))
                        .copied()
                        .sum::<Decimal>();
                    Money::new(amount, currency).format()
                }))
                .chain([Money::new(total, currency).format()]),
        );
        if label == "INCOME" {
            out.push('\n');
        }
    }
    out
}

fn write_row(out: &mut String, cells: impl IntoIterator<Item = String>) {
    for (index, cell) in cells.into_iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&cell.replace('"', "\"\""));
        out.push('"');
    }
    out.push('\n');
}

fn sanitize_category(value: &str) -> String {
    let trigger = value
        .trim_start_matches('\'')
        .starts_with(['=', '+', '-', '@', '\t', '\r', '\n']);
    let numeric = value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
        && value.parse::<f64>().is_ok();
    if trigger && !numeric {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}
