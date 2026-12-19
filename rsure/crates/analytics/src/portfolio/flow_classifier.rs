//! Port of `app/models/portfolio/flow_classifier.rb`: what a cash movement in an investment or
//! crypto account *is*.
//!
//! Every entry is one of five things: external inflow, external outflow, income, fee, or internal
//! (a buy, sell, sweep, exchange, or a transfer whose other leg is also in scope). Scope is a required
//! argument: a transfer between two brokerage accounts is internal to the family portfolio and
//! external to either account alone.
//!
//! Two forms answer the same question and must agree. [`FlowClassifier::classify`] is the Rust form
//! of Sure's Ruby `#classify`, reading one entry; [`FlowClassifier::classify_ids`] runs the SQL CASE
//! ([`FlowClassifier::sql_case`]) that the daily queries embed. Sum signed amounts per class:
//! income and fee are decided by label, not by the sign of the amount.
//!
//! Neither form filters by family: the caller passes entry ids and scope accounts it has already
//! scoped.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use crate::scope::{PENDING_PROVIDERS, not_pending_sql, pending_sql};
use crate::sql::{text_list, uuid_list};

/// The five classes, by their SQL spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FlowClass {
    ExternalInflow,
    ExternalOutflow,
    Income,
    Fee,
    Internal,
}

impl FlowClass {
    fn from_sql(value: &str) -> Option<Self> {
        match value {
            "external_inflow" => Some(Self::ExternalInflow),
            "external_outflow" => Some(Self::ExternalOutflow),
            "income" => Some(Self::Income),
            "fee" => Some(Self::Fee),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }
}

/// What a label means. `Other` and unknown labels have no rule and fall through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelRule {
    Income,
    Fee,
    Internal,
    /// Contribution and Withdrawal: the direction of the money, unless a linked transfer says
    /// otherwise.
    External,
    /// Transfer: resolved like `External`, except that a security moved between accounts is
    /// internal when its opposite leg is in scope.
    Transfer,
}

/// `LABEL_RULES`. "Exchange" is internal here, as Transaction::INTERNAL_MOVEMENT_LABELS has it, but
/// Trade::INTERNAL_MOVEMENT_LABELS excludes it: a security exchange can realise a gain, which is a
/// cost-basis question this table does not answer.
pub const LABEL_RULES: &[(&str, Option<LabelRule>)] = &[
    ("Dividend", Some(LabelRule::Income)),
    ("Interest", Some(LabelRule::Income)),
    ("Fee", Some(LabelRule::Fee)),
    ("Buy", Some(LabelRule::Internal)),
    ("Sell", Some(LabelRule::Internal)),
    ("Reinvestment", Some(LabelRule::Internal)),
    ("Sweep In", Some(LabelRule::Internal)),
    ("Sweep Out", Some(LabelRule::Internal)),
    ("Exchange", Some(LabelRule::Internal)),
    ("Contribution", Some(LabelRule::External)),
    ("Withdrawal", Some(LabelRule::External)),
    ("Transfer", Some(LabelRule::Transfer)),
    ("Other", None),
];

/// `Transaction::TRANSFER_KINDS`.
pub(crate) const TRANSFER_KINDS: [&str; 4] = [
    "funds_movement",
    "cc_payment",
    "loan_payment",
    "investment_contribution",
];

pub(crate) const TRANSFER_LABEL: &str = "Transfer";

/// `Transaction::PENDING_FLAG_TYPE`'s false values, as ActiveModel reads them (an empty string is nil).
const PENDING_FALSE_STRINGS: [&str; 8] = ["0", "f", "F", "false", "FALSE", "off", "OFF", ""];

/// A classifier's scope and its three reading options (see the builder methods).
#[derive(Debug, Clone)]
pub struct FlowClassifier {
    scope_account_ids: Vec<Uuid>,
    include_excluded: bool,
    active_until_dates: BTreeMap<Uuid, NaiveDate>,
    strict_leg_pairing: bool,
}

/// The `entries` row and the trade or transaction it points at, as the Ruby classifier reads them.
#[derive(sqlx::FromRow)]
struct EntryRow {
    id: Uuid,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    excluded: bool,
    entryable_type: String,
    entryable_id: Uuid,
    trade_qty: Option<Decimal>,
    trade_security_id: Option<Uuid>,
    trade_label: Option<String>,
    transaction_kind: Option<String>,
    transaction_transfer_id: Option<Uuid>,
    transaction_label: Option<String>,
    transaction_extra: Option<Value>,
    parent_label: Option<String>,
}

