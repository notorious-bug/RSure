//! The add and edit dialogs of `RecurringTransactionsController`: `new` (with the picker and the
//! detected candidates), `create`, `edit` and `update`. Each renders into the shared modal frame, or
//! as a full page on a direct visit (`dialog_layout`).

use std::collections::{HashMap, HashSet};

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{Datelike, NaiveDate};
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::{BillType, EndMode, Family, RecurringTransaction, WeekendAdjust};
use rust_decimal::Decimal;
use uuid::Uuid;

use super::controller::{clock_for, ensure_recurring_enabled, internal, not_found, owned_series};
use super::form::{self, CoveringSeries, FormBill, FormContext};
use super::http::{
    Fields, accepts_turbo_stream, dialog, field, present, referer_path, turbo_stream_redirect,
    uuid_of,
};
use super::service;
use super::views;
use crate::engine::declared_bill::{self, BillAttrs, BillError};
use crate::engine::frequency_preset::{self, ApplyEnv, Cadence, PresetInput};
use crate::engine::occurrence_generator::Clock;
use crate::engine::recurrence_rule::{RecurrenceRule, RuleError};
use crate::engine::schedule::{Schedule, ScheduleSpec};
use crate::engine::series;
use crate::engine::series_create::{self, SeriesError};
use kernel::db::{self, Db};
use ui::html::Html;
use ui::i18n::{t, t_with};

const BILLS_PATH: &str = "/bills";
const RECURRING_PATH: &str = "/recurring_transactions";

/// What the dialog shows when the user asked for the picker (`picker` param).
const PICKER_SHOWN: usize = 20;

/// `family.currency`, which defaults to USD like Sure's column.
fn family_currency(family: &Family) -> String {
    family.currency.clone().unwrap_or_else(|| "USD".to_string())
}

fn is_income_param(params: &HashMap<String, String>) -> bool {
    params
        .get("income")
        .is_some_and(|value| !value.trim().is_empty())
}

/// `GET /recurring_transactions/new`: the add dialog, the picker, or the dialog prefilled from a
/// transaction (`entry_id`).
pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let income = is_income_param(&params);
    let family = &current.family;
    let family_id = family.id;
    let db = &state.db;
    let clock = clock_for(&current);

    if params.get("picker").is_some_and(|value| !value.is_empty()) {
        let query = params
            .get("q")
            .map(|q| q.trim().to_string())
            .unwrap_or_default();
        let entries = service::picker_entries(db, family_id, income, &query)
            .await
            .map_err(internal)?;
        let picker = views::PickerView {
            income,
            query,
            capped: entries.len() == PICKER_SHOWN,
            entries,
        };
        let body = views::pick_entry(&picker);
        let title = t(if income {
            "recurring_transactions.pick_entry.income_title"
        } else {
            "recurring_transactions.pick_entry.title"
        });
        return Ok(dialog(
            &state,
            &current,
            jar,
            "/recurring_transactions/new",
            &title,
            form::dialog(&title, body),
            StatusCode::OK,
        )
        .await);
    }

    let mut bill = FormBill {
        is_income: income,
        bill_type: "bill".to_string(),
        frequency_preset: if income { "biweekly" } else { "monthly" }.to_string(),
        first_due_on: Some(clock.today),
        currency: family_currency(family),
        ..FormBill::default()
    };
    bill.is_income = income;

    let mut covering = None;
    let mut source_entry_id = None;
    let mut candidates = Vec::new();
    let entry = match uuid_of(params.get("entry_id").map(String::as_str)) {
        Some(id) => service::family_entry(db, family_id, id)
            .await
            .map_err(internal)?,
        None => None,
    };
    if let Some(entry) = entry {
        prefill_from_entry(&mut bill, &entry, clock);
        covering = covering_for(db, family_id, entry.id).await?;
        source_entry_id = Some(entry.id);
    } else {
        candidates = service::declare_candidates(db, family_id, clock, income)
            .await
            .map_err(internal)?;
    }
    // An inflow prefill pre-selects income, so the dialog reads as income too.
    let income = bill.is_income;

    let accounts = service::visible_accounts(db, family_id)
        .await
        .map_err(internal)?;
    let categories = service::category_options(db, family_id)
        .await
        .map_err(internal)?;
    let ctx = FormContext {
        bill: &bill,
        accounts: &accounts,
        categories: &categories,
        categories_locked: family.categories_locked,
        family_currency: &family_currency(family),
        sibling_count: 0,
        source_entry_id,
        allow_duplicate: false,
        form_frame: None,
    };
    let body = new_body(
        &ctx,
        &candidates,
        covering.as_ref(),
        params.get("entry_id"),
        income,
    );
    let title = t(if income {
        "recurring_transactions.new.income_title"
    } else {
        "recurring_transactions.new.title"
    });
    Ok(dialog(
        &state,
        &current,
        jar,
        RECURRING_PATH,
        &title,
        form::dialog(&title, body),
        StatusCode::OK,
    )
    .await)
}

