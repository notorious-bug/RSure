use std::collections::BTreeMap;

use chrono::{Months, NaiveDate};
use kernel::{AppError, db::Db, models::Family, period::Period};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    calculations::Granularity,
    report_period::{PeriodType, ReportPeriod, parse_date},
    report_transactions::{BreakdownSort, SortDirection, TransactionFilters},
};

pub(crate) const TAG_QUERY: &str = "filter_tag_ids[]";
pub(crate) const CATEGORY_QUERY: &str = "trend_category_ids[]";

#[derive(Debug)]
pub(crate) struct ReportRequest {
    pub(crate) kind: PeriodType,
    pub(crate) start: Option<NaiveDate>,
    pub(crate) end: Option<NaiveDate>,
    pub(crate) tag_ids: Vec<Uuid>,
    pub(crate) trend_categories: Vec<String>,
    pub(crate) trend_granularity: Option<Granularity>,
    pub(crate) api_key: Option<String>,
    values: BTreeMap<String, String>,
}

impl ReportRequest {
    pub(crate) fn parse(query: Option<&str>) -> Self {
        let mut values = BTreeMap::new();
        let mut tag_ids = Vec::new();
        let mut trend_categories = Vec::new();
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match key.as_ref() {
                TAG_QUERY => tag_ids.extend(value.parse::<Uuid>().ok()),
                CATEGORY_QUERY | "trend_category_ids" => trend_categories.push(value.into_owned()),
                _ => {
                    values.insert(key.into_owned(), value.into_owned());
                }
            }
        }
        let trend_granularity = match values.get("trend_granularity").map(String::as_str) {
            Some("month") => Some(Granularity::Month),
            Some("year") => Some(Granularity::Year),
            _ => None,
        };
        Self {
            kind: PeriodType::parse(values.get("period_type").map_or("", String::as_str)),
            start: values.get("start_date").and_then(|date| parse_date(date)),
            end: values.get("end_date").and_then(|date| parse_date(date)),
            api_key: values.remove("api_key"),
            tag_ids,
            trend_categories,
            trend_granularity,
            values,
        }
    }

    pub(crate) fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    pub(crate) async fn resolve_period(
        &self,
        db: &Db,
        family: &Family,
        today: NaiveDate,
    ) -> Result<ReportPeriod, AppError> {
        let earliest = if self.kind == PeriodType::AllTime && self.start.is_none() {
            sqlx::query_scalar(
                "SELECT MIN(e.date) FROM entries e JOIN accounts a ON a.id = e.account_id
                 WHERE a.family_id = $1
                   AND e.entryable_type IN ('Transaction', 'Trade') AND e.date <= $2",
            )
            .bind(family.id)
            .bind(today)
            .fetch_one(db)
            .await?
        } else {
            None
        };
        self.kind
            .resolve(today, self.start, self.end, earliest)
            .map_err(AppError::from)
    }

    pub(crate) async fn resolve_tags(
        &mut self,
        db: &Db,
        family_id: Uuid,
    ) -> sqlx::Result<Vec<ReportTag>> {
        let tags: Vec<ReportTag> = sqlx::query_as(
            "SELECT id, COALESCE(name, '') AS name FROM tags
             WHERE family_id = $1 ORDER BY LOWER(name), name, id",
        )
        .bind(family_id)
        .fetch_all(db)
        .await?;
        self.tag_ids = tags
            .iter()
            .filter(|tag| self.tag_ids.contains(&tag.id))
            .map(|tag| tag.id)
            .collect();
        Ok(tags)
    }

    pub(crate) fn granularity(&self, period: &Period) -> Granularity {
        self.trend_granularity.unwrap_or_else(|| {
            if period
                .start_date()
                .checked_add_months(Months::new(24))
                .is_some_and(|date| date < period.end_date())
            {
                Granularity::Year
            } else {
                Granularity::Month
            }
        })
    }

    pub(crate) fn transaction_filters(&self, period: &Period) -> TransactionFilters {
        let start = self.get("filter_date_start");
        let date_start = parse_date(start);
        let date_end = if start.is_empty() || date_start.is_some() {
            parse_date(self.get("filter_date_end"))
        } else {
            None
        };
        TransactionFilters {
            category_id: self.get("filter_category_id").parse().ok(),
            account_id: self.get("filter_account_id").parse().ok(),
            amount_min: parse_amount(self.get("filter_amount_min")),
            amount_max: parse_amount(self.get("filter_amount_max")),
            date_start: date_start.filter(|date| *date >= period.start_date()),
            date_end: date_end.filter(|date| *date <= period.end_date()),
            tag_ids: self.tag_ids.clone(),
        }
    }

    pub(crate) fn sort(&self) -> BreakdownSort {
        if self.get("sort_by") == "count" {
            BreakdownSort::Count
        } else {
            BreakdownSort::Amount
        }
    }

    pub(crate) fn direction(&self) -> SortDirection {
        if self.get("sort_direction") == "asc" {
            SortDirection::Asc
        } else {
            SortDirection::Desc
        }
    }

    pub(crate) fn link_params(
        &self,
        kind: PeriodType,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) -> Vec<(String, String)> {
        let mut pairs = vec![("period_type".to_owned(), kind.key().to_owned())];
        pairs.extend(
            self.tag_ids
                .iter()
                .map(|id| (TAG_QUERY.to_owned(), id.to_string())),
        );
        pairs.extend(
            self.trend_categories
                .iter()
                .cloned()
                .map(|id| (CATEGORY_QUERY.to_owned(), id)),
        );
        if let Some(granularity) = self.trend_granularity {
            pairs.push((
                "trend_granularity".into(),
                granularity_key(granularity).into(),
            ));
        }
        for key in [
            "sort_by",
            "sort_direction",
            "filter_category_id",
            "filter_account_id",
            "filter_amount_min",
            "filter_amount_max",
            "filter_date_start",
            "filter_date_end",
        ] {
            if let Some(value) = self.values.get(key).filter(|value| !value.is_empty()) {
                pairs.push((key.to_owned(), value.clone()));
            }
        }
        pairs.extend(start.map(|date| ("start_date".to_owned(), date.to_string())));
        pairs.extend(end.map(|date| ("end_date".to_owned(), date.to_string())));
        pairs
    }

    pub(crate) fn url(
        &self,
        path: &str,
        kind: PeriodType,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) -> String {
        url(path, &self.link_params(kind, start, end))
    }
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct ReportTag {
    pub(crate) id: Uuid,
    pub(crate) name: String,
}

