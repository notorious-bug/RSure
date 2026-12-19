//! One row struct per in-scope table of Sure's schema, in column order of the dump.
//! Nullability follows the schema, not Rails validations: a nullable column is an `Option`.
//! Generated columns (`accounts.classification`) are readable and must never be written.

use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::enums::*;
use crate::encryption::{EncryptedEmail, EncryptedText};

/// Row of `families`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Family {
    pub id: Uuid,
    pub ai_prompt_overrides: serde_json::Value,
    pub assistant_type: String,
    pub auto_generate_transaction_names: bool,
    pub auto_match_transfers_disabled: bool,
    pub auto_sync_on_login: bool,
    pub bayes_settings: serde_json::Value,
    pub bills_feed_token: Option<String>,
    pub categories_locked: bool,
    pub categorization_confidence_threshold: Decimal,
    pub categorization_shadow_rate: Decimal,
    pub country: Option<String>,
    pub created_at: NaiveDateTime,
    pub currency: Option<String>,
    pub data_enrichment_enabled: Option<bool>,
    pub date_format: Option<String>,
    pub default_account_sharing: String,
    pub early_access: Option<bool>,
    pub enabled_currencies: Option<Vec<String>>,
    pub household_budget_enabled: bool,
    pub investment_contributions_as_spending: bool,
    pub last_sync_all_attempted_at: Option<NaiveDateTime>,
    pub latest_sync_activity_at: Option<NaiveDateTime>,
    pub latest_sync_completed_at: Option<NaiveDateTime>,
    pub locale: Option<String>,
    pub manual_reconciliation: bool,
    pub moniker: String,
    pub month_start_day: i32,
    pub name: Option<String>,
    pub personal_budgets: bool,
    pub recurring_transactions_disabled: bool,
    pub stripe_customer_id: Option<String>,
    pub timezone: Option<String>,
    pub updated_at: NaiveDateTime,
    pub vector_store_endpoint: Option<String>,
    pub vector_store_id: Option<String>,
}

/// Row of `users`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct User {
    pub id: Uuid,
    pub active: bool,
    pub ai_enabled: bool,
    pub created_at: NaiveDateTime,
    pub default_account_id: Option<Uuid>,
    pub default_account_order: Option<String>,
    pub default_period: String,
    pub email: Option<EncryptedEmail>,
    pub family_id: Uuid,
    pub first_name: Option<EncryptedText>,
    pub goals: Option<Vec<String>>,
    pub last_login_at: Option<NaiveDateTime>,
    pub last_name: Option<EncryptedText>,
    pub last_viewed_chat_id: Option<Uuid>,
    pub locale: Option<String>,
    pub onboarded_at: Option<NaiveDateTime>,
    pub otp_backup_codes: Option<Vec<String>>,
    pub otp_last_used_at: Option<NaiveDateTime>,
    pub otp_required: bool,
    pub otp_secret: Option<String>,
    pub password_digest: Option<String>,
    pub preferences: serde_json::Value,
    pub role: Role,
    pub rule_prompt_dismissed_at: Option<NaiveDateTime>,
    pub rule_prompts_disabled: Option<bool>,
    pub sessions_count: i32,
    pub set_onboarding_goals_at: Option<NaiveDateTime>,
    pub set_onboarding_preferences_at: Option<NaiveDateTime>,
    pub show_ai_sidebar: Option<bool>,
    pub show_sidebar: Option<bool>,
    pub theme: Option<String>,
    pub ui_layout: Option<UiLayout>,
    pub unconfirmed_email: Option<EncryptedEmail>,
    pub updated_at: NaiveDateTime,
    pub webauthn_id: Option<String>,
}

/// Row of `sessions`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub active_impersonator_session_id: Option<Uuid>,
    pub created_at: NaiveDateTime,
    pub data: Option<serde_json::Value>,
    pub ip_address: Option<String>,
    pub ip_address_digest: Option<String>,
    pub prev_transaction_page_params: Option<serde_json::Value>,
    pub subscribed_at: Option<NaiveDateTime>,
    pub updated_at: NaiveDateTime,
    pub user_agent: Option<EncryptedText>,
    pub user_id: Uuid,
}

/// Row of `settings`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Setting {
    pub id: i64,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub value: Option<String>,
    pub var: String,
}

