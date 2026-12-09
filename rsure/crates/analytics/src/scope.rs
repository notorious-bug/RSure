//! The row scoping every income statement query shares: Sure's `family.transactions.visible
//! .excluding_pending...` relation (`TransactionScope`) and the
//! `IncomeStatement::ScopedTransactionsQuery` SQL fragments (`ScopedQuery`).

use chrono::NaiveDate;
use kernel::db::Db;
use uuid::Uuid;

use crate::sql::{quote, text_list, uuid_list};

/// `Transaction::BUDGET_EXCLUDED_KINDS`.
pub const BUDGET_EXCLUDED_KINDS: [&str; 3] = ["funds_movement", "one_time", "cc_payment"];

/// `Transaction::PENDING_PROVIDERS`.
pub(crate) const PENDING_PROVIDERS: [&str; 10] = [
    "akahu",
    "enable_banking",
    "financekit",
    "lunchflow",
    "mercury",
    "monobank",
    "plaid",
    "redbark",
    "simplefin",
    "up",
];

/// `Transaction::PENDING_FLAG_FALSE_VALUES_SQL`.
const PENDING_FLAG_FALSE_VALUES_SQL: &str = "'0', 'f', 'F', 'false', 'FALSE', 'off', 'OFF', ''";

/// Investment subtypes whose `tax_treatment` is deferred, exempt or advantaged
/// (`Investment::SUBTYPES`).
const TAX_ADVANTAGED_INVESTMENT_SUBTYPES: [&str; 46] = [
    "401k",
    "roth_401k",
    "403b",
    "457b",
    "tsp",
    "ira",
    "roth_ira",
    "sep_ira",
    "simple_ira",
    "529_plan",
    "hsa",
    "isa",
    "lisa",
    "sipp",
    "workplace_pension_uk",
    "tfsa",
    "rrsp",
    "fhsa",
    "rdsp",
    "resp",
    "dpsp",
    "prpp",
    "lira",
    "rrif",
    "lif",
    "lrif",
    "prif",
    "rlif",
    "super",
    "smsf",
    "assurance_vie",
    "pea",
    "pillar_3a",
    "riester",
    "nps",
    "apy",
    "life_insurance",
    "epf",
    "ppf",
    "ssy",
    "nsc",
    "infrastructure_bond",
    "tax_free_bond",
    "sgb",
    "pension",
    "retirement",
];

/// What a statement needs to know about the family. "Today" is the family's local date, passed
/// in (never `CURRENT_DATE`), so tests and the server's time zone cannot disagree.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyScope {
    pub id: Uuid,
    pub currency: String,
    pub today: NaiveDate,
    pub investment_contributions_as_spending: bool,
    /// `Family#tax_advantaged_account_ids`.
    pub tax_advantaged_account_ids: Vec<Uuid>,
}

impl FamilyScope {
    pub async fn load(db: &Db, family_id: Uuid, today: NaiveDate) -> sqlx::Result<Self> {
        let (currency, contributions_as_spending): (Option<String>, bool) = sqlx::query_as(
            "SELECT currency, investment_contributions_as_spending FROM families WHERE id = $1",
        )
        .bind(family_id)
        .fetch_one(db)
        .await?;
        let tax_advantaged_account_ids = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT a.id FROM accounts a \
             LEFT JOIN investments i ON i.id = a.accountable_id AND a.accountable_type = 'Investment' \
             LEFT JOIN cryptos cr ON cr.id = a.accountable_id AND a.accountable_type = 'Crypto' \
             LEFT JOIN depositories d ON d.id = a.accountable_id AND a.accountable_type = 'Depository' \
             WHERE a.family_id = $1 AND ( \
               i.subtype IN ({}) \
               OR cr.tax_treatment IN ('tax_deferred', 'tax_exempt') \
               OR d.subtype IN ('hsa'))",
            text_list(&TAX_ADVANTAGED_INVESTMENT_SUBTYPES)
        )))
        .bind(family_id)
        .fetch_all(db)
        .await?;
        Ok(Self {
            id: family_id,
            currency: currency.unwrap_or_else(|| "USD".to_string()),
            today,
            investment_contributions_as_spending: contributions_as_spending,
            tax_advantaged_account_ids,
        })
    }
}