/// The parts of an entry the decision reads.
struct FlowEntry {
    id: Uuid,
    account_id: Uuid,
    date: NaiveDate,
    amount: Decimal,
    excluded: bool,
    shape: Shape,
}

enum Shape {
    Trade {
        qty: Decimal,
        security_id: Uuid,
        label: Option<String>,
    },
    Transaction {
        transaction_id: Uuid,
        kind: String,
        transfer_id: Option<Uuid>,
        label: Option<String>,
        parent_label: Option<String>,
        pending: bool,
    },
    /// Valuations and any other entryable: never a flow.
    Other,
}

impl FlowEntry {
    fn from_row(row: EntryRow) -> Self {
        let shape = match row.entryable_type.as_str() {
            "Trade" => match (row.trade_qty, row.trade_security_id) {
                (Some(qty), Some(security_id)) => Shape::Trade {
                    qty,
                    security_id,
                    label: row.trade_label,
                },
                _ => Shape::Other,
            },
            "Transaction" => Shape::Transaction {
                transaction_id: row.entryable_id,
                kind: row.transaction_kind.unwrap_or_default(),
                transfer_id: row.transaction_transfer_id,
                label: row.transaction_label,
                parent_label: row.parent_label,
                pending: pending_extra(row.transaction_extra.as_ref()),
            },
            _ => Shape::Other,
        };
        Self {
            id: row.id,
            account_id: row.account_id,
            date: row.date,
            amount: row.amount,
            excluded: row.excluded,
            shape,
        }
    }
}

impl FlowClassifier {
    /// The scope is the only argument: a classifier always answers a question about one scope.
    pub fn new(scope_account_ids: impl IntoIterator<Item = Uuid>) -> Self {
        let mut ids: Vec<Uuid> = Vec::new();
        for id in scope_account_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Self {
            scope_account_ids: ids,
            include_excluded: false,
            active_until_dates: BTreeMap::new(),
            strict_leg_pairing: false,
        }
    }

    /// Classify an excluded entry as if it were not excluded. Excluding hides an entry from budgets
    /// and reports, but the balance calculators still apply it, so a reader reconciling against
    /// balances has to see it as the flow it was. Split parents are excluded too and are not
    /// applied; that reader skips them itself.
    #[must_use]
    pub fn include_excluded(mut self, include: bool) -> Self {
        self.include_excluded = include;
        self
    }

    /// `{ account_id => last date in scope }`, for a scope whose membership changes over time. An
    /// account without an entry is in scope on every date; one outside the scope is ignored.
    #[must_use]
    pub fn active_until_dates(
        mut self,
        dates: impl IntoIterator<Item = (Uuid, NaiveDate)>,
    ) -> Self {
        self.active_until_dates = dates
            .into_iter()
            .filter(|(account_id, _)| self.scope_account_ids.contains(account_id))
            .collect();
        self
    }

    /// Pair two legs as one internal move only when they moved the same balances on the same day,
    /// for a reader that values flows day by day. Off by default: a period total reads a transfer
    /// as one move whichever days its legs post on.
    #[must_use]
    pub fn strict_leg_pairing(mut self, strict: bool) -> Self {
        self.strict_leg_pairing = strict;
        self
    }

    /// Inside the scope on `date`: one of its accounts, and not past its cut-off.
    fn in_scope_on(&self, account_id: Uuid, date: NaiveDate) -> bool {
        self.scope_account_ids.contains(&account_id)
            && self
                .active_until_dates
                .get(&account_id)
                .is_none_or(|until| date <= *until)
    }

    pub fn scope_account_ids(&self) -> &[Uuid] {
        &self.scope_account_ids
    }