pub(crate) fn granularity_key(value: Granularity) -> &'static str {
    match value {
        Granularity::Month => "month",
        Granularity::Year => "year",
    }
}

pub(crate) fn url(path: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish();
    format!("{path}?{query}")
}

fn parse_amount(value: &str) -> Option<Decimal> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(
        Decimal::from_scientific(value)
            .or_else(|_| value.parse())
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_single_trend_category_id_as_a_string() {
        let id = Uuid::from_u128(42);
        let query = format!("trend_category_ids={id}");
        let request = ReportRequest::parse(Some(&query));
        assert_eq!(request.trend_categories, vec![id.to_string()]);
    }

    #[test]
    fn malformed_trend_category_params_are_ignored() {
        let request = ReportRequest::parse(Some("trend_category_ids%5Bfoo%5D=bar"));
        assert!(request.trend_categories.is_empty());
    }

    #[test]
    fn trend_granularity_uses_calendar_months_and_respects_overrides() {
        let start = NaiveDate::from_ymd_opt(2024, 3, 1).unwrap();
        let boundary = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let after = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        let request = ReportRequest::parse(Some("period_type=all_time"));
        assert_eq!(
            request.granularity(&Period::custom(start, boundary).unwrap()),
            Granularity::Month
        );
        assert_eq!(
            request.granularity(&Period::custom(start, after).unwrap()),
            Granularity::Year
        );
        let explicit = ReportRequest::parse(Some("trend_granularity=month"));
        assert_eq!(
            explicit.granularity(&Period::custom(start, after).unwrap()),
            Granularity::Month
        );
    }
}