/// Row of `syncs`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct SyncRecord {
    pub id: Uuid,
    pub cancel_requested_at: Option<NaiveDateTime>,
    pub completed_at: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
    pub failed_at: Option<NaiveDateTime>,
    pub full_resync_requested: bool,
    pub parent_id: Option<Uuid>,
    pub pending_at: Option<NaiveDateTime>,
    pub status: Option<SyncStatus>,
    pub sync_stats: Option<String>,
    pub syncable_id: Uuid,
    pub syncable_type: String,
    pub syncing_at: Option<NaiveDateTime>,
    pub updated_at: NaiveDateTime,
    pub window_end_date: Option<NaiveDate>,
    pub window_start_date: Option<NaiveDate>,
}

/// Row of `accounts`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Account {
    pub id: Uuid,
    pub account_providers_count: i32,
    pub accountable_id: Option<Uuid>,
    pub accountable_type: Option<String>,
    pub balance: Option<Decimal>,
    pub cash_balance: Option<Decimal>,
    pub classification: Option<Classification>,
    pub cost_basis_method: CostBasisMethod,
    pub created_at: NaiveDateTime,
    pub currency: Option<String>,
    pub disabled_at: Option<NaiveDateTime>,
    pub enable_category_matcher: bool,
    pub exclude_from_reports: bool,
    pub family_id: Uuid,
    pub import_id: Option<Uuid>,
    pub institution_domain: Option<String>,
    pub institution_name: Option<String>,
    pub locked_attributes: Option<serde_json::Value>,
    pub logo_selection: String,
    pub name: Option<String>,
    pub notes: Option<String>,
    pub owner_id: Option<Uuid>,
    pub plaid_account_id: Option<Uuid>,
    pub simplefin_account_id: Option<Uuid>,
    pub status: Option<AccountStatus>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `depositories`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Depository {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `credit_cards`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct CreditCard {
    pub id: Uuid,
    pub after_intro_apr: Option<Decimal>,
    pub annual_fee: Option<Decimal>,
    pub apr: Option<Decimal>,
    pub available_credit: Option<Decimal>,
    pub created_at: NaiveDateTime,
    pub credit_limit: Option<Decimal>,
    pub day_count_convention: String,
    pub due_day: Option<i32>,
    pub due_days_after_close: Option<i32>,
    pub expiration_date: Option<NaiveDate>,
    pub intro_apr_expires_on: Option<NaiveDate>,
    pub locked_attributes: Option<serde_json::Value>,
    pub minimum_payment: Option<Decimal>,
    pub minimum_payment_floor: Option<Decimal>,
    pub minimum_payment_percent: Option<Decimal>,
    pub statement_close_day: Option<i32>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `investments`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Investment {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `properties`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Property {
    pub id: Uuid,
    pub area_unit: Option<String>,
    pub area_value: Option<i32>,
    pub avm_external_id: Option<String>,
    pub avm_last_synced_on: Option<NaiveDate>,
    pub avm_provider: Option<String>,
    pub cost_tag_id: Option<Uuid>,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
    pub year_built: Option<i32>,
}

/// Row of `vehicles`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Vehicle {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub make: Option<String>,
    pub mileage_unit: Option<String>,
    pub mileage_value: Option<i32>,
    pub model: Option<String>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
    pub year: Option<i32>,
}

/// Row of `loans`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Loan {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub day_count_convention: String,
    pub down_payment: Option<Decimal>,
    pub initial_balance: Option<Decimal>,
    pub insurance_rate: Option<Decimal>,
    pub insurance_rate_type: Option<String>,
    pub interest_rate: Option<Decimal>,
    pub locked_attributes: Option<serde_json::Value>,
    pub principal_only_transfers: bool,
    pub rate_type: Option<String>,
    pub start_date: Option<NaiveDate>,
    pub subtype: Option<String>,
    pub term_months: Option<i32>,
    pub updated_at: NaiveDateTime,
    pub variable_rate_schedule: serde_json::Value,
}

/// Row of `other_assets`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct OtherAsset {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `other_liabilities`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct OtherLiability {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub locked_attributes: Option<serde_json::Value>,
    pub subtype: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `addresses`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Address {
    pub id: Uuid,
    pub addressable_id: Option<Uuid>,
    pub addressable_type: Option<String>,
    pub country: Option<String>,
    pub county: Option<String>,
    pub created_at: NaiveDateTime,
    pub line1: Option<String>,
    pub line2: Option<String>,
    pub locality: Option<String>,
    pub postal_code: Option<String>,
    pub region: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `balances`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Balance {
    pub id: Uuid,
    pub account_id: Uuid,
    pub balance: Decimal,
    pub cash_adjustments: Decimal,
    pub cash_balance: Option<Decimal>,
    pub cash_inflows: Decimal,
    pub cash_outflows: Decimal,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub date: NaiveDate,
    pub end_balance: Option<Decimal>,
    pub end_cash_balance: Option<Decimal>,
    pub end_non_cash_balance: Option<Decimal>,
    pub flows_factor: i32,
    pub net_market_flows: Decimal,
    pub non_cash_adjustments: Decimal,
    pub non_cash_inflows: Decimal,
    pub non_cash_outflows: Decimal,
    pub start_balance: Option<Decimal>,
    pub start_cash_balance: Decimal,
    pub start_non_cash_balance: Decimal,
    pub updated_at: NaiveDateTime,
}

/// Row of `entries`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Entry {
    pub id: Uuid,
    pub account_id: Uuid,
    pub amount: Decimal,
    pub created_at: NaiveDateTime,
    pub currency: Option<String>,
    pub date: Option<NaiveDate>,
    pub entryable_id: Option<Uuid>,
    pub entryable_type: Option<String>,
    pub excluded: bool,
    pub external_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub import_id: Option<Uuid>,
    pub import_locked: bool,
    pub locked_attributes: Option<serde_json::Value>,
    pub name: String,
    pub notes: Option<String>,
    pub parent_entry_id: Option<Uuid>,
    pub reconciled_status: ReconciledStatus,
    pub plaid_id: Option<String>,
    pub reconciled_at: Option<NaiveDateTime>,
    pub reconciled_by_import_id: Option<Uuid>,
    pub reconciled_by_statement_id: Option<Uuid>,
    pub source: Option<String>,
    pub updated_at: NaiveDateTime,
    pub user_modified: bool,
}

/// Row of `transactions`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Transaction {
    pub id: Uuid,
    pub category_id: Option<Uuid>,
    pub created_at: NaiveDateTime,
    pub external_id: Option<String>,
    pub extra: serde_json::Value,
    pub investment_activity_label: Option<String>,
    pub kind: TransactionKind,
    pub locked_attributes: Option<serde_json::Value>,
    pub merchant_id: Option<Uuid>,
    pub provider_entry_reference: Option<String>,
    pub transfer_id: Option<Uuid>,
    pub updated_at: NaiveDateTime,
}

