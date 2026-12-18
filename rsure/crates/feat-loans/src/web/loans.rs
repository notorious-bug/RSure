//! `LoansController`: the new, create, edit and update of a loan account (Sure's `loans_controller.rb`
//! with its `accountable_resource` concern). The account's own fields go through the shared account
//! handlers; the loan's columns, its rate schedule and the schedule snapshot are written here, under
//! the schedule lock.

use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{get, patch, post};


use chrono::{Months, NaiveDate, Utc};
use feat_accounts::forms::{self, FormMessage, FormValues};
use feat_accounts::handlers::{self, Fields, Written};
use feat_accounts::{AccountableOutcome, AccountableWrite};
use feat_accounts::{return_to, service, turbo};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::models::AccountableType;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use ui::i18n::{t, t_with};
use uuid::Uuid;

use super::form;
use crate::loan::{Loan, LoanAttribute, LoanError};
use crate::rate_changes::{RateChangeForm, RateRow};
use crate::store;

/// The nested name of a loan's own fields in a submitted form.
const PREFIX: &str = "account[accountable_attributes]";

/// The loan routes: Sure's `loans` resource.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/loans/new", get(new))
        .route("/loans", post(create))
        .route("/loans/{id}/edit", get(edit))
        .route("/loans/{id}", patch(update))
}

/// The last submitted value of `accountable_attributes[name]`, `None` when the form did not send it.
fn accountable<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
    let key = format!("{PREFIX}[{name}]");
    fields
        .iter()
        .rev()
        .find(|(field, _)| *field == key)
        .map(|(_, value)| value.as_str())
}

/// Whether the request carries a `rate_changes` key, which Sure's update checks with `key?`.
fn rate_changes_sent(fields: &Fields) -> bool {
    let prefix = format!("{PREFIX}[rate_changes]");
    fields.iter().any(|(key, _)| key.starts_with(&prefix))
}

/// The rate-change rows the request submitted, in the order they were sent, or `None` when it sends
/// no rate changes. A row starts at its effective date; the bare `rate_changes[]` marker a form
/// always sends carries no row.
fn submitted_rows(fields: &Fields) -> Option<Vec<RateRow>> {
    if !rate_changes_sent(fields) {
        return None;
    }
    let date_key = format!("{PREFIX}[rate_changes][][effective_date]");
    let rate_key = format!("{PREFIX}[rate_changes][][rate]");
    let mut rows: Vec<RateRow> = Vec::new();
    for (key, value) in fields {
        if *key == date_key {
            rows.push(RateRow {
                effective_date: value.clone(),
                rate: String::new(),
            });
        } else if *key == rate_key {
            match rows.last_mut() {
                Some(row) if row.rate.is_empty() => row.rate.clone_from(value),
                _ => rows.push(RateRow {
                    effective_date: String::new(),
                    rate: value.clone(),
                }),
            }
        }
    }
    Some(rows)
}