/// `family.transactions.visible...`: the transactions of the family's visible accounts, narrowed
/// by chained conditions, rendered as a `SELECT transactions.* ...` subquery.
#[derive(Debug, Clone)]
pub struct TransactionScope {
    family_id: Uuid,
    conditions: Vec<String>,
}

impl TransactionScope {
    /// `family.transactions`.
    pub fn family(family_id: Uuid) -> Self {
        Self {
            family_id,
            conditions: Vec::new(),
        }
    }

    fn and(mut self, condition: String) -> Self {
        self.conditions.push(condition);
        self
    }

    /// A raw condition over the `transactions`, `entries` and `accounts` aliases, for a predicate
    /// no named scope covers (the bill payments of `bill_expense_totals`).
    pub fn and_sql(self, condition: String) -> Self {
        self.and(condition)
    }

    /// `Transaction.visible`: the account is a draft or active one.
    pub fn visible(self) -> Self {
        self.and("accounts.status IN ('draft', 'active')".to_string())
    }

    /// `Transaction.excluding_pending`.
    pub fn excluding_pending(self) -> Self {
        self.and(not_pending_sql("transactions"))
    }

    /// `Entry.excluding_scheduled`: nothing dated after the family's today.
    pub fn excluding_scheduled(self, today: NaiveDate) -> Self {
        self.and(format!("entries.date <= '{today}'"))
    }

    /// `in_period`: the entry's date lies in the closed range.
    pub fn in_period(self, start: NaiveDate, end: NaiveDate) -> Self {
        self.and(format!("entries.date BETWEEN '{start}' AND '{end}'"))
    }

    /// `with_any_tag`: a subquery rather than a join, so a transaction with several of the tags
    /// is returned once.
    pub fn with_any_tag(self, tag_ids: &[Uuid]) -> Self {
        self.and(format!(
            "transactions.id IN (SELECT taggable_id FROM taggings \
             WHERE tag_id IN ({}) AND taggable_type = 'Transaction')",
            uuid_list(tag_ids)
        ))
    }

    /// `where(entries: { account_id: ids })`.
    pub fn in_accounts(self, account_ids: &[Uuid]) -> Self {
        self.and(format!(
            "entries.account_id IN ({})",
            uuid_list(account_ids)
        ))
    }

    /// The default scope of `IncomeStatement#totals`: visible, posted, not scheduled.
    pub fn reportable(family_id: Uuid, today: NaiveDate) -> Self {
        Self::family(family_id)
            .visible()
            .excluding_pending()
            .excluding_scheduled(today)
    }

    /// The relation's SQL, like `relation.to_sql`.
    pub fn to_sql(&self) -> String {
        let mut sql = format!(
            "SELECT transactions.* FROM transactions \
             INNER JOIN entries ON entries.entryable_type = 'Transaction' AND entries.entryable_id = transactions.id \
             INNER JOIN accounts ON accounts.id = entries.account_id \
             WHERE accounts.family_id = '{}'",
            self.family_id
        );
        for condition in &self.conditions {
            sql.push_str(" AND ");
            sql.push_str(condition);
        }
        sql
    }
}

/// `Transaction.pending_sql(alias)`: a provider flags the row as pending.
pub fn pending_sql(table_alias: &str) -> String {
    let terms: Vec<String> = PENDING_PROVIDERS
        .iter()
        .map(|provider| {
            format!(
                "COALESCE(\"{table_alias}\".extra -> '{provider}' ->> 'pending', '') NOT IN ({PENDING_FLAG_FALSE_VALUES_SQL})"
            )
        })
        .collect();
    format!("({})", terms.join(" OR "))
}

/// `Transaction.not_pending_sql(alias)`.
pub fn not_pending_sql(table_alias: &str) -> String {
    let terms: Vec<String> = PENDING_PROVIDERS
        .iter()
        .map(|provider| {
            format!(
                "COALESCE(\"{table_alias}\".extra -> '{provider}' ->> 'pending', '') NOT IN ({PENDING_FLAG_FALSE_VALUES_SQL})"
            )
        })
        .collect();
    format!("NOT (({}))", terms.join(" OR "))
}

/// `IncomeStatement::ScopedTransactionsQuery`: the fragments are parameterised by `t`, the alias
/// of the caller's transactions table or scope subquery, and assume the entry alias `ae` and
/// account alias `a`.
#[derive(Debug, Clone, Copy)]
pub struct ScopedQuery<'a> {
    pub family: &'a FamilyScope,
    /// The accounts the report counts (`included_account_ids`); `None` means every account.
    pub account_ids: Option<&'a [Uuid]>,
}

