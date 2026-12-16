//! `InvestmentsController`: the new, create, edit and update of an investment account. The account
//! form is the shared one (WS-10); the subtype options and the cost basis method are the
//! investment's. Sure's `update` syncs the account when its cost basis method changes.

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{get, patch, post};
use chrono::Utc;
use feat_accounts::forms::{self, FormMessage, FormValues, InvestmentFormFields};
use feat_accounts::handlers::{self, Fields, Written};
use feat_accounts::{return_to, service, turbo};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::models::AccountableType;
use ui::i18n::{t, t_with};
use uuid::Uuid;

use crate::investment::Investment;

/// Sure's `Account.cost_basis_methods`: the enum's keys, in order.
const COST_BASIS_METHODS: [&str; 2] = ["average", "fifo"];

/// The investment account routes: Sure's `investments` resource.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/investments/new", get(new))
        .route("/investments", post(create))
        .route("/investments/{id}/edit", get(edit))
        .route("/investments/{id}", patch(update))
}

/// The investment's own fields of a form: its grouped subtypes by the family's currency, and the
/// cost basis method when the form shows it.
fn investment_fields(
    currency: Option<&str>,
    cost_basis_method: Option<String>,
) -> InvestmentFormFields {
    InvestmentFormFields {
        subtype_groups: Investment::subtypes_grouped_for_select(currency),
        cost_basis_method,
    }
}

/// The submitted `account[cost_basis_method]`, if the form sent one.
fn submitted_cost_basis_method(fields: &Fields) -> Option<&str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == "account[cost_basis_method]")
        .map(|(_, value)| value.as_str())
}

/// The stored name of account `id` in the family, `None` when there is no such account.
async fn stored_name(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
) -> Result<Option<String>, kernel::AppError> {
    // The name column is nullable: a missing account and a nameless one both read as no name.
    let name: Option<Option<String>> =
        sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1 AND family_id = $2")
            .bind(id)
            .bind(current.family.id)
            .fetch_optional(&state.db)
            .await?;
    Ok(name.flatten())
}

/// The stored cost basis method of account `id` in the family, `None` when there is no such account.
async fn stored_cost_basis_method(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
) -> Result<Option<String>, kernel::AppError> {
    let method = sqlx::query_scalar(
        "SELECT cost_basis_method FROM accounts WHERE id = $1 AND family_id = $2",
    )
    .bind(id)
    .bind(current.family.id)
    .fetch_optional(&state.db)
    .await?;
    Ok(method)
}

/// The form page for a new investment (`id` is `None`) or a stored one. A refused submit passes its
/// message and is answered with 422, as Sure's `accountable_resource` re-renders the form.
async fn form_page(
    state: &AppState,
    current: &CurrentUser,
    id: Option<Uuid>,
    values: &FormValues,
    message: Option<FormMessage<'_>>,
) -> Response {
    let creating = id.is_none();
    let action = match id {
        Some(id) => format!("/investments/{id}"),
        None => "/investments".to_string(),
    };
    let method = if creating { "post" } else { "patch" };
    let form = forms::account_form(
        AccountableType::Investment,
        &action,
        method,
        values,
        message,
        creating,
    );
    let title = if creating {
        t("investments.new.title")
    } else {
        let name = values.name.as_str();
        t_with("investments.edit.edit", &[("account", &name)])
    };
    let page = forms::titled_page(state, current, &title, &action, form).await;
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
        investment: Some(investment_fields(current.family.currency.as_deref(), None)),
        ..FormValues::default()
    };
    let response = form_page(&state, &current, None, &values, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let currency = current.family.currency.as_deref();
    // The shared create would re-render a refused account without the investment's fields, so the
    // same validation runs here first and a refusal is shown with them.
    if let Err(error) = handlers::new_account(&fields, currency, AccountableType::Investment, false)
    {
        let mut values = handlers::values_from(&fields);
        values.investment = Some(investment_fields(currency, None));
        let message = handlers::invalid_message(&error);
        return Ok(form_page(
            &state,
            &current,
            None,
            &values,
            Some(FormMessage::Error(&message)),
        )
        .await);
    }
    // Sure's `create` leaves `cost_basis_method` out of the attributes, so a new account starts on
    // the column's default whatever the form submits.
    handlers::create_with(
        state,
        current,
        headers,
        AccountableType::Investment,
        fields,
        false,
    )
    .await
}

async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some(mut values) = handlers::stored_values(
        &state.db,
        current.family.id,
        AccountableType::Investment,
        id,
        &query,
    )
    .await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let method = stored_cost_basis_method(&state, &current, id).await?;
    values.investment = Some(investment_fields(
        current.family.currency.as_deref(),
        method,
    ));
    let response = form_page(&state, &current, Some(id), &values, None).await;
    Ok(return_to::store(&state, &headers, &query, response))
}

async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Form(mut fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let currency = current.family.currency.as_deref();
    // Sure's update keeps the name a request leaves out; the shared update would refuse it blank.
    let name_submitted = fields.iter().any(|(key, _)| key == "account[name]");
    let name = if name_submitted {
        None
    } else {
        stored_name(&state, &current, id).await?
    };
    if let Some(name) = name {
        fields.push(("account[name]".to_string(), name));
    }
    let previous = stored_cost_basis_method(&state, &current, id).await?;
    let submitted = submitted_cost_basis_method(&fields);
    // Sure's enum validation refuses an unknown method before anything is written.
    if let Some(method) = submitted.filter(|method| !COST_BASIS_METHODS.contains(method)) {
        let message = service::full_message("Cost basis method", &t("errors.messages.inclusion"));
        let mut values = handlers::values_from(&fields);
        values.investment = Some(investment_fields(currency, Some(method.to_string())));
        return Ok(form_page(
            &state,
            &current,
            Some(id),
            &values,
            Some(FormMessage::Error(&message)),
        )
        .await);
    }

    match handlers::write_update(&state, &current, AccountableType::Investment, id, &fields).await?
    {
        Written::NotFound => Ok(StatusCode::NOT_FOUND.into_response()),
        Written::Refused(error) => {
            let message = handlers::invalid_message(&error);
            let mut values = handlers::values_from(&fields);
            let method = submitted.or(previous.as_deref()).map(str::to_string);
            values.investment = Some(investment_fields(currency, method));
            Ok(form_page(
                &state,
                &current,
                Some(id),
                &values,
                Some(FormMessage::Error(&message)),
            )
            .await)
        }
        Written::Saved => {
            // The stored figures were worked out under the old method, so a change restates them
            // with a sync. Resubmitting the stored method starts none.
            if let Some(method) = submitted.filter(|method| Some(*method) != previous.as_deref()) {
                sqlx::query(
                    "UPDATE accounts SET cost_basis_method = $1, updated_at = $2 \
                     WHERE id = $3 AND family_id = $4",
                )
                .bind(method)
                .bind(Utc::now().naive_utc())
                .bind(id)
                .bind(current.family.id)
                .execute(&state.db)
                .await?;
                kernel::sync::request(&state.db, id, None).await?;
            }
            let notice = Flash::notice(forms::notice_message(
                "accounts.update.success",
                AccountableType::Investment,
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