    /// The activity labels a rule covers, in table order.
    pub fn labels_for(rule: LabelRule) -> Vec<&'static str> {
        LABEL_RULES
            .iter()
            .filter(|(_, label_rule)| *label_rule == Some(rule))
            .map(|(label, _)| *label)
            .collect()
    }

    /// The class of one entry, or `None` when it carries no flow: excluded, pending, or a valuation.
    pub async fn classify(&self, db: &Db, entry_id: Uuid) -> sqlx::Result<Option<FlowClass>> {
        let Some(entry) = self.load(db, entry_id).await? else {
            return Ok(None);
        };
        if entry.excluded && !self.include_excluded {
            return Ok(None);
        }

        match &entry.shape {
            Shape::Trade {
                qty,
                security_id,
                label,
            } => {
                self.classify_trade(db, &entry, *qty, *security_id, label.as_deref())
                    .await
            }
            Shape::Transaction { .. } => self.classify_transaction(db, &entry).await,
            Shape::Other => Ok(None),
        }
    }

    /// The same decision as [`FlowClassifier::classify`] for each id, taken in SQL. Ids that match no
    /// entry are absent from the map; an entry that carries no flow maps to `None`.
    pub async fn classify_ids(
        &self,
        db: &Db,
        entry_ids: &[Uuid],
    ) -> sqlx::Result<HashMap<Uuid, Option<FlowClass>>> {
        if entry_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let sql = format!(
            "SELECT entries.id, {case} FROM entries {joins} WHERE entries.id = ANY($1)",
            case = self.sql_case(),
            joins = self.sql_joins(),
        );
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(entry_ids.to_vec())
            .fetch_all(db)
            .await?;

        Ok(rows
            .into_iter()
            .map(|(id, class)| (id, class.as_deref().and_then(FlowClass::from_sql)))
            .collect())
    }

    /// The joins [`FlowClassifier::sql_case`] relies on. The caller selects FROM `entries` and places
    /// this before its WHERE clause.
    ///
    /// The transfers are joined once per side, and the sign of the amount chooses between them, so a
    /// leg whose sign flipped after its transfer was saved still has one row. Only a confirmed transfer
    /// links two legs: a suggestion stays out of reports until it is confirmed.
    pub fn sql_joins(&self) -> String {
        format!(
            "LEFT JOIN trades ON entries.entryable_type = 'Trade' AND trades.id = entries.entryable_id \
             LEFT JOIN transactions ON entries.entryable_type = 'Transaction' AND transactions.id = entries.entryable_id \
             LEFT JOIN transfers flow_sign_transfers \
               ON entries.entryable_type = 'Transaction' \
               AND flow_sign_transfers.status = 'confirmed' \
               AND (flow_sign_transfers.inflow_transaction_id = transactions.id OR flow_sign_transfers.outflow_transaction_id = transactions.id) \
               AND CASE WHEN entries.amount > 0 THEN flow_sign_transfers.outflow_transaction_id ELSE flow_sign_transfers.inflow_transaction_id END = transactions.id \
               AND NOT EXISTS ( \
                 SELECT 1 FROM transfers flow_earlier_sign_transfers \
                 WHERE flow_earlier_sign_transfers.status = 'confirmed' \
                   AND ((entries.amount > 0 AND flow_earlier_sign_transfers.outflow_transaction_id = transactions.id) \
                     OR (NOT (entries.amount > 0) AND flow_earlier_sign_transfers.inflow_transaction_id = transactions.id)) \
                   AND (flow_earlier_sign_transfers.created_at, flow_earlier_sign_transfers.id) < (flow_sign_transfers.created_at, flow_sign_transfers.id) \
               ) \
             LEFT JOIN transfers flow_other_transfers \
               ON entries.entryable_type = 'Transaction' \
               AND flow_sign_transfers.id IS NULL \
               AND flow_other_transfers.status = 'confirmed' \
               AND (flow_other_transfers.inflow_transaction_id = transactions.id OR flow_other_transfers.outflow_transaction_id = transactions.id) \
               AND CASE WHEN entries.amount > 0 THEN flow_other_transfers.inflow_transaction_id ELSE flow_other_transfers.outflow_transaction_id END = transactions.id \
               AND NOT EXISTS ( \
                 SELECT 1 FROM transfers flow_earlier_other_transfers \
                 WHERE flow_earlier_other_transfers.status = 'confirmed' \
                   AND ((entries.amount <= 0 AND flow_earlier_other_transfers.outflow_transaction_id = transactions.id) \
                     OR (NOT (entries.amount <= 0) AND flow_earlier_other_transfers.inflow_transaction_id = transactions.id)) \
                   AND (flow_earlier_other_transfers.created_at, flow_earlier_other_transfers.id) < (flow_other_transfers.created_at, flow_other_transfers.id) \
               ) \
             CROSS JOIN LATERAL ( \
               SELECT \
                 COALESCE(flow_sign_transfers.inflow_transaction_id, flow_other_transfers.inflow_transaction_id) AS inflow_transaction_id, \
                 COALESCE(flow_sign_transfers.outflow_transaction_id, flow_other_transfers.outflow_transaction_id) AS outflow_transaction_id \
             ) flow_transfers \
             LEFT JOIN entries flow_parent_entries \
               ON flow_parent_entries.id = entries.parent_entry_id AND flow_parent_entries.entryable_type = 'Transaction' \
             LEFT JOIN transactions flow_parent_transactions ON flow_parent_transactions.id = flow_parent_entries.entryable_id \
             LEFT JOIN entries flow_counterpart_entries \
               ON flow_counterpart_entries.entryable_type = 'Transaction' \
               AND flow_counterpart_entries.account_id = ANY({scope}) \
               AND flow_counterpart_entries.entryable_id = CASE \
                 WHEN flow_transfers.inflow_transaction_id = transactions.id THEN flow_transfers.outflow_transaction_id \
                 ELSE flow_transfers.inflow_transaction_id \
               END \
             LEFT JOIN transactions flow_counterpart_transactions \
               ON flow_counterpart_transactions.id = flow_counterpart_entries.entryable_id \
             {security_join}",
            scope = self.scope_ids_sql(),
            security_join = self.security_transfers_join_sql(),
        )
    }

    /// A CASE expression yielding the class name as text, or NULL, for the rows the joins above
    /// produce. Every literal in it comes from the constants in this module, and the scope ids are
    /// written as typed literals.
    pub fn sql_case(&self) -> String {
        let excluded = if self.include_excluded {
            ""
        } else {
            "WHEN entries.excluded THEN NULL "
        };
        format!(
            "CASE \
               {excluded}\
               WHEN entries.entryable_type NOT IN ('Trade', 'Transaction') THEN NULL \
               WHEN entries.entryable_type = 'Transaction' AND {pending} THEN NULL \
               WHEN transactions.transfer_id IS NOT NULL AND transactions.kind = 'standard' THEN 'fee' \
               WHEN {label} IN ({income}) THEN 'income' \
               WHEN {label} IN ({fee}) THEN 'fee' \
               WHEN {label} IN ({internal}) THEN 'internal' \
               WHEN entries.entryable_type = 'Trade' AND {label} IN ({cash_settled}) \
                 AND trades.qty * entries.amount > 0 THEN 'internal' \
               WHEN {label} IN ({external}) THEN {transfer_resolution} \
               WHEN {label} = '{transfer_label}' AND entries.entryable_type = 'Trade' \
                 THEN CASE WHEN {security_counterpart} THEN 'internal' ELSE {direction} END \
               WHEN {label} = '{transfer_label}' THEN {transfer_resolution} \
               WHEN entries.entryable_type = 'Trade' THEN 'internal' \
               WHEN transactions.kind IN ({transfer_kinds}) THEN {transfer_resolution} \
               ELSE {direction} \
             END",
            pending = pending_sql("transactions"),
            label = LABEL_SQL,
            income = text_list(&labels(LabelRule::Income)),
            fee = text_list(&labels(LabelRule::Fee)),
            internal = text_list(&labels(LabelRule::Internal)),
            external = text_list(&labels(LabelRule::External)),
            cash_settled = text_list(&self.cash_settled_labels()),
            transfer_label = TRANSFER_LABEL,
            transfer_kinds = text_list(&TRANSFER_KINDS),
            transfer_resolution = self.transfer_resolution_sql(),
            security_counterpart = self.security_transfer_counterpart_in_scope_sql(),
            direction = DIRECTION_SQL,
        )
    }

    fn scope_ids_sql(&self) -> String {
        format!("ARRAY[{}]::uuid[]", uuid_list(&self.scope_account_ids))
    }

    /// `#in_scope_on?` as SQL, on the date of the entry the CASE is classifying unless
    /// `date_expression` names another. With no cut-offs it is the plain membership test.
    fn in_scope_sql(&self, account_expression: &str, date_expression: &str) -> String {
        let membership = format!("{account_expression} = ANY({})", self.scope_ids_sql());
        if self.active_until_dates.is_empty() {
            return membership;
        }
        let cut_offs = self
            .active_until_dates
            .iter()
            .map(|(account_id, date)| format!("('{account_id}'::uuid, '{date}'::date)"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "({membership} AND NOT EXISTS ( \
               SELECT 1 FROM (VALUES {cut_offs}) AS flow_cut_offs(account_id, active_until_date) \
               WHERE flow_cut_offs.account_id = {account_expression} \
                 AND {date_expression} > flow_cut_offs.active_until_date \
             ))"
        )
    }

    fn transfer_resolution_sql(&self) -> String {
        let same_day = if self.strict_leg_pairing {
            "flow_counterpart_entries.date = entries.date AND "
        } else {
            ""
        };
        format!(
            "CASE WHEN {same_day}{in_scope} AND {not_pending} THEN 'internal' ELSE {DIRECTION_SQL} END",
            in_scope = self.in_scope_sql("flow_counterpart_entries.account_id", "entries.date"),
            not_pending = not_pending_sql("flow_counterpart_transactions"),
        )
    }

    /// The labels a cash-settled trade (one whose amount is signed like its quantity) is internal
    /// under: Contribution and Withdrawal, and under strict pairing Transfer too.
    fn cash_settled_labels(&self) -> Vec<&'static str> {
        let mut labels = labels(LabelRule::External);
        if self.strict_leg_pairing {
            labels.push(TRANSFER_LABEL);
        }
        labels
    }

    /// True when the grouped join found a Transfer trade on the other side of the move. Under strict
    /// pairing it is the SQL twin of `strictly_paired_security_transfer`: the other side holds
    /// exactly one journal leg, in another account, and this entry's own side holds none but the
    /// entry itself (which it does when the entry is in scope on its date).
    fn security_transfer_counterpart_in_scope_sql(&self) -> String {
        if self.strict_leg_pairing {
            format!(
                "({opposite_legs} = 1 \
                  AND {opposite_account} <> entries.account_id \
                  AND COALESCE({own_legs}, 0) <= CASE WHEN {in_scope} THEN 1 ELSE 0 END)",
                opposite_legs = security_transfer_side_sql("legs", true),
                opposite_account = security_transfer_side_sql("account_id", true),
                own_legs = security_transfer_side_sql("legs", false),
                in_scope = self.in_scope_sql("entries.account_id", "entries.date"),
            )
        } else {
            "(flow_security_transfers.min_account_id <> entries.account_id \
              OR flow_security_transfers.max_account_id <> entries.account_id)"
                .to_string()
        }
    }

    /// The grouped join of security legs. Strict pairing reads both sides of a security's day, so its
    /// join is keyed on the quantity's magnitude and carries each side apart.
    fn security_transfers_join_sql(&self) -> String {
        if self.strict_leg_pairing {
            format!(
                "LEFT JOIN ({legs}) flow_security_transfers \
                   ON entries.entryable_type = 'Trade' \
                   AND flow_security_transfers.date = entries.date \
                   AND flow_security_transfers.security_id = trades.security_id \
                   AND flow_security_transfers.abs_qty = ABS(trades.qty)",
                legs = self.strict_security_transfer_legs_sql(),
            )
        } else {
            format!(
                "LEFT JOIN ({legs}) flow_security_transfers \
                   ON entries.entryable_type = 'Trade' \
                   AND flow_security_transfers.date = entries.date \
                   AND flow_security_transfers.security_id = trades.security_id \
                   AND flow_security_transfers.qty = -trades.qty",
                legs = self.security_transfer_legs_sql(),
            )
        }
    }

    /// Every live Transfer trade in the scope's accounts, grouped by date, security and quantity, with
    /// the lowest and highest account id among its legs. Grouped so the join cannot fan out.
    /// `uuid` has no MIN or MAX, so the ids are compared as text.
    fn security_transfer_legs_sql(&self) -> String {
        format!(
            "SELECT \
               counterpart_entries.date, \
               counterpart_trades.security_id, \
               counterpart_trades.qty, \
               MIN(counterpart_entries.account_id::text)::uuid AS min_account_id, \
               MAX(counterpart_entries.account_id::text)::uuid AS max_account_id \
             {from} \
             GROUP BY counterpart_entries.date, counterpart_trades.security_id, counterpart_trades.qty",
            from = self.security_transfer_legs_from_sql(),
        )
    }

    /// The strict form of the same groups: journal legs only (a cash-settled one is a purchase or a
    /// sale), keyed on the quantity's magnitude, with each side's leg count and, for a side of one
    /// leg, that leg's account.
    fn strict_security_transfer_legs_sql(&self) -> String {
        let sides = [("in", "> 0"), ("out", "< 0"), ("zero", "= 0")]
            .iter()
            .map(|(side, test)| {
                format!(
                    "COUNT(*) FILTER (WHERE counterpart_trades.qty {test}) AS {side}_legs, \
                     MIN(counterpart_entries.account_id::text) FILTER (WHERE counterpart_trades.qty {test})::uuid AS {side}_account_id"
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "SELECT \
               counterpart_entries.date, \
               counterpart_trades.security_id, \
               ABS(counterpart_trades.qty) AS abs_qty, \
               {sides} \
             {from} \
               AND counterpart_trades.qty * counterpart_entries.amount <= 0 \
             GROUP BY counterpart_entries.date, counterpart_trades.security_id, ABS(counterpart_trades.qty)",
            from = self.security_transfer_legs_from_sql(),
        )
    }

    /// A leg counts only inside the scope on its own date, and an excluded one only under
    /// `include_excluded`.
    fn security_transfer_legs_from_sql(&self) -> String {
        let live = if self.include_excluded {
            ""
        } else {
            "AND counterpart_entries.excluded = false "
        };
        format!(
            "FROM entries counterpart_entries \
             JOIN trades counterpart_trades \
               ON counterpart_trades.id = counterpart_entries.entryable_id \
               AND counterpart_entries.entryable_type = 'Trade' \
             WHERE {in_scope} \
               {live}\
               AND counterpart_trades.investment_activity_label = '{TRANSFER_LABEL}'",
            in_scope =
                self.in_scope_sql("counterpart_entries.account_id", "counterpart_entries.date"),
        )
    }

    async fn load(&self, db: &Db, entry_id: Uuid) -> sqlx::Result<Option<FlowEntry>> {
        let row: Option<EntryRow> = sqlx::query_as(
            "SELECT entries.id, entries.account_id, entries.date, entries.amount, entries.excluded, \
               entries.entryable_type, entries.entryable_id, \
               trades.qty AS trade_qty, trades.security_id AS trade_security_id, \
               trades.investment_activity_label AS trade_label, \
               transactions.kind AS transaction_kind, transactions.transfer_id AS transaction_transfer_id, \
               transactions.investment_activity_label AS transaction_label, \
               transactions.extra AS transaction_extra, \
               parent_transactions.investment_activity_label AS parent_label \
             FROM entries \
             LEFT JOIN trades ON entries.entryable_type = 'Trade' AND trades.id = entries.entryable_id \
             LEFT JOIN transactions ON entries.entryable_type = 'Transaction' AND transactions.id = entries.entryable_id \
             LEFT JOIN entries parent_entries \
               ON parent_entries.id = entries.parent_entry_id AND parent_entries.entryable_type = 'Transaction' \
             LEFT JOIN transactions parent_transactions ON parent_transactions.id = parent_entries.entryable_id \
             WHERE entries.id = $1",
        )
        .bind(entry_id)
        .fetch_optional(db)
        .await?;

        Ok(row.map(FlowEntry::from_row))
    }

    async fn classify_trade(
        &self,
        db: &Db,
        entry: &FlowEntry,
        qty: Decimal,
        security_id: Uuid,
        label: Option<&str>,
    ) -> sqlx::Result<Option<FlowClass>> {
        let cash_settled =
            (qty * entry.amount).is_sign_positive() && !(qty * entry.amount).is_zero();
        let class = match rule_for(label) {
            None => FlowClass::Internal,
            Some(LabelRule::Income) => FlowClass::Income,
            Some(LabelRule::Fee) => FlowClass::Fee,
            Some(LabelRule::Internal) => FlowClass::Internal,
            Some(LabelRule::External) if cash_settled => FlowClass::Internal,
            Some(LabelRule::External) => trade_direction(entry.amount, qty),
            Some(LabelRule::Transfer) => {
                if (self.strict_leg_pairing && cash_settled)
                    || self
                        .security_transfer_counterpart_in_scope(db, entry, security_id, qty)
                        .await?
                {
                    FlowClass::Internal
                } else {
                    trade_direction(entry.amount, qty)
                }
            }
        };
        Ok(Some(class))
    }

    async fn classify_transaction(
        &self,
        db: &Db,
        entry: &FlowEntry,
    ) -> sqlx::Result<Option<FlowClass>> {
        let Shape::Transaction {
            transaction_id,
            kind,
            transfer_id,
            label,
            parent_label,
            pending,
        } = &entry.shape
        else {
            return Ok(None);
        };
        if *pending {
            return Ok(None);
        }
        // The fee legs of a Transfer are plain standard transactions pointing back at it.
        if transfer_id.is_some() && kind == "standard" {
            return Ok(Some(FlowClass::Fee));
        }

        // A split child without a label of its own reads its parent's.
        let label = label.as_deref().or(parent_label.as_deref());
        let class = match rule_for(label) {
            None if TRANSFER_KINDS.contains(&kind.as_str()) => {
                self.transfer_resolution(db, entry, *transaction_id).await?
            }
            None => transaction_direction(entry.amount),
            Some(LabelRule::Income) => FlowClass::Income,
            Some(LabelRule::Fee) => FlowClass::Fee,
            Some(LabelRule::Internal) => FlowClass::Internal,
            // A label says where the borrower thinks the money went; a linked Transfer says where it
            // went. The link wins, and falls back to the direction when there is none.
            Some(LabelRule::External | LabelRule::Transfer) => {
                self.transfer_resolution(db, entry, *transaction_id).await?
            }
        };
        Ok(Some(class))
    }

    /// Internal only when the other leg's account is in scope on this entry's date, the leg has
    /// posted (a pending leg has not moved its balance), and under strict pairing it posted the
    /// same day. Otherwise the direction.
    async fn transfer_resolution(
        &self,
        db: &Db,
        entry: &FlowEntry,
        transaction_id: Uuid,
    ) -> sqlx::Result<FlowClass> {
        let counterpart = self.transfer_counterpart(db, entry, transaction_id).await?;
        match counterpart {
            Some((account, date))
                if self.in_scope_on(account, entry.date)
                    && (!self.strict_leg_pairing || date == entry.date) =>
            {
                Ok(FlowClass::Internal)
            }
            _ => Ok(transaction_direction(entry.amount)),
        }
    }

    /// The account and date of the other leg of the confirmed transfer for this transaction, or
    /// `None` without a link or while that leg is pending.
    async fn transfer_counterpart(
        &self,
        db: &Db,
        entry: &FlowEntry,
        transaction_id: Uuid,
    ) -> sqlx::Result<Option<(Uuid, NaiveDate)>> {
        let Some((inflow, outflow)) = self
            .confirmed_transfer_for(db, entry.amount, transaction_id)
            .await?
        else {
            return Ok(None);
        };
        let counterpart = if inflow == transaction_id {
            outflow
        } else {
            inflow
        };

        let leg: Option<(Uuid, NaiveDate, Option<Value>)> = sqlx::query_as(
            "SELECT entries.account_id, entries.date, transactions.extra FROM entries \
             JOIN transactions ON transactions.id = entries.entryable_id \
             WHERE entries.entryable_type = 'Transaction' AND entries.entryable_id = $1 LIMIT 1",
        )
        .bind(counterpart)
        .fetch_optional(db)
        .await?;
        Ok(leg.and_then(|(account, date, extra)| {
            (!pending_extra(extra.as_ref())).then_some((account, date))
        }))
    }

    /// The confirmed transfer on the side the amount's sign allows (the outflow while the amount is
    /// positive, else the inflow), else the confirmed one on the other side; of two on one side, the
    /// earliest by `created_at` and id.
    async fn confirmed_transfer_for(
        &self,
        db: &Db,
        amount: Decimal,
        transaction_id: Uuid,
    ) -> sqlx::Result<Option<(Uuid, Uuid)>> {
        let sides = if amount > Decimal::ZERO {
            ["outflow_transaction_id", "inflow_transaction_id"]
        } else {
            ["inflow_transaction_id", "outflow_transaction_id"]
        };

        for side in sides {
            let sql = format!(
                "SELECT inflow_transaction_id, outflow_transaction_id FROM transfers \
                 WHERE status = 'confirmed' AND {side} = $1 ORDER BY created_at, id LIMIT 1"
            );
            let transfer: Option<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(transaction_id)
                .fetch_optional(db)
                .await?;
            if transfer.is_some() {
                return Ok(transfer);
            }
        }
        Ok(None)
    }

    /// A security moved between accounts has no Transfer row. Its other leg is the opposite-quantity
    /// Transfer trade on the same security and date, in another account inside the scope on that
    /// date. Under strict pairing only journal legs count and the pairing has to be one to one.
    async fn security_transfer_counterpart_in_scope(
        &self,
        db: &Db,
        entry: &FlowEntry,
        security_id: Uuid,
        qty: Decimal,
    ) -> sqlx::Result<bool> {
        if self.strict_leg_pairing {
            let opposite: Vec<Uuid> = self
                .security_transfer_leg_accounts(db, entry, security_id, -qty, 2)
                .await?;
            let same_side = self
                .security_transfer_leg_accounts(db, entry, security_id, qty, 1)
                .await?;
            return Ok(opposite.len() == 1
                && opposite[0] != entry.account_id
                && same_side.is_empty());
        }
        let legs = self
            .security_transfer_leg_accounts(db, entry, security_id, -qty, i64::MAX)
            .await?;
        Ok(legs.iter().any(|account| *account != entry.account_id))
    }

    /// The accounts of the Transfer-labelled legs of `qty` on the entry's date and security, other
    /// than the entry itself, in accounts inside the scope that day.
    async fn security_transfer_leg_accounts(
        &self,
        db: &Db,
        entry: &FlowEntry,
        security_id: Uuid,
        qty: Decimal,
        limit: i64,
    ) -> sqlx::Result<Vec<Uuid>> {
        let accounts: Vec<Uuid> = self
            .scope_account_ids
            .iter()
            .copied()
            .filter(|account| self.in_scope_on(*account, entry.date))
            .collect();
        let strict = if self.strict_leg_pairing {
            "AND counterpart_trades.qty * counterpart_entries.amount <= 0 "
        } else {
            ""
        };
        let live = if self.include_excluded {
            ""
        } else {
            "AND counterpart_entries.excluded = false "
        };
        let sql = format!(
            "SELECT counterpart_entries.account_id FROM entries counterpart_entries \
             JOIN trades counterpart_trades \
               ON counterpart_trades.id = counterpart_entries.entryable_id \
               AND counterpart_entries.entryable_type = 'Trade' \
             WHERE counterpart_entries.account_id = ANY($1) \
               AND counterpart_entries.id <> $2 \
               AND counterpart_entries.date = $3 \
               {live}{strict}\
               AND counterpart_trades.security_id = $4 \
               AND counterpart_trades.qty = $5 \
               AND counterpart_trades.investment_activity_label = '{TRANSFER_LABEL}' \
             LIMIT $6"
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(accounts)
            .bind(entry.id)
            .bind(entry.date)
            .bind(security_id)
            .bind(qty)
            .bind(limit)
            .fetch_all(db)
            .await
    }
}

/// `LABEL_RULES[label]`: the rule, or `None` for no label, `Other`, or an unknown label.
fn rule_for(label: Option<&str>) -> Option<LabelRule> {
    let label = label?;
    LABEL_RULES
        .iter()
        .find(|(known, _)| *known == label)
        .and_then(|(_, rule)| *rule)
}

fn labels(rule: LabelRule) -> Vec<&'static str> {
    FlowClassifier::labels_for(rule)
}

/// A cash-only trade (quantity 0) has no quantity sign, so its direction comes from the amount.
fn trade_direction(amount: Decimal, qty: Decimal) -> FlowClass {
    if qty.is_zero() {
        transaction_direction(amount)
    } else if qty < Decimal::ZERO {
        FlowClass::ExternalOutflow
    } else {
        FlowClass::ExternalInflow
    }
}

/// Money in (a negative amount) is an inflow.
fn transaction_direction(amount: Decimal) -> FlowClass {
    if amount < Decimal::ZERO {
        FlowClass::ExternalInflow
    } else {
        FlowClass::ExternalOutflow
    }
}

/// `Transaction.pending?`: a provider's `pending` flag is present and not a false value.
fn pending_extra(extra: Option<&Value>) -> bool {
    let Some(Value::Object(providers)) = extra else {
        return false;
    };
    PENDING_PROVIDERS.iter().any(|provider| {
        matches!(
            providers.get(*provider),
            Some(Value::Object(data)) if data.get("pending").is_some_and(pending_flag)
        )
    })
}

/// ActiveModel's boolean cast, as the Ruby classifier reads a pending flag.
fn pending_flag(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_none_or(|n| n != 0.0),
        Value::String(text) => !PENDING_FALSE_STRINGS.contains(&text.as_str()),
        _ => true,
    }
}

const LABEL_SQL: &str = "COALESCE(trades.investment_activity_label, transactions.investment_activity_label, flow_parent_transactions.investment_activity_label)";

const DIRECTION_SQL: &str = "CASE \
  WHEN entries.entryable_type = 'Trade' AND trades.qty <> 0 THEN CASE WHEN trades.qty < 0 THEN 'external_outflow' ELSE 'external_inflow' END \
  WHEN entries.amount < 0 THEN 'external_inflow' \
  ELSE 'external_outflow' \
END";

/// One column of the strict group, from the entry's own side or the other.
fn security_transfer_side_sql(column: &str, opposite: bool) -> String {
    let (positive, negative) = if opposite {
        ("out", "in")
    } else {
        ("in", "out")
    };
    format!(
        "CASE WHEN trades.qty > 0 THEN flow_security_transfers.{positive}_{column} \
         WHEN trades.qty < 0 THEN flow_security_transfers.{negative}_{column} \
         ELSE flow_security_transfers.zero_{column} END"
    )
}