impl ScopedQuery<'_> {
    /// Contributions and loan payments are cash outflows whatever their sign, so they classify
    /// as expense; other negative amounts classify as income. A family that does not count
    /// investing as spending gets its contributions classified as `investment` instead.
    pub fn classification_sql(&self, t: &str) -> String {
        let contribution = if self.family.investment_contributions_as_spending {
            "expense"
        } else {
            "investment"
        };
        format!(
            "CASE WHEN {t}.kind = 'investment_contribution' THEN '{contribution}' WHEN {t}.kind = 'loan_payment' THEN 'expense' WHEN ae.amount < 0 THEN 'income' ELSE 'expense' END"
        )
    }

    /// Entry amount converted to the family currency on the entry's date; NULL when the
    /// currency has no rate at all, so the entry is left out of a SUM rather than counted at 1.
    pub fn converted_amount_sql(&self, t: &str) -> String {
        let rate = kernel::fx::rate_sql("ae.currency", &quote(&self.family.currency), "ae.date");
        format!(
            "CASE WHEN {t}.kind IN ('investment_contribution', 'loan_payment') THEN ABS(ae.amount * {rate}) ELSE ae.amount * {rate} END"
        )
    }

    pub fn entries_join_sql(&self, t: &str) -> String {
        format!("JOIN entries ae ON ae.entryable_id = {t}.id AND ae.entryable_type = 'Transaction'")
    }

    pub fn accounts_join_sql(&self) -> &'static str {
        "JOIN accounts a ON a.id = ae.account_id"
    }

    /// Investment activity rows that move money within a portfolio are neither income nor
    /// expenses. Starts with a leading `AND`.
    pub fn investment_activity_label_sql(&self, t: &str) -> String {
        format!(
            "AND ({t}.investment_activity_label IS NULL OR {t}.investment_activity_label NOT IN ('Transfer', 'Sweep In', 'Sweep Out', 'Exchange'))"
        )
    }

    pub fn budget_excluded_kinds_sql(&self) -> String {
        text_list(&BUDGET_EXCLUDED_KINDS)
    }

    /// The row eligibility shared by the totals and their transaction drill-down.
    pub fn reportable_conditions_sql(&self, t: &str, filter_investment_activity: bool) -> String {
        let activity = if filter_investment_activity {
            self.investment_activity_label_sql(t)
        } else {
            String::new()
        };
        format!(
            "{t}.kind NOT IN ({}) {activity} AND ae.excluded = false AND a.family_id = '{}' \
             AND a.status IN ('draft', 'active') AND a.exclude_from_reports = false {} {}",
            self.budget_excluded_kinds_sql(),
            self.family.id,
            self.exclude_tax_advantaged_sql(),
            self.include_finance_accounts_sql()
        )
    }

    /// `Transaction.pending_providers_sql`: a leading `AND` plus the not-pending predicate.
    pub fn pending_providers_sql(&self, t: &str) -> String {
        format!("AND {}", not_pending_sql(t))
    }

    /// Scheduled (future-dated) entries haven't happened yet. Leading `AND`.
    pub fn excluding_scheduled_sql(&self) -> String {
        format!("AND ae.date <= '{}'", self.family.today)
    }

    /// Tax-advantaged accounts are retirement savings, not daily expenses. Leading `AND`, or
    /// nothing when the family has none.
    pub fn exclude_tax_advantaged_sql(&self) -> String {
        if self.family.tax_advantaged_account_ids.is_empty() {
            String::new()
        } else {
            format!(
                "AND a.id NOT IN ({})",
                uuid_list(&self.family.tax_advantaged_account_ids)
            )
        }
    }

    /// Account scoping (`include_finance_accounts_sql` and `scope_to_account_ids_sql` in Sure,
    /// which emit the same condition). Leading `AND`, or nothing for `None`.
    pub fn include_finance_accounts_sql(&self) -> String {
        match self.account_ids {
            None => String::new(),
            Some(ids) => format!("AND a.id IN ({})", uuid_list(ids)),
        }
    }

    /// `ScopedTransactionsQuery#base_sql_params`' `today` and currency, for callers that bind.
    pub fn target_currency_literal(&self) -> String {
        quote(&self.family.currency)
    }
}
