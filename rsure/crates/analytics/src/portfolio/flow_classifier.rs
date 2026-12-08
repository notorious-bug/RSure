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

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::db::Db;
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

use crate::scope::{PENDING_PROVIDERS, pending_sql};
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

#[derive(Debug, Clone)]
pub struct FlowClassifier {
    scope_account_ids: Vec<Uuid>,
}

/// The `entries` row and the trade or transaction it points at, as the Ruby classifier reads them.
#[derive(sqlx::FromRow)]
struct EntryRow {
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
}

/// The parts of an entry the decision reads.
struct FlowEntry {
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
                pending: pending_extra(row.transaction_extra.as_ref()),
            },
            _ => Shape::Other,
        };
        Self {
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
        }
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
        if entry.excluded {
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
             LEFT JOIN transfers flow_other_transfers \
               ON entries.entryable_type = 'Transaction' \
               AND flow_sign_transfers.id IS NULL \
               AND flow_other_transfers.status = 'confirmed' \
               AND (flow_other_transfers.inflow_transaction_id = transactions.id OR flow_other_transfers.outflow_transaction_id = transactions.id) \
               AND CASE WHEN entries.amount > 0 THEN flow_other_transfers.inflow_transaction_id ELSE flow_other_transfers.outflow_transaction_id END = transactions.id \
             CROSS JOIN LATERAL ( \
               SELECT \
                 COALESCE(flow_sign_transfers.inflow_transaction_id, flow_other_transfers.inflow_transaction_id) AS inflow_transaction_id, \
                 COALESCE(flow_sign_transfers.outflow_transaction_id, flow_other_transfers.outflow_transaction_id) AS outflow_transaction_id \
             ) flow_transfers \
             LEFT JOIN entries flow_counterpart_entries \
               ON flow_counterpart_entries.entryable_type = 'Transaction' \
               AND flow_counterpart_entries.account_id = ANY({scope}) \
               AND flow_counterpart_entries.entryable_id = CASE \
                 WHEN flow_transfers.inflow_transaction_id = transactions.id THEN flow_transfers.outflow_transaction_id \
                 ELSE flow_transfers.inflow_transaction_id \
               END \
             LEFT JOIN ({legs}) flow_security_transfers \
               ON entries.entryable_type = 'Trade' \
               AND flow_security_transfers.date = entries.date \
               AND flow_security_transfers.security_id = trades.security_id \
               AND flow_security_transfers.qty = -trades.qty",
            scope = self.scope_ids_sql(),
            legs = self.security_transfer_legs_sql(),
        )
    }

    /// A CASE expression yielding the class name as text, or NULL, for the rows the joins above
    /// produce. Every literal in it comes from the constants in this module, and the scope ids are
    /// written as typed literals.
    pub fn sql_case(&self) -> String {
        format!(
            "CASE \
               WHEN entries.excluded THEN NULL \
               WHEN entries.entryable_type NOT IN ('Trade', 'Transaction') THEN NULL \
               WHEN entries.entryable_type = 'Transaction' AND {pending} THEN NULL \
               WHEN transactions.transfer_id IS NOT NULL AND transactions.kind = 'standard' THEN 'fee' \
               WHEN {label} IN ({income}) THEN 'income' \
               WHEN {label} IN ({fee}) THEN 'fee' \
               WHEN {label} IN ({internal}) THEN 'internal' \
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
            transfer_label = TRANSFER_LABEL,
            transfer_kinds = text_list(&TRANSFER_KINDS),
            transfer_resolution = self.transfer_resolution_sql(),
            security_counterpart = SECURITY_COUNTERPART_SQL,
            direction = DIRECTION_SQL,
        )
    }

    fn scope_ids_sql(&self) -> String {
        format!("ARRAY[{}]::uuid[]", uuid_list(&self.scope_account_ids))
    }

    fn transfer_resolution_sql(&self) -> String {
        format!(
            "CASE WHEN flow_counterpart_entries.account_id = ANY({}) THEN 'internal' ELSE {DIRECTION_SQL} END",
            self.scope_ids_sql()
        )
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
             FROM entries counterpart_entries \
             JOIN trades counterpart_trades \
               ON counterpart_trades.id = counterpart_entries.entryable_id \
               AND counterpart_entries.entryable_type = 'Trade' \
             WHERE counterpart_entries.account_id = ANY({scope}) \
               AND counterpart_entries.excluded = false \
               AND counterpart_trades.investment_activity_label = '{TRANSFER_LABEL}' \
             GROUP BY counterpart_entries.date, counterpart_trades.security_id, counterpart_trades.qty",
            scope = self.scope_ids_sql(),
        )
    }

    async fn load(&self, db: &Db, entry_id: Uuid) -> sqlx::Result<Option<FlowEntry>> {
        let row: Option<EntryRow> = sqlx::query_as(
            "SELECT entries.account_id, entries.date, entries.amount, entries.excluded, \
               entries.entryable_type, entries.entryable_id, \
               trades.qty AS trade_qty, trades.security_id AS trade_security_id, \
               trades.investment_activity_label AS trade_label, \
               transactions.kind AS transaction_kind, transactions.transfer_id AS transaction_transfer_id, \
               transactions.investment_activity_label AS transaction_label, \
               transactions.extra AS transaction_extra \
             FROM entries \
             LEFT JOIN trades ON entries.entryable_type = 'Trade' AND trades.id = entries.entryable_id \
             LEFT JOIN transactions ON entries.entryable_type = 'Transaction' AND transactions.id = entries.entryable_id \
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
        let class = match rule_for(label) {
            None => FlowClass::Internal,
            Some(LabelRule::Income) => FlowClass::Income,
            Some(LabelRule::Fee) => FlowClass::Fee,
            Some(LabelRule::Internal) => FlowClass::Internal,
            Some(LabelRule::External) => trade_direction(qty),
            Some(LabelRule::Transfer) => {
                if self
                    .security_transfer_counterpart_in_scope(db, entry, security_id, qty)
                    .await?
                {
                    FlowClass::Internal
                } else {
                    trade_direction(qty)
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

        let class = match rule_for(label.as_deref()) {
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

    /// Internal when the counterpart leg of a confirmed transfer is in scope, else the direction.
    async fn transfer_resolution(
        &self,
        db: &Db,
        entry: &FlowEntry,
        transaction_id: Uuid,
    ) -> sqlx::Result<FlowClass> {
        let counterpart = self
            .transfer_counterpart_account(db, entry, transaction_id)
            .await?;
        match counterpart {
            Some(account) if self.scope_account_ids.contains(&account) => Ok(FlowClass::Internal),
            _ => Ok(transaction_direction(entry.amount)),
        }
    }

    /// The account of the other leg of the confirmed transfer for this transaction.
    async fn transfer_counterpart_account(
        &self,
        db: &Db,
        entry: &FlowEntry,
        transaction_id: Uuid,
    ) -> sqlx::Result<Option<Uuid>> {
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

        sqlx::query_scalar(
            "SELECT account_id FROM entries \
             WHERE entryable_type = 'Transaction' AND entryable_id = $1 LIMIT 1",
        )
        .bind(counterpart)
        .fetch_optional(db)
        .await
    }

    /// The confirmed transfer on the side the amount's sign allows (the outflow while the amount is
    /// positive, else the inflow), else the confirmed one on the other side.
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
                 WHERE status = 'confirmed' AND {side} = $1 LIMIT 1"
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
    /// Transfer trade on the same security and date, in another scope account.
    async fn security_transfer_counterpart_in_scope(
        &self,
        db: &Db,
        entry: &FlowEntry,
        security_id: Uuid,
        qty: Decimal,
    ) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM entries counterpart_entries \
               JOIN trades counterpart_trades \
                 ON counterpart_trades.id = counterpart_entries.entryable_id \
                 AND counterpart_entries.entryable_type = 'Trade' \
               WHERE counterpart_entries.account_id = ANY($1) \
                 AND counterpart_entries.account_id <> $2 \
                 AND counterpart_entries.date = $3 \
                 AND counterpart_entries.excluded = false \
                 AND counterpart_trades.security_id = $4 \
                 AND counterpart_trades.qty = $5 \
                 AND counterpart_trades.investment_activity_label = 'Transfer' \
             )",
        )
        .bind(self.scope_account_ids.clone())
        .bind(entry.account_id)
        .bind(entry.date)
        .bind(security_id)
        .bind(-qty)
        .fetch_one(db)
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

fn trade_direction(qty: Decimal) -> FlowClass {
    if qty < Decimal::ZERO {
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

const LABEL_SQL: &str =
    "COALESCE(trades.investment_activity_label, transactions.investment_activity_label)";

const DIRECTION_SQL: &str = "CASE \
  WHEN entries.entryable_type = 'Trade' THEN CASE WHEN trades.qty < 0 THEN 'external_outflow' ELSE 'external_inflow' END \
  WHEN entries.amount < 0 THEN 'external_inflow' \
  ELSE 'external_outflow' \
END";

/// True when the scope holds a Transfer leg of the opposite quantity on the same date and security
/// in another account. The grouped join in `security_transfer_legs_sql` answers the same question.
const SECURITY_COUNTERPART_SQL: &str = "(flow_security_transfers.min_account_id <> entries.account_id \
  OR flow_security_transfers.max_account_id <> entries.account_id)";