/// The body of the add dialog: the detected starting points, the picker links, and the covered
/// warning or the form.
fn new_body(
    ctx: &FormContext<'_>,
    candidates: &[service::Candidate],
    covering: Option<&CoveringSeries>,
    entry_param: Option<&String>,
    income: bool,
) -> Html {
    let mut body = String::new();
    if !candidates.is_empty() {
        body.push_str(&views::candidate_strip(candidates, income));
    }
    body.push_str(&views::picker_links(entry_param.is_some(), income).0);
    match covering {
        Some(series) => body.push_str(&form::covered_warning(series, ctx).0),
        None => body.push_str(&form::form(ctx).0),
    }
    Html(body)
}

/// `covered_series_for`: the series that already covers the entry, when the family owns one.
async fn covering_for(
    db: &Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> Result<Option<CoveringSeries>, AppError> {
    let row = service::covering_series(db, family_id, entry_id)
        .await
        .map_err(|error| AppError(anyhow::Error::new(error)))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let merchant = match row.merchant_id {
        Some(merchant_id) => service::merchant_names(db, family_id)
            .await
            .map_err(|error| AppError(anyhow::Error::new(error)))?
            .remove(&merchant_id),
        None => None,
    };
    Ok(Some(CoveringSeries {
        id: row.id,
        display_name: series::display_name(&row, merchant.as_deref())
            .unwrap_or_default()
            .to_string(),
        status: row.status,
        income: row.amount < Decimal::ZERO,
    }))
}

/// `prefill_recurring_from_entry`: name, amount, currency, account and the first due date come
/// from the transaction the dialog started from.
fn prefill_from_entry(bill: &mut FormBill, entry: &series_create::EntryRow, clock: Clock) {
    bill.name = entry
        .merchant_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| entry.name.clone());
    bill.amount = Some(entry.amount.abs());
    bill.currency = entry
        .currency
        .clone()
        .unwrap_or_else(|| bill.currency.clone());
    bill.account_id = Some(entry.account_id);
    if entry.amount < Decimal::ZERO {
        bill.is_income = true;
    } else {
        bill.category_id = entry.category_id;
    }
    if let Some(date) = entry.date {
        bill.first_due_on = Schedule::new(ScheduleSpec {
            expected_day_of_month: Some(date.day() as i32),
            rules: Vec::new(),
            anchor_date: None,
            weekend_adjust: WeekendAdjust::None,
            end_mode: EndMode::Never,
            end_on: None,
            end_after_count: None,
        })
        .ok()
        .and_then(|schedule| schedule.next_occurrence_from_today(clock.today).ok())
        .flatten()
        .or(Some(clock.today));
    }
}

/// The inputs of the create form, as `BillAttrs`.
fn bill_attrs(fields: &Fields) -> BillAttrs {
    let text = |name: &str| present(field(fields, name)).map(str::to_string);
    BillAttrs {
        name: text("recurring_transaction[name]"),
        amount: text("recurring_transaction[amount]"),
        account_id: text("recurring_transaction[account_id]"),
        category_id: text("recurring_transaction[category_id]"),
        currency: text("recurring_transaction[currency]"),
        first_due_on: text("recurring_transaction[first_due_on]"),
        is_income: text("recurring_transaction[is_income]"),
        autopay: text("recurring_transaction[autopay]"),
        payment_url: text("recurring_transaction[payment_url]"),
        notes: text("recurring_transaction[notes]"),
        bank_reference: text("recurring_transaction[bank_reference]"),
        reference_only: text("recurring_transaction[reference_only]"),
        frequency_preset: text("recurring_transaction[frequency_preset]"),
        frequency_interval: text("recurring_transaction[frequency_interval]"),
        frequency_interval_unit: text("recurring_transaction[frequency_interval_unit]"),
    }
}

