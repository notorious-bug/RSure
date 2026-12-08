//! Balance updates (valuations), as in Sure's `ValuationsController`: the new form, creating a
//! reconciliation valuation, and editing a valuation's notes. Changing a valuation's date or
//! amount needs the reconciliation manager and is not here yet.

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::money::Money;
use rust_decimal::Decimal;
use std::str::FromStr;
use ui::html::Html;
use ui::i18n::t;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::service::{self, NewValuation};

/// The value of a form field, or `""` when the form does not have it. The last one wins.
fn field<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .map_or("", |(_, value)| value.as_str())
}

/// `GET /valuations/new`: the balance update form, for `account_id` when the page links one in.
pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let today = kernel::period::today_in(current.family.timezone.as_deref().unwrap_or(""));
    let draft = Draft {
        account_id: field(&pairs, "account_id").to_string(),
        date: today.to_string(),
        amount: String::new(),
    };
    render(&state, &current, &draft, Vec::new(), StatusCode::OK).await
}

/// `POST /valuations`: records the account's balance on the date, then returns to the account.
pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let draft = Draft {
        account_id: field(&pairs, "entry[account_id]").to_string(),
        date: field(&pairs, "entry[date]").to_string(),
        amount: field(&pairs, "entry[amount]").to_string(),
    };

    let mut errors = Vec::new();
    let account_id = Uuid::parse_str(&draft.account_id).ok();
    let date = NaiveDate::parse_from_str(&draft.date, "%Y-%m-%d").ok();
    let amount = match draft.amount.trim() {
        "" => {
            errors.push(t("valuations.errors.amount_required"));
            None
        }
        text => match Decimal::from_str(text) {
            Ok(amount) => Some(amount),
            Err(_) => {
                errors.push(t("errors.messages.invalid"));
                None
            }
        },
    };
    if date.is_none() {
        errors.push(t("errors.messages.invalid"));
    }

    let currency = match account_id {
        Some(account_id) => {
            sqlx::query_scalar::<_, String>(
                "SELECT currency FROM accounts WHERE id = $1 AND family_id = $2",
            )
            .bind(account_id)
            .bind(family_id)
            .fetch_optional(&state.db)
            .await?
        }
        None => None,
    };
    if account_id.is_some() && currency.is_none() {
        errors.push(t("errors.messages.invalid"));
    }

    let (Some(account_id), Some(date), Some(amount), Some(currency), true) =
        (account_id, date, amount, currency, errors.is_empty())
    else {
        return render(
            &state,
            &current,
            &draft,
            errors,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };

    let input = NewValuation {
        account_id,
        date,
        amount,
        currency,
    };
    if let Err(error) = service::create_valuation(&state, family_id, input).await {
        if error.downcast_ref::<service::DateTaken>().is_some() {
            // Sure's uniqueness message on the entry date, shown as the form error.
            errors.push(error.to_string());
        } else {
            tracing::warn!(%error, %account_id, "valuation was not created");
            errors.push(t("errors.messages.invalid"));
        }
        return render(
            &state,
            &current,
            &draft,
            errors,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }

    let jar = flash::set(jar, &Flash::notice(t("valuations.create.account_updated")));
    Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
}

/// `PATCH /valuations/:id`: saves the notes of a valuation, then returns to its account. A form
/// without a notes field leaves the notes alone.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let has_notes = pairs.iter().any(|(name, _)| name == "entry[notes]");
    let notes = field(&pairs, "entry[notes]").trim().to_string();
    let notes = (!notes.is_empty()).then_some(notes);

    let Some(account_id) = service::update_valuation_notes(
        &state,
        family_id,
        id,
        if has_notes { notes } else { None },
    )
    .await?
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let jar = flash::set(jar, &Flash::notice(t("valuations.update.entry_updated")));
    Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
}