fn non_blank(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn parse_decimal(value: &str) -> Option<Decimal> {
    non_blank(value)?.parse().ok()
}

/// Lays the submitted loan fields over `loan`. A field the request leaves out keeps its stored value,
/// as Sure's `assign_attributes` does; a blank one clears it.
fn overlay(loan: &mut Loan, fields: &Fields) {
    if let Some(value) = accountable(fields, "subtype") {
        loan.subtype = non_blank(value);
    }
    if let Some(value) = accountable(fields, "rate_type") {
        loan.rate_type = non_blank(value);
    }
    if let Some(value) = accountable(fields, "interest_rate") {
        loan.interest_rate = parse_decimal(value);
    }
    if let Some(value) = accountable(fields, "term_months") {
        loan.term_months = non_blank(value).and_then(|value| value.parse().ok());
    }
    if let Some(value) = accountable(fields, "initial_balance") {
        loan.initial_balance = parse_decimal(value);
    }
    if let Some(value) = accountable(fields, "start_date") {
        loan.start_date =
            non_blank(value).and_then(|value| NaiveDate::parse_from_str(&value, "%Y-%m-%d").ok());
    }
    if let Some(value) = accountable(fields, "down_payment") {
        loan.down_payment = parse_decimal(value);
    }
    if let Some(value) = accountable(fields, "insurance_rate") {
        loan.insurance_rate = parse_decimal(value);
    }
    if let Some(value) = accountable(fields, "insurance_rate_type") {
        loan.insurance_rate_type = non_blank(value);
    }
    if let Some(value) = accountable(fields, "day_count_convention") {
        loan.day_count_convention = value.to_string();
    }
    if let Some(value) = accountable(fields, "principal_only_transfers") {
        loan.principal_only_transfers = matches!(value, "1" | "true");
    }
}

/// The loan a request writes, with its rate changes applied the way the form's snapshot and rows say.
/// `stored` is the loan as the database holds it.
fn loan_form(stored: Loan, fields: &Fields) -> RateChangeForm {
    let mut loan = stored;
    overlay(&mut loan, fields);
    let mut form = RateChangeForm::new(loan);
    if let Some(rows) = submitted_rows(fields) {
        form.set_rate_changes(&rows);
    }
    if let Some(snapshot) = accountable(fields, "rate_schedule_snapshot") {
        form.set_rate_schedule_snapshot(snapshot);
    }
    form
}

/// Sure's `Entry.min_supported_date`: thirty years before `today`.
fn min_supported_date(today: NaiveDate) -> NaiveDate {
    today
        .checked_sub_months(Months::new(360))
        .expect("thirty years before today is a valid date")
}

/// The day of a new loan's opening anchor. A loan with a principal and an origination after the
/// earliest entry date is anchored on its origination; any other loan keeps the form's opening date.
fn anchor_date(today: NaiveDate, form_date: Option<NaiveDate>, loan: &Loan) -> Option<NaiveDate> {
    match (loan.start_date, loan.initial_balance) {
        (Some(start), Some(_)) if start > min_supported_date(today) => Some(start),
        _ => form_date,
    }
}

/// The text of the validation errors a refused loan shows: Sure's `full_messages`, joined.
fn error_message(errors: &[LoanError]) -> String {
    errors
        .iter()
        .map(|error| {
            let message = error.to_string();
            match attribute_name(&error.attribute) {
                Some(name) => service::full_message(name, &message),
                None => message,
            }
        })
        .collect::<Vec<_>>()
        .join(". ")
}

/// The name Rails humanizes an attribute to in a full message. `Base` errors have none.
fn attribute_name(attribute: &LoanAttribute) -> Option<&'static str> {
    match attribute {
        LoanAttribute::Base => None,
        LoanAttribute::Subtype => Some("Subtype"),
        LoanAttribute::StartDate => Some("Start date"),
        LoanAttribute::DownPayment => Some("Down payment"),
        LoanAttribute::InsuranceRate => Some("Insurance rate"),
        LoanAttribute::InsuranceRateType => Some("Insurance rate type"),
        LoanAttribute::DayCountConvention => Some("Day count convention"),
    }
}

/// The stored name of account `id` in the family, `None` when there is no such account.
async fn stored_name(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
) -> Result<Option<String>, kernel::AppError> {
    let name: Option<Option<String>> =
        sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(id)
            .bind(current.family.id)
            .fetch_optional(&state.db)
            .await?;
    Ok(name.flatten())
}