/// The message for one refusal of the bill builder, as the form shows it.
fn bill_error_message(error: &BillError) -> String {
    match error.translation_key() {
        Some(key) => t(key),
        None => error.to_string(),
    }
}

/// `POST /recurring_transactions`: creates a declared bill or income. A bill that a transaction
/// already covers is refused, unless the user chose a separate bill (`allow_duplicate=1`).
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let family = &current.family;
    let family_id = family.id;
    let db = &state.db;
    let clock = clock_for(&current);
    let income = present(field(&fields, "recurring_transaction[is_income]")).is_some();

    let mut bill = declared_bill::build(db, family, &bill_attrs(&fields), clock)
        .await
        .map_err(internal)?;
    // A category must belong to the family. A malformed id is left to the bill builder, and a
    // paycheck never takes one.
    let mut category_errors: Vec<String> = Vec::new();
    let owned =
        match uuid_of(field(&fields, "recurring_transaction[category_id]")).filter(|_| !income) {
            Some(category) => service::category_owned(db, family_id, category)
                .await
                .map_err(internal)?,
            None => true,
        };
    if !owned {
        category_errors.push(t("recurring_transactions.create.category_invalid"));
    }
    let entry_id = uuid_of(field(&fields, "entry_id"));
    let separate_bill = field(&fields, "allow_duplicate") == Some("1");
    let source_entry = match entry_id {
        Some(id) => service::family_entry(db, family_id, id)
            .await
            .map_err(internal)?,
        None => None,
    };

    let mut covering = None;
    let mut saved = false;
    if let (Some(entry), false) = (&source_entry, separate_bill) {
        // The check and the save hold the entry lock the allocator takes, so a second submission or
        // an allocation of this transaction cannot slip in between them.
        let mut tx = db.begin().await.map_err(internal)?;
        if let Some(row) = service::entry_row(db, entry.id).await.map_err(internal)? {
            db::advisory_xact_lock_ints(
                &mut tx,
                kernel::db::lock_namespace::RECURRING_ENTRY,
                crate::engine::allocator::entry_lock_id(&row),
            )
            .await
            .map_err(internal)?;
        }
        covering = covering_for(db, family_id, entry.id).await?;
        if covering.is_none() && bill.is_valid() && category_errors.is_empty() {
            saved = match declared_bill::save_under(db, tx, &mut bill, clock).await {
                Ok(saved) => saved,
                Err(declared_bill::SaveError::Sql(error)) => return Err(internal(error)),
                Err(declared_bill::SaveError::Generate(error)) => return Err(internal(error)),
            };
        }
    } else if bill.is_valid() && category_errors.is_empty() {
        saved = save_bill(db, &mut bill, clock).await?;
    }

    if saved {
        let message = t(if income {
            "recurring_transactions.create.success_income"
        } else {
            "recurring_transactions.create.success"
        });
        let flash = Flash::notice(message);
        let jar = kernel::auth::flash::set(jar, &flash);
        if accepts_turbo_stream(&headers) {
            return Ok((jar, turbo_stream_redirect(BILLS_PATH)).into_response());
        }
        return Ok((jar, super::http::redirect(BILLS_PATH)).into_response());
    }

    // The dialog again, with what went wrong. A covered transaction shows its warning first.
    let mut errors: Vec<String> = category_errors;
    errors.extend(bill.errors.iter().map(bill_error_message));
    if covering.is_some() {
        errors.push(t("recurring_transactions.create.already_exists"));
    }
    let mut form_bill = form_bill_from_attrs(&bill_attrs(&fields), &bill.row, income);
    form_bill.errors = errors;
    let accounts = service::visible_accounts(db, family_id)
        .await
        .map_err(internal)?;
    let categories = service::category_options(db, family_id)
        .await
        .map_err(internal)?;
    let ctx = FormContext {
        bill: &form_bill,
        accounts: &accounts,
        categories: &categories,
        categories_locked: family.categories_locked,
        family_currency: &family_currency(family),
        sibling_count: 0,
        source_entry_id: entry_id,
        allow_duplicate: separate_bill,
        form_frame: None,
    };
    let body = match covering.as_ref() {
        Some(series) if !separate_bill => form::covered_warning(series, &ctx),
        _ => form::form(&ctx),
    };
    let title = t(if income {
        "recurring_transactions.new.income_title"
    } else {
        "recurring_transactions.new.title"
    });
    Ok(dialog(
        &state,
        &current,
        jar,
        RECURRING_PATH,
        &title,
        form::dialog(&title, body),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await)
}