/// Row of `valuations`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Valuation {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub kind: ValuationKind,
    pub locked_attributes: Option<serde_json::Value>,
    pub updated_at: NaiveDateTime,
}

/// Row of `trades`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Trade {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub currency: Option<String>,
    pub extra: serde_json::Value,
    pub fee: Decimal,
    pub investment_activity_label: Option<String>,
    pub locked_attributes: Option<serde_json::Value>,
    pub lot_source_entry_id: Option<Uuid>,
    pub price: Option<Decimal>,
    pub qty: Option<Decimal>,
    pub security_id: Uuid,
    pub updated_at: NaiveDateTime,
}

/// Row of `transfers`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Transfer {
    pub id: Uuid,
    pub amount: Decimal,
    pub created_at: NaiveDateTime,
    pub inflow_transaction_id: Uuid,
    pub notes: Option<String>,
    pub outflow_transaction_id: Uuid,
    pub status: TransferStatus,
    pub updated_at: NaiveDateTime,
}

/// Row of `rejected_transfers`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RejectedTransfer {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub inflow_transaction_id: Uuid,
    pub outflow_transaction_id: Uuid,
    pub updated_at: NaiveDateTime,
}

/// Row of `categories`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Category {
    pub id: Uuid,
    pub classification_unused: String,
    pub color: String,
    pub created_at: NaiveDateTime,
    pub family_id: Uuid,
    pub last_used_at: Option<NaiveDateTime>,
    pub lucide_icon: String,
    pub name: String,
    pub parent_id: Option<Uuid>,
    pub updated_at: NaiveDateTime,
}

/// Row of `tags`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Tag {
    pub id: Uuid,
    pub color: String,
    pub created_at: NaiveDateTime,
    pub family_id: Uuid,
    pub name: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `taggings`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Tagging {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub tag_id: Uuid,
    pub taggable_id: Option<Uuid>,
    pub taggable_type: Option<String>,
    pub updated_at: NaiveDateTime,
}

/// Row of `merchants`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Merchant {
    pub id: Uuid,
    pub color: Option<String>,
    pub created_at: NaiveDateTime,
    pub family_id: Option<Uuid>,
    pub logo_url: Option<String>,
    pub name: String,
    pub provider_merchant_id: Option<String>,
    pub source: Option<String>,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub merchant_type: MerchantType,
    pub updated_at: NaiveDateTime,
    pub website_url: Option<String>,
}

