//! Port of `InvestmentStatement#data_quality_issues`: holdings the user should check before trusting
//! the figures. Missing cost basis, a provider that is not healthy, a stale last quote, and a position
//! that went below zero on a manually kept account.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::investment_statement::{Ctx, HELD_SECURITY_COLUMNS, HeldSecurity, InvestmentStatement};
use crate::sql::uuid_list;

/// A quote older than this many days before `as_of` is stale.
pub const STALE_PRICE_AFTER_DAYS: i64 = 5;

/// `DATA_QUALITY_KINDS`: the order issues sort by.
pub const DATA_QUALITY_KINDS: [DataQualityKind; 4] = [
    DataQualityKind::MissingCostBasis,
    DataQualityKind::StalePrice,
    DataQualityKind::Provider,
    DataQualityKind::NegativePosition,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataQualityKind {
    MissingCostBasis,
    StalePrice,
    Provider,
    NegativePosition,
}

/// The health of a security's price provider (`Security#provider_status`). Only `Ok` is healthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStatus {
    Ok,
    Offline,
    NoProvider,
    Stale,
}

/// `Account#negative_positions`' entry: the first day a security's holding was below zero and the
/// lowest quantity it reached.
#[derive(Debug, Clone, PartialEq)]
pub struct NegativePosition {
    pub first_date: NaiveDate,
    pub lowest_qty: Decimal,
}

/// The `detail` of an issue: the provider status, the last quote (None when there is none on or before
/// `as_of`), or the negative position.
#[derive(Debug, Clone, PartialEq)]
pub enum IssueDetail {
    None,
    Provider(ProviderStatus),
    LastQuote(Option<NaiveDate>),
    NegativePosition(NegativePosition),
}

/// `DataQualityIssue`.
#[derive(Debug, Clone, PartialEq)]
pub struct DataQualityIssue {
    pub kind: DataQualityKind,
    pub security: HeldSecurity,
    /// The holding a missing cost basis is about. None for the other kinds.
    pub holding_id: Option<Uuid>,
    /// The account the issue is in. None for the security-level kinds.
    pub account_id: Option<Uuid>,
    pub detail: IssueDetail,
}

impl InvestmentStatement {
    /// `data_quality_issues(as_of:)`. `as_of` is the price cut-off only; the holdings are today's.
    /// Issues sort by kind (in [`DATA_QUALITY_KINDS`] order), then ticker, security id, account id and
    /// holding id.
    pub async fn data_quality_issues(
        &self,
        as_of: NaiveDate,
    ) -> sqlx::Result<Vec<DataQualityIssue>> {
        let ctx = self.ctx().await?;
        let mut issues = Vec::new();

        for position in ctx.positions.iter() {
            if !position.security.is_cash() && position.avg_cost().is_none() {
                issues.push(DataQualityIssue {
                    kind: DataQualityKind::MissingCostBasis,
                    security: position.security.clone(),
                    holding_id: Some(position.holding.id),
                    account_id: Some(position.holding.account_id),
                    detail: IssueDetail::None,
                });
            }
        }

        let latest = self.latest_quote_dates(as_of).await?;
        let mut seen = HashSet::new();
        for position in ctx.positions.iter() {
            let security = &position.security;
            if security.is_cash() || !seen.insert(security.id) {
                continue;
            }
            match self.provider_status(security) {
                // A stale price is only reported while the provider is healthy: an unhealthy provider
                // is the cause, and a second issue would repeat it.
                ProviderStatus::Ok => {
                    let last = latest.get(&security.id).copied();
                    let stale = match last {
                        None => true,
                        Some(date) => (as_of - date).num_days() > STALE_PRICE_AFTER_DAYS,
                    };
                    if stale {
                        issues.push(DataQualityIssue {
                            kind: DataQualityKind::StalePrice,
                            security: security.clone(),
                            holding_id: None,
                            account_id: None,
                            detail: IssueDetail::LastQuote(last),
                        });
                    }
                }
                status => issues.push(DataQualityIssue {
                    kind: DataQualityKind::Provider,
                    security: security.clone(),
                    holding_id: None,
                    account_id: None,
                    detail: IssueDetail::Provider(status),
                }),
            }
        }

        issues.extend(self.negative_position_issues(&ctx).await?);

        issues.sort_by_key(|issue| {
            (
                DATA_QUALITY_KINDS
                    .iter()
                    .position(|kind| *kind == issue.kind)
                    .unwrap_or(usize::MAX),
                issue.security.ticker.clone(),
                issue.security.id,
                issue.account_id,
                issue.holding_id,
            )
        });
        Ok(issues)
    }

    /// `provider_status`: offline first, then no provider configured, then recent fetch failures, else
    /// healthy.
    fn provider_status(&self, security: &HeldSecurity) -> ProviderStatus {
        if security.offline {
            ProviderStatus::Offline
        } else if !self.securities_provider_configured {
            ProviderStatus::NoProvider
        } else if security.failed_fetch_count > 0 {
            ProviderStatus::Stale
        } else {
            ProviderStatus::Ok
        }
    }

    /// `negative_positions` for the investment accounts with no provider link: a security whose
    /// holding went below zero at some date, with the first such date and the lowest quantity. One
    /// query for every account. A recovered position still counts, as it does in Sure.
    async fn negative_position_issues(&self, ctx: &Ctx) -> sqlx::Result<Vec<DataQualityIssue>> {
        let account_ids: Vec<Uuid> = ctx.accounts.iter().map(|account| account.id).collect();
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Uuid, Option<NaiveDate>, Decimal)> = sqlx::query_as(
            sqlx::AssertSqlSafe(format!(
                "SELECT h.account_id, h.security_id, MIN(h.date) FILTER (WHERE h.qty < 0), MIN(h.qty) \
                 FROM holdings h \
                 WHERE h.account_id IN ({}) \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM account_providers ap WHERE ap.account_id = h.account_id \
                   ) \
                 GROUP BY h.account_id, h.security_id \
                 HAVING MIN(h.qty) < 0",
                uuid_list(&account_ids)
            )),
        )
        .fetch_all(&self.db)
        .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut securities: HashMap<Uuid, HeldSecurity> = ctx
            .positions
            .iter()
            .map(|position| (position.security.id, position.security.clone()))
            .collect();
        let missing: Vec<Uuid> = rows
            .iter()
            .map(|row| row.1)
            .filter(|id| !securities.contains_key(id))
            .collect();
        if !missing.is_empty() {
            let fetched: Vec<HeldSecurity> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {HELD_SECURITY_COLUMNS} FROM securities WHERE id = ANY($1)"
            )))
            .bind(missing)
            .fetch_all(&self.db)
            .await?;
            securities.extend(fetched.into_iter().map(|security| (security.id, security)));
        }

        Ok(rows
            .into_iter()
            .filter_map(|(account_id, security_id, first_date, lowest_qty)| {
                let first_date = first_date?;
                let security = securities.get(&security_id)?.clone();
                Some(DataQualityIssue {
                    kind: DataQualityKind::NegativePosition,
                    security,
                    holding_id: None,
                    account_id: Some(account_id),
                    detail: IssueDetail::NegativePosition(NegativePosition {
                        first_date,
                        lowest_qty,
                    }),
                })
            })
            .collect())
    }
}