/// `DeclaredBill.save`, mapped to the controller's outcome: `false` when a duplicate was refused.
async fn save_bill(
    db: &Db,
    bill: &mut declared_bill::DeclaredBill,
    clock: Clock,
) -> Result<bool, AppError> {
    match declared_bill::save(db, bill, clock).await {
        Ok(saved) => Ok(saved),
        Err(declared_bill::SaveError::Sql(error)) => Err(internal(error)),
        Err(declared_bill::SaveError::Generate(error)) => Err(internal(error)),
    }
}

/// The form as the failed submit left it, so the dialog keeps what the user typed.
fn form_bill_from_attrs(attrs: &BillAttrs, row: &RecurringTransaction, income: bool) -> FormBill {
    FormBill {
        is_income: income,
        bill_type: if income { "income" } else { "bill" }.to_string(),
        name: attrs.name.clone().unwrap_or_default(),
        amount: attrs
            .amount
            .as_deref()
            .and_then(|text| text.parse::<Decimal>().ok()),
        currency: attrs
            .currency
            .clone()
            .unwrap_or_else(|| row.currency.clone()),
        account_id: uuid_of(attrs.account_id.as_deref()),
        category_id: uuid_of(attrs.category_id.as_deref()),
        first_due_on: attrs
            .first_due_on
            .as_deref()
            .and_then(|text| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()),
        frequency_preset: attrs
            .frequency_preset
            .clone()
            .unwrap_or_else(|| "monthly".to_string()),
        frequency_interval: attrs
            .frequency_interval
            .as_deref()
            .and_then(|text| text.parse().ok()),
        frequency_interval_unit: attrs.frequency_interval_unit.clone().unwrap_or_default(),
        payment_url: attrs.payment_url.clone().unwrap_or_default(),
        bank_reference: attrs.bank_reference.clone().unwrap_or_default(),
        notes: attrs.notes.clone().unwrap_or_default(),
        ..FormBill::default()
    }
}

/// `GET /recurring_transactions/:id/edit`: the edit dialog, with the frequency picker showing the
/// series' current cadence.
pub async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let Some(row) = owned_series(&state.db, current.family.id, id).await? else {
        return Ok(not_found());
    };
    let bill = edit_form_bill(&state, &current, &row).await?;
    let siblings = sibling_count(&state.db, current.family.id, &row).await?;
    let accounts = service::visible_accounts(&state.db, current.family.id)
        .await
        .map_err(internal)?;
    let categories = service::category_options(&state.db, current.family.id)
        .await
        .map_err(internal)?;
    let ctx = FormContext {
        bill: &bill,
        accounts: &accounts,
        categories: &categories,
        categories_locked: current.family.categories_locked,
        family_currency: &family_currency(&current.family),
        sibling_count: siblings,
        source_entry_id: None,
        allow_duplicate: false,
        form_frame: None,
    };
    let title = t_with(
        if row.bill_type == BillType::Income {
            "recurring_transactions.edit.income_title"
        } else {
            "recurring_transactions.edit.title"
        },
        &[("name", &bill.name)],
    );
    Ok(dialog(
        &state,
        &current,
        jar,
        RECURRING_PATH,
        &title,
        form::dialog(&title, form::form(&ctx)),
        StatusCode::OK,
    )
    .await)
}