/// The form page for a new loan (`id` is `None`) or a stored one. A refused submit passes its message
/// and is answered with 422, as Sure's `accountable_resource` re-renders the form.
async fn form_page(
    state: &AppState,
    current: &CurrentUser,
    id: Option<Uuid>,
    values: &FormValues,
    loan: &RateChangeForm,
    message: Option<FormMessage<'_>>,
) -> Response {
    let creating = id.is_none();
    let action = match id {
        Some(id) => format!("/loans/{id}"),
        None => "/loans".to_string(),
    };
    let method = if creating { "post" } else { "patch" };
    let today = current.family.local_date(Utc::now());
    let currency = current.family.currency.as_deref().unwrap_or("USD");
    let mut values = values.clone();
    values.loan_section = Some(form::loan_section(loan, currency, today));
    let body = forms::account_form(
        AccountableType::Loan,
        &action,
        method,
        &values,
        message,
        creating,
    );
    let title = if creating {
        t("loans.new.title")
    } else {
        let name = values.name.as_str();
        t_with("loans.edit.edit", &[("account", &name)])
    };
    let page = forms::titled_page(state, current, &title, &action, body).await;
    let status = if matches!(message, Some(FormMessage::Error(_))) {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    (status, HtmlResponse(page.0)).into_response()
}

async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let today = current.family.local_date(Utc::now());
    let values = FormValues {
        opening_balance_date: service::default_opening_date(today).to_string(),
        return_to: return_to::query_value(&query)
            .unwrap_or_default()
            .to_string(),
        ..FormValues::default()
    };
    let loan = RateChangeForm::new(Loan::default());
    let response = form_page(&state, &current, None, &values, &loan, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let today = current.family.local_date(Utc::now());
    let currency = current.family.currency.as_deref();
    let mut form = loan_form(Loan::default(), &fields);
    let mut input = match handlers::new_account(&fields, currency, AccountableType::Loan, false) {
        Ok(input) => input,
        Err(error) => {
            let message = handlers::invalid_message(&error);
            let values = handlers::values_from(&fields);
            return Ok(form_page(
                &state,
                &current,
                None,
                &values,
                &form,
                Some(FormMessage::Error(&message)),
            )
            .await);
        }
    };
    let errors = form.validate(today);
    if !errors.is_empty() {
        let message = error_message(&errors);
        let values = handlers::values_from(&fields);
        return Ok(form_page(
            &state,
            &current,
            None,
            &values,
            &form,
            Some(FormMessage::Error(&message)),
        )
        .await);
    }

    // Sure's loan opening anchor holds the original principal, dated on the origination.
    let loan = form.loan();
    input.purchase_price = loan.initial_balance;
    input.opening_balance_date = anchor_date(today, input.opening_balance_date, loan);
    // Sure's opening valuation is an Entry, which refuses a date on or before `min_supported_date`;
    // the create rolls back and the form comes back with what was typed.
    let floor = min_supported_date(today);
    if input.opening_balance_date.is_some_and(|date| date <= floor) {
        let message = service::full_message("Date", &format!("must be greater than {floor}"));
        let values = handlers::values_from(&fields);
        return Ok(form_page(
            &state,
            &current,
            None,
            &values,
            &form,
            Some(FormMessage::Error(&message)),
        )
        .await);
    }
    let account_id = service::create_account(
        &state,
        current.user.id,
        &current.family,
        AccountableType::Loan,
        input,
    )
    .await?;
    let loan_id: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(&state.db)
        .await?;
    store::write_loan(&state.db, loan_id, loan, Utc::now().naive_utc()).await?;

    let notice = Flash::notice(forms::notice_message(
        "accounts.create.success",
        AccountableType::Loan,
    ));
    // Sure's create: the form's return_to, else the one the loan form stored, else the account page.
    // The stored one is consumed, so a stale value cannot reach a later flow.
    let form_return_to = fields
        .iter()
        .rev()
        .find(|(key, _)| key == "account[return_to]")
        .and_then(|(_, value)| return_to::safe(value));
    let jar = handlers::cookies(&headers, &state);
    let (jar, stored) = match form_return_to {
        Some(_) => (jar, None),
        None => return_to::take(jar),
    };
    let location = form_return_to
        .map(str::to_string)
        .or(stored)
        .unwrap_or_else(|| format!("/accounts/{account_id}"));
    Ok((
        flash::set(jar, &notice),
        (StatusCode::FOUND, [(header::LOCATION, location)]),
    )
        .into_response())
}

async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let today = current.family.local_date(Utc::now());
    let Some(loan) = store::load_for_account(&state.db, current.family.id, id, today).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let Some(values) = handlers::stored_values(
        &state.db,
        current.family.id,
        AccountableType::Loan,
        id,
        &query,
    )
    .await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let response = form_page(
        &state,
        &current,
        Some(id),
        &values,
        &RateChangeForm::new(loan),
        None,
    )
    .await;
    Ok(return_to::store(&state, &headers, &query, response))
}

/// The loan's own write of an edit, run inside the account edit's transaction once the account row is
/// locked: it locks the loan row, reads the loan under that lock so the rate-schedule snapshot is
/// reconciled against what is stored now, validates, and writes.
struct LoanWrite {
    family_id: Uuid,
    account_id: Uuid,
    today: NaiveDate,
    fields: Fields,
    stored: Loan,
    /// The form built from the locked loan when it refused, for the page that shows the refusal.
    locked_form: Arc<Mutex<Option<RateChangeForm>>>,
}