/// Row of `family_merchant_associations`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct FamilyMerchantAssociation {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub family_id: Uuid,
    pub merchant_id: Uuid,
    pub unlinked_at: Option<NaiveDateTime>,
    pub updated_at: NaiveDateTime,
}

/// Row of `budgets`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Budget {
    pub id: Uuid,
    pub budgeted_spending: Option<Decimal>,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub end_date: NaiveDate,
    pub expected_income: Option<Decimal>,
    pub family_id: Uuid,
    pub start_date: NaiveDate,
    pub updated_at: NaiveDateTime,
    pub user_id: Option<Uuid>,
}

/// Row of `budget_categories`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct BudgetCategory {
    pub id: Uuid,
    pub budget_id: Uuid,
    pub budgeted_spending: Decimal,
    pub category_id: Uuid,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub rolled_over_amount: Decimal,
    pub rollover_enabled: bool,
    pub updated_at: NaiveDateTime,
}

/// Row of `recurring_transactions`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurringTransaction {
    pub id: Uuid,
    pub account_id: Option<Uuid>,
    pub amount: Decimal,
    pub amount_strategy: AmountStrategy,
    pub amount_tolerance_pct: Decimal,
    pub anchor_date: Option<NaiveDate>,
    pub autopay: bool,
    pub bill_type: BillType,
    pub cancelled_on: Option<NaiveDate>,
    pub category_id: Option<Uuid>,
    pub created_at: NaiveDateTime,
    pub currency: String,
    /// The day a bill was declared active, by hand or any route that creates one already active. A
    /// confirmed detection keeps none: its past was observed.
    pub declared_on: Option<NaiveDate>,
    pub dedup_scope: String,
    pub destination_account_id: Option<Uuid>,
    pub end_after_count: Option<i32>,
    pub end_mode: EndMode,
    pub end_on: Option<NaiveDate>,
    pub expected_amount_avg: Option<Decimal>,
    pub expected_amount_max: Option<Decimal>,
    pub expected_amount_min: Option<Decimal>,
    pub expected_day_of_month: i32,
    pub family_id: Uuid,
    pub holiday_calendar: Option<String>,
    pub last_occurrence_date: NaiveDate,
    pub manual: bool,
    pub match_days_early: i32,
    pub match_days_late: i32,
    pub matcher_hints: serde_json::Value,
    pub merchant_id: Option<Uuid>,
    pub name: Option<String>,
    pub next_expected_date: NaiveDate,
    pub notes: Option<String>,
    pub notify_days_before: Option<i32>,
    pub occurrence_count: i32,
    pub overdue_grace_days: Option<i32>,
    pub payment_url: Option<String>,
    pub renews_on: Option<NaiveDate>,
    pub replaced_by_id: Option<Uuid>,
    pub status: RecurringStatus,
    pub trial_ends_on: Option<NaiveDate>,
    pub upcoming_window_days: Option<i32>,
    pub updated_at: NaiveDateTime,
    pub weekend_adjust: WeekendAdjust,
}

/// Row of `recurrence_rules`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurrenceRule {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub day_of_month: Option<i32>,
    pub frequency: Frequency,
    pub interval: i32,
    pub month_of_year: Option<i32>,
    pub position: i32,
    pub recurring_transaction_id: Uuid,
    pub updated_at: NaiveDateTime,
    pub weekday: Option<i32>,
    pub weekday_ordinal: Option<i32>,
}

/// Row of `recurring_occurrences`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurringOccurrence {
    pub id: Uuid,
    pub closed_at: Option<NaiveDateTime>,
    pub closed_source: Option<String>,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub due_on: NaiveDate,
    pub expected_amount: Option<Decimal>,
    pub family_id: Uuid,
    pub notes: Option<String>,
    pub original_due_on: NaiveDate,
    pub recurring_transaction_id: Uuid,
    pub snoozed_until: Option<NaiveDate>,
    pub status: OccurrenceStatus,
    pub updated_at: NaiveDateTime,
}

/// Row of `recurring_allocations`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurringAllocation {
    pub id: Uuid,
    pub allocated_amount: Decimal,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub entry_id: Option<Uuid>,
    pub match_confidence: Option<Decimal>,
    pub match_signals: serde_json::Value,
    pub paid_on: Option<NaiveDate>,
    pub recurring_occurrence_id: Uuid,
    pub source: AllocationSource,
    pub source_amount: Option<Decimal>,
    pub source_currency: Option<String>,
    pub state: AllocationState,
    pub updated_at: NaiveDateTime,
}