/// `assign_frequency_form_state` and the editable fields, as the edit form reads them.
async fn edit_form_bill(
    state: &AppState,
    current: &CurrentUser,
    row: &RecurringTransaction,
) -> Result<FormBill, AppError> {
    let rules =
        series_create::load_rules(&mut *state.db.acquire().await.map_err(internal)?, row.id)
            .await
            .map_err(internal)?;
    let detection = frequency_preset::detect(&Cadence::from_row(row, &rules));
    let merchant = match row.merchant_id {
        Some(id) => service::merchant_names(&state.db, current.family.id)
            .await
            .map_err(internal)?
            .get(&id)
            .cloned(),
        None => None,
    };
    let display = series::display_name(row, merchant.as_deref())
        .unwrap_or_default()
        .to_string();
    Ok(FormBill {
        id: Some(row.id),
        is_income: row.bill_type == BillType::Income,
        bill_type: row.bill_type.as_str().to_string(),
        name: display,
        amount: Some(row.amount.abs()),
        currency: row.currency.clone(),
        account_id: row.account_id,
        category_id: row.category_id,
        first_due_on: None,
        frequency_preset: detection.key.as_str().to_string(),
        frequency_interval: detection.interval,
        frequency_interval_unit: detection
            .interval_unit
            .map(|unit| unit.as_str().to_string())
            .unwrap_or_else(|| "monthly".to_string()),
        frequency_day_of_month: detection.day_of_month,
        frequency_second_day_of_month: detection.second_day_of_month,
        frequency_weekday: detection.weekday,
        frequency_month_of_year: detection.month_of_year,
        frequency_once_on: Some(detection.once_on.unwrap_or(row.next_expected_date)),
        end_after_count: row.end_after_count,
        renews_on: row.renews_on,
        trial_ends_on: row.trial_ends_on,
        cancelled_on: row.cancelled_on,
        payment_url: row.payment_url.clone().unwrap_or_default(),
        bank_reference: series::bank_reference(row).unwrap_or_default().to_string(),
        reference_only: series::reference_only_stored(row),
        autopay: row.autopay,
        notes: row.notes.clone().unwrap_or_default(),
        errors: Vec::new(),
    })
}

/// `sibling_scope.count`: the other bills of the same merchant (or the same name, when there is
/// no merchant), the ones `apply_to_siblings` copies a payment link to.
async fn sibling_count(
    db: &Db,
    family_id: Uuid,
    row: &RecurringTransaction,
) -> Result<i64, AppError> {
    let scope = sibling_scope(db, family_id, row).await.map_err(internal)?;
    Ok(scope.len() as i64)
}

/// The sibling rows of `row`: same merchant, or same name without a merchant.
async fn sibling_scope(
    db: &Db,
    family_id: Uuid,
    row: &RecurringTransaction,
) -> sqlx::Result<Vec<Uuid>> {
    if let Some(merchant) = row.merchant_id {
        return sqlx::query_scalar(
            "SELECT id FROM recurring_transactions WHERE family_id = $1 AND id <> $2 AND merchant_id = $3",
        )
        .bind(family_id)
        .bind(row.id)
        .bind(merchant)
        .fetch_all(db)
        .await;
    }
    match row.name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => {
            sqlx::query_scalar(
                "SELECT id FROM recurring_transactions WHERE family_id = $1 AND id <> $2 \
                 AND merchant_id IS NULL AND name = $3",
            )
            .bind(family_id)
            .bind(row.id)
            .bind(name)
            .fetch_all(db)
            .await
        }
        None => Ok(Vec::new()),
    }
}