impl AccountableWrite for LoanWrite {
    async fn write(
        self,
        conn: &mut PgConnection,
        accountable_id: Uuid,
    ) -> anyhow::Result<AccountableOutcome> {
        sqlx::query("SELECT id FROM loans WHERE id = $1 FOR UPDATE")
            .bind(accountable_id)
            .execute(&mut *conn)
            .await?;
        let preview = self
            .stored
            .account
            .as_ref()
            .is_some_and(|account| account.preview_features_enabled);
        let locked = store::load_for_account_on(
            conn,
            self.family_id,
            self.account_id,
            self.today,
            preview,
        )
        .await?
        .unwrap_or_else(|| self.stored.clone());
        let mut form = loan_form(locked.clone(), &self.fields);
        let errors = form.validate(self.today);
        if !errors.is_empty() {
            let message = error_message(&errors);
            *self
                .locked_form
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(form);
            return Ok(AccountableOutcome::Refused(message));
        }
        store::write_loan_and_sync(
            conn,
            self.account_id,
            &locked,
            form.loan(),
            Utc::now().naive_utc(),
        )
        .await?;
        // The sync, when one is needed, is already requested in this transaction.
        Ok(AccountableOutcome::Written { sync: false })
    }
}

async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(mut fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let today = current.family.local_date(Utc::now());
    let Some(stored) = store::load_for_account(&state.db, current.family.id, id, today).await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    // Sure refuses a rate schedule sent without the snapshot it was edited from, before anything is
    // written: an old form would otherwise overwrite the provider's rows.
    let snapshot_sent = accountable(&fields, "rate_schedule_snapshot")
        .is_some_and(|snapshot| !snapshot.trim().is_empty());
    if rate_changes_sent(&fields) && !snapshot_sent {
        let message = t("loans.edit.stale_rate_schedule");
        let values = handlers::stored_values(
            &state.db,
            current.family.id,
            AccountableType::Loan,
            id,
            &Fields::new(),
        )
        .await?;
        let Some(values) = values else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        return Ok(form_page(
            &state,
            &current,
            Some(id),
            &values,
            &RateChangeForm::new(stored),
            Some(FormMessage::Error(&message)),
        )
        .await);
    }

    // The loan's own validations run before the account is written, so a refused loan writes nothing.
    let mut form = loan_form(stored.clone(), &fields);
    let errors = form.validate(today);
    if !errors.is_empty() {
        let message = error_message(&errors);
        let values = handlers::values_from(&fields);
        return Ok(form_page(
            &state,
            &current,
            Some(id),
            &values,
            &form,
            Some(FormMessage::Error(&message)),
        )
        .await);
    }

    // Sure's update keeps the name a request leaves out; the shared update would refuse it blank.
    if !fields.iter().any(|(key, _)| key == "account[name]")
        && let Some(name) = stored_name(&state, &current, id).await?
    {
        fields.push(("account[name]".to_string(), name));
    }

    // One transaction holds the account row and then the loan row (Sure's `with_schedule_lock`): the
    // account edit and the loan write commit or roll back together.
    let locked_form = Arc::new(Mutex::new(None));
    let write = LoanWrite {
        family_id: current.family.id,
        account_id: id,
        today,
        fields: fields.clone(),
        stored: stored.clone(),
        locked_form: Arc::clone(&locked_form),
    };
    match handlers::write_update_with(&state, &current, AccountableType::Loan, id, &fields, write)
        .await?
    {
        Written::NotFound => Ok(StatusCode::NOT_FOUND.into_response()),
        Written::Refused(error) => {
            let message = handlers::invalid_message(&error);
            let values = handlers::values_from(&fields);
            // A refusal under the lock shows the form as it was reconciled against the locked loan.
            let form = locked_form
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .unwrap_or(form);
            Ok(form_page(
                &state,
                &current,
                Some(id),
                &values,
                &form,
                Some(FormMessage::Error(&message)),
            )
            .await)
        }
        Written::Saved => {
            let notice = Flash::notice(forms::notice_message(
                "accounts.update.success",
                AccountableType::Loan,
            ));
            let jar = flash::set(handlers::cookies(&headers, &state), &notice);
            // Sure's `redirect_back_or_to`: the page the form was opened on, else the account page.
            let target =
                turbo::same_host_referer(&headers).unwrap_or_else(|| format!("/accounts/{id}"));
            if turbo::accepts_stream(&headers) {
                return Ok((jar, turbo::redirect_stream(&target)).into_response());
            }
            Ok((jar, (StatusCode::FOUND, [(header::LOCATION, target)])).into_response())
        }
    }
}