/// Row of `recurring_match_rejections`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurringMatchRejection {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub entry_id: Uuid,
    pub recurring_transaction_id: Uuid,
    pub updated_at: NaiveDateTime,
}

/// Row of `recurring_price_changes`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct RecurringPriceChange {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub effective_on: NaiveDate,
    pub entry_id: Option<Uuid>,
    pub new_amount: Decimal,
    pub previous_amount: Decimal,
    pub recurring_transaction_id: Uuid,
    pub source: PriceChangeSource,
    pub updated_at: NaiveDateTime,
}

/// Row of `securities`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Security {
    pub id: Uuid,
    pub asset_class: Option<String>,
    pub asset_sub_class: Option<String>,
    pub classification_locked: bool,
    pub classification_source: Option<String>,
    pub country_code: Option<String>,
    pub created_at: NaiveDateTime,
    pub exchange_acronym: Option<String>,
    pub exchange_mic: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub failed_fetch_at: Option<NaiveDateTime>,
    pub failed_fetch_count: i32,
    pub first_provider_price_on: Option<NaiveDate>,
    pub industry: Option<String>,
    pub kind: String,
    pub last_health_check_at: Option<NaiveDateTime>,
    pub logo_url: Option<String>,
    pub name: Option<String>,
    pub offline: bool,
    pub offline_reason: Option<String>,
    pub price_provider: Option<String>,
    pub region: Option<String>,
    pub sector: Option<String>,
    pub ticker: String,
    pub updated_at: NaiveDateTime,
    pub website_url: Option<String>,
}

/// Row of `security_prices`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct SecurityPrice {
    pub id: Uuid,
    pub carried_forward: bool,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub date: NaiveDate,
    pub price: Decimal,
    pub provisional: bool,
    pub security_id: Option<Uuid>,
    pub updated_at: NaiveDateTime,
}

/// Row of `security_splits`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct SecuritySplit {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub denominator: i32,
    pub ex_date: NaiveDate,
    pub numerator: i32,
    pub security_id: Uuid,
    pub source: String,
    pub updated_at: NaiveDateTime,
}

/// Row of `holdings`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct Holding {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_provider_id: Option<Uuid>,
    pub amount: Decimal,
    pub cost_basis: Option<Decimal>,
    pub cost_basis_carried: bool,
    pub cost_basis_locked: bool,
    pub cost_basis_locked_at: Option<NaiveDateTime>,
    pub cost_basis_locked_qty: Option<Decimal>,
    pub cost_basis_locked_unit_cost: Option<Decimal>,
    pub cost_basis_source: Option<String>,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub date: NaiveDate,
    pub external_id: Option<String>,
    pub price: Decimal,
    pub price_at_parity: bool,
    pub provider_security_id: Option<Uuid>,
    pub qty: Decimal,
    pub security_id: Uuid,
    pub security_locked: bool,
    pub updated_at: NaiveDateTime,
}

/// Row of `holding_lots`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct HoldingLot {
    pub id: Uuid,
    pub account_id: Uuid,
    pub acquired_on: Option<NaiveDate>,
    pub clamped: bool,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub manual_total_cost: Option<Decimal>,
    pub origin_security_id: Option<Uuid>,
    pub qty: Decimal,
    pub security_id: Uuid,
    pub source_entry_id: Option<Uuid>,
    pub unit_cost: Option<Decimal>,
    pub updated_at: NaiveDateTime,
}

/// Row of `holding_lot_disposals`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct HoldingLotDisposal {
    pub id: Uuid,
    pub account_id: Uuid,
    pub created_at: NaiveDateTime,
    pub currency: String,
    pub lot_source_entry_id: Option<Uuid>,
    pub qty: Decimal,
    pub sale_entry_id: Uuid,
    pub unit_cost: Option<Decimal>,
    pub updated_at: NaiveDateTime,
}

/// Row of `exchange_rates`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct ExchangeRate {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub date: NaiveDate,
    pub from_currency: String,
    pub rate: Decimal,
    pub to_currency: String,
    pub updated_at: NaiveDateTime,
}

/// Row of `exchange_rate_pairs`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, Serialize, Deserialize)]
pub struct ExchangeRatePair {
    pub id: Uuid,
    pub created_at: NaiveDateTime,
    pub first_provider_rate_on: Option<NaiveDate>,
    pub from_currency: String,
    pub provider_name: Option<String>,
    pub quoted_directly: bool,
    pub to_currency: String,
    pub updated_at: NaiveDateTime,
}