/// `PATCH /recurring_transactions/:id`: saves the edit dialog. A changed frequency rewrites the
/// rules, and a payment link can be copied to the sibling bills.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, AppError> {
    if let Some(response) = ensure_recurring_enabled(&current, jar.clone()) {
        return Ok(response);
    }
    let family_id = current.family.id;
    let db = &state.db;
    let Some(previous) = owned_series(db, family_id, id).await? else {
        return Ok(not_found());
    };
    let clock = clock_for(&current);
    let mut conn = db.acquire().await.map_err(internal)?;
    let rules = series_create::load_rules(&mut conn, id)
        .await
        .map_err(internal)?;
    drop(conn);

    let mut row = previous.clone();
    let mut errors: Vec<String> = Vec::new();
    apply_editable_fields(&state, &current, &fields, &mut row, &mut errors).await?;
    let settled = settled_dates(db, id).await.map_err(internal)?;
    let rule_rows = apply_frequency(
        &fields,
        &previous,
        &rules,
        &settled,
        clock,
        &mut row,
        &mut errors,
    );
    if row.bill_type == BillType::Installment && row.end_after_count.is_some() {
        row.end_mode = EndMode::AfterCount;
        row.anchor_date = row.anchor_date.or(Some(row.last_occurrence_date));
    }

    if errors.is_empty() {
        match series_create::save(db, clock, &previous, &mut row, rule_rows.as_deref()).await {
            Ok(()) => {}
            Err(SeriesError::Invalid(found)) => {
                for error in &found {
                    if error.field == "recurrence_rules" {
                        let saved_rules = rules.as_slice();
                        errors.extend(rule_messages(rule_rows.as_deref().unwrap_or(saved_rules)));
                    } else {
                        errors.push(format!("{} {}", error.field, error.kind));
                    }
                }
            }
            Err(error) => return Err(AppError(anyhow::Error::new(error))),
        }
    }

    if errors.is_empty() {
        let applied = apply_payment_url_to_siblings(db, family_id, &row, &fields).await?;
        let message = if applied > 0 {
            t_with(
                "recurring_transactions.update.success_with_siblings",
                &[("count", &applied)],
            )
        } else {
            t("recurring_transactions.update.success")
        };
        let flash = Flash::notice(message);
        let jar = kernel::auth::flash::set(jar, &flash);
        if accepts_turbo_stream(&headers) {
            let target = referer_path(&headers).unwrap_or_else(|| RECURRING_PATH.to_string());
            return Ok((jar, turbo_stream_redirect(&target)).into_response());
        }
        return Ok((
            jar,
            super::http::redirect(&super::http::back_or(&headers, RECURRING_PATH)),
        )
            .into_response());
    }

    let mut bill = edit_form_bill(&state, &current, &row).await?;
    bill.errors = errors;
    let siblings = sibling_count(db, family_id, &row).await?;
    let accounts = service::visible_accounts(db, family_id)
        .await
        .map_err(internal)?;
    let categories = service::category_options(db, family_id)
        .await
        .map_err(internal)?;
    let ctx = FormContext {
        bill: &bill,
        accounts: &accounts,
        categories: &categories,
        categories_locked: current.family.categories_locked,
        family_currency: &family_currency(&current.family),
        sibling_count: siblings,
        source_entry_id: None,
        allow_duplicate: false,
        form_frame: None,
    };
    let title = t_with(
        if row.bill_type == BillType::Income {
            "recurring_transactions.edit.income_title"
        } else {
            "recurring_transactions.edit.title"
        },
        &[("name", &bill.name)],
    );
    Ok(dialog(
        &state,
        &current,
        jar,
        RECURRING_PATH,
        &title,
        form::dialog(&title, form::form(&ctx)),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await)
}