/// `GET /valuations/:id`: a balance update's date and amount, with its notes to edit and a delete
/// button. Changing the date or amount is not here yet. Another family's valuation, or an id that
/// is not one, is a 404.
pub async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let row: Option<(String, NaiveDate, Decimal, Option<String>, String)> = sqlx::query_as(
        "SELECT e.name, e.date, e.amount, e.notes, a.currency FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Valuation'",
    )
    .bind(id)
    .bind(current.family.id)
    .fetch_optional(&state.db)
    .await?;
    let Some((name, date, amount, notes, currency)) = row else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let title = name.clone();
    let view = ShowView {
        title: title.clone(),
        id: id.to_string(),
        csrf_token: ui::context::csrf_token().unwrap_or_default(),
        name_label: t("valuations.show.name_label"),
        name,
        date_label: t("valuations.show.date_label"),
        date: kernel::i18n::l_date(date, &t("date.formats.long")),
        amount_label: t("valuations.show.amount_label"),
        amount: Money::new(amount, &currency).format(),
        note_label: t("valuations.show.note_label"),
        note_placeholder: t("valuations.show.note_placeholder"),
        notes: notes.unwrap_or_default(),
        save_label: t("transactions.bulk_updates.new.save"),
        delete_label: t("valuations.show.delete"),
        delete_subtitle: t("valuations.show.delete_subtitle"),
    };
    let body = view.render().unwrap_or_default();

    let layout = Layout::for_request(&state, &current)
        .await
        .path("/valuations");
    let page = Page::new(Html::raw(body))
        .title(&title)
        .breadcrumbs(&[("Home", Some("/")), ("Accounts", Some("/accounts"))]);
    Ok(HtmlResponse(layout.application(&page).0).into_response())
}

/// The valuation page's fields. The notes form submits `PATCH`, and delete submits `DELETE`
/// through `_method`, as the transaction form does.
#[derive(Template)]
#[template(path = "valuations/show.html")]
struct ShowView {
    title: String,
    id: String,
    csrf_token: String,
    name_label: String,
    name: String,
    date_label: String,
    date: String,
    amount_label: String,
    amount: String,
    note_label: String,
    note_placeholder: String,
    notes: String,
    save_label: String,
    delete_label: String,
    delete_subtitle: String,
}

/// `DELETE /valuations/:id`: removes a valuation, then returns to its account. Another family's
/// valuation, or an id that is not a valuation, is a 404.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(account_id) = service::delete_valuation(&state, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };

    let jar = flash::set(jar, &Flash::notice(t("entries.destroy.success")));
    Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
}

fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// What the form shows: the submitted values, so a failed save keeps what the user typed.
struct Draft {
    account_id: String,
    date: String,
    amount: String,
}

struct AccountOption {
    value: String,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "valuations/new.html")]
struct NewView {
    title: String,
    csrf_token: String,
    errors: Vec<String>,
    accounts: Vec<AccountOption>,
    date: String,
    amount: String,
    account_label: String,
    date_label: String,
    amount_label: String,
    submit_label: String,
}

async fn render(
    state: &AppState,
    current: &CurrentUser,
    draft: &Draft,
    errors: Vec<String>,
    status: StatusCode,
) -> Result<Response, kernel::AppError> {
    let accounts: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM accounts WHERE family_id = $1 AND status IN ('active', 'draft') \
         ORDER BY name",
    )
    .bind(current.family.id)
    .fetch_all(&state.db)
    .await?;
    let view = NewView {
        title: t("valuations.new.title"),
        csrf_token: ui::context::csrf_token().unwrap_or_default(),
        errors,
        accounts: accounts
            .into_iter()
            .map(|(id, name)| AccountOption {
                value: id.to_string(),
                selected: id.to_string() == draft.account_id,
                label: name,
            })
            .collect(),
        date: draft.date.clone(),
        amount: draft.amount.clone(),
        account_label: t("transactions.form.account"),
        date_label: t("valuations.show.date_label"),
        amount_label: t("valuations.new.amount"),
        submit_label: t("valuations.new.submit"),
    };
    let body = view.render().unwrap_or_default();

    let layout = Layout::for_request(state, current)
        .await
        .path("/valuations/new");
    let page = Page::new(Html::raw(body))
        .title(&t("valuations.new.title"))
        .breadcrumbs(&[("Home", Some("/")), ("Accounts", Some("/accounts"))]);
    let response = HtmlResponse(layout.application(&page).0).into_response();
    Ok((status, response).into_response())
}