/// `apply_editable_identity` and the plain fields of `recurring_transaction_params`.
async fn apply_editable_fields(
    state: &AppState,
    current: &CurrentUser,
    fields: &Fields,
    row: &mut RecurringTransaction,
    errors: &mut Vec<String>,
) -> Result<(), AppError> {
    let has = |name: &str| fields.iter().any(|(key, _)| key == name);
    let text = |name: &str| field(fields, name);

    if has("recurring_transaction[name]") {
        row.name = present(text("recurring_transaction[name]")).map(str::to_string);
    }
    if let Some(amount) = present(text("recurring_transaction[amount]")) {
        match amount.parse::<Decimal>() {
            Ok(value) => {
                let magnitude = value.abs();
                if declared_bill::storable_amount(magnitude) {
                    row.amount = if row.bill_type == BillType::Income {
                        -magnitude
                    } else {
                        magnitude
                    };
                } else {
                    errors.push(t("recurring_transactions.create.amount_too_precise"));
                }
            }
            Err(_) => errors.push(t("recurring_transactions.create.amount_invalid")),
        }
    }
    if has("recurring_transaction[account_id]") {
        match present(text("recurring_transaction[account_id]")) {
            None => row.account_id = None,
            Some(account) => {
                let account_id = Uuid::parse_str(account).ok();
                let found: Option<Uuid> = match account_id {
                    Some(id) => sqlx::query_scalar(
                        "SELECT id FROM accounts WHERE id = $1 AND family_id = $2",
                    )
                    .bind(id)
                    .bind(current.family.id)
                    .fetch_optional(&state.db)
                    .await
                    .map_err(internal)?,
                    None => None,
                };
                match found {
                    Some(id) => row.account_id = Some(id),
                    None => errors.push(t("recurring_transactions.create.account_invalid")),
                }
            }
        }
    }

    let optional_text = |name: &str| -> Option<String> {
        if has(name) {
            Some(present(text(name)).map(str::to_string).unwrap_or_default())
        } else {
            None
        }
    };
    if let Some(url) = optional_text("recurring_transaction[payment_url]") {
        row.payment_url = if url.is_empty() {
            None
        } else {
            series::normalize_payment_url(&url)
        };
    }
    if let Some(notes) = optional_text("recurring_transaction[notes]") {
        row.notes = (!notes.is_empty()).then_some(notes);
    }
    if let Some(reference) = optional_text("recurring_transaction[bank_reference]") {
        series::set_bank_reference(row, &reference);
    }
    if has("recurring_transaction[reference_only]") {
        series::set_reference_only(
            row,
            present(text("recurring_transaction[reference_only]")).is_some_and(|v| v != "0"),
        );
    }
    if has("recurring_transaction[autopay]") {
        row.autopay = present(text("recurring_transaction[autopay]")).is_some_and(|v| v != "0");
    }
    if has("recurring_transaction[category_id]") {
        row.category_id = uuid_of(text("recurring_transaction[category_id]"));
    }
    // A bill and an installment plan switch between each other; income and transfers keep their shape.
    if has("recurring_transaction[bill_type]") {
        let wanted = text("recurring_transaction[bill_type]");
        match (row.bill_type, wanted) {
            (BillType::Bill, Some("installment")) => row.bill_type = BillType::Installment,
            (BillType::Installment, Some("bill")) => row.bill_type = BillType::Bill,
            _ => {}
        }
    }
    if has("recurring_transaction[end_after_count]") {
        row.end_after_count =
            present(text("recurring_transaction[end_after_count]")).and_then(|v| v.parse().ok());
    }
    if has("recurring_transaction[renews_on]") {
        row.renews_on = date_of(text("recurring_transaction[renews_on]"));
    }
    if has("recurring_transaction[trial_ends_on]") {
        row.trial_ends_on = date_of(text("recurring_transaction[trial_ends_on]"));
    }
    if has("recurring_transaction[cancelled_on]") {
        row.cancelled_on = date_of(text("recurring_transaction[cancelled_on]"));
    }
    Ok(())
}

fn date_of(text: Option<&str>) -> Option<NaiveDate> {
    present(text).and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
}

/// The refusals of a series' rules, each as Sure's `errors.full_messages` gives it, in the locale.
fn rule_messages(rules: &[kernel::models::RecurrenceRule]) -> Vec<String> {
    rules
        .iter()
        .flat_map(|row| RecurrenceRule::from_row(row).validate())
        .map(localized_rule_error)
        .collect()
}

/// One rule refusal as the form shows it. Refusals without a Sure key keep the English text.
fn localized_rule_error(error: RuleError) -> String {
    let (attribute, kind) = match error {
        RuleError::DaySpecRequired => {
            return t("activerecord.errors.models.recurrence_rule.day_spec_required");
        }
        RuleError::WeekdayRequiredForWeekly => ("weekday", "required_for_weekly"),
        RuleError::OrdinalNotAllowedForWeekly => ("weekday_ordinal", "not_allowed_for_weekly"),
        RuleError::DayOfMonthNotAllowedForWeekly => ("day_of_month", "not_allowed_for_weekly"),
        RuleError::MonthRequiredForYearly => ("month_of_year", "required_for_yearly"),
        RuleError::MonthNotAllowed => ("month_of_year", "not_allowed"),
        _ => return error.to_string(),
    };
    format!(
        "{} {}",
        t(&format!(
            "activerecord.attributes.recurrence_rule.{attribute}"
        )),
        t(&format!(
            "activerecord.errors.models.recurrence_rule.attributes.{attribute}.{kind}"
        ))
    )
}

/// `settled_occurrence?` for every date at once: the original due dates that have a closed
/// occurrence or any allocation. A paid one-off's date cannot move past these.
async fn settled_dates(db: &Db, series_id: Uuid) -> sqlx::Result<HashSet<NaiveDate>> {
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT o.original_due_on FROM recurring_occurrences o \
         WHERE o.recurring_transaction_id = $1 \
           AND (o.closed_at IS NOT NULL OR EXISTS (\
                SELECT 1 FROM recurring_allocations a WHERE a.recurring_occurrence_id = o.id))",
    )
    .bind(series_id)
    .fetch_all(db)
    .await?;
    Ok(dates.into_iter().collect())
}

/// `FrequencyPreset.apply` on the series' cadence. Returns the rules to write when the cadence
/// changed (a hand-set cadence is also pinned), and records the refusals.
fn apply_frequency(
    fields: &Fields,
    previous: &RecurringTransaction,
    rules: &[kernel::models::RecurrenceRule],
    settled: &HashSet<NaiveDate>,
    clock: Clock,
    row: &mut RecurringTransaction,
    errors: &mut Vec<String>,
) -> Option<Vec<kernel::models::RecurrenceRule>> {
    let text = |name: &str| present(field(fields, name));
    let preset = text("recurring_transaction[frequency_preset]")?;
    let number = |name: &str| text(name).and_then(|value| value.parse::<i32>().ok());
    let input = PresetInput {
        preset,
        day_of_month: number("recurring_transaction[frequency_day_of_month]"),
        second_day_of_month: number("recurring_transaction[frequency_second_day_of_month]"),
        weekday: number("recurring_transaction[frequency_weekday]"),
        month_of_year: number("recurring_transaction[frequency_month_of_year]"),
        interval: text("recurring_transaction[frequency_interval]"),
        interval_unit: text("recurring_transaction[frequency_interval_unit]"),
        once_on: text("recurring_transaction[frequency_once_on]"),
    };
    let persisted = Cadence::from_row(previous, rules);
    let mut cadence = Cadence::from_row(row, rules);
    let env = ApplyEnv {
        next_due_date: row.next_expected_date,
        is_settled: &|date| settled.contains(&date),
    };
    match frequency_preset::apply(&mut cadence, Some(&persisted), &input, &env) {
        Ok(false) => None,
        Ok(true) => {
            write_cadence(&cadence, row);
            series::pin_schedule(row, &clock.now.format("%Y-%m-%dT%H:%M:%S").to_string());
            Some(
                cadence
                    .rules
                    .iter()
                    .map(|rule| rule.to_row(Uuid::new_v4(), row.id, clock.now))
                    .collect(),
            )
        }
        Err(error) => {
            errors.push(error.to_string());
            None
        }
    }
}

/// `write_cadence`: the dates and end rules a cadence writes back to the row.
fn write_cadence(cadence: &Cadence, row: &mut RecurringTransaction) {
    row.anchor_date = cadence.anchor_date;
    row.last_occurrence_date = cadence.last_occurrence_date;
    row.next_expected_date = cadence.next_expected_date;
    row.expected_day_of_month = cadence.expected_day_of_month;
    row.end_mode = cadence.end_mode;
    row.end_on = cadence.end_on;
    row.end_after_count = cadence.end_after_count;
}

/// `apply_payment_url_to_siblings`: copies the link to the other bills of the same merchant, when
/// the user asked for it and the link is not blank.
async fn apply_payment_url_to_siblings(
    db: &Db,
    family_id: Uuid,
    row: &RecurringTransaction,
    fields: &Fields,
) -> Result<u64, AppError> {
    if field(fields, "apply_to_siblings") != Some("1") {
        return Ok(0);
    }
    let Some(url) = row.payment_url.as_deref().filter(|url| !url.is_empty()) else {
        return Ok(0);
    };
    let ids = sibling_scope(db, family_id, row).await.map_err(internal)?;
    if ids.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query(
        "UPDATE recurring_transactions SET payment_url = $2, updated_at = $3 WHERE id = ANY($1)",
    )
    .bind(&ids)
    .bind(url)
    .bind(clock_now())
    .execute(db)
    .await
    .map_err(internal)?;
    Ok(result.rows_affected())
}

fn clock_now() -> chrono::NaiveDateTime {
    chrono::Utc::now().naive_utc()
}
