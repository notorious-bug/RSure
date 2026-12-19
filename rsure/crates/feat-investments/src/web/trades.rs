//! `TradesController`: the trade drawer, and the create, update, unlock and destroy of a trade entry.
//! `TransactionsController#convert_to_trade` shows the form that turns a transaction into a trade.
//!
//! The drawer and form are built with the `ui` helpers, as Sure's ERB builds them with its form
//! helpers. Sure's account sharing and role checks are dropped: RSure is single-user, so every
//! family member may write any of the family's trades.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::i18n::{t, t_with};
use kernel::models::Entry;
use kernel::models::Security as SecurityRow;
use kernel::money::Money;
use rust_decimal::Decimal;
use ui::ds::controls::Toggle;
use ui::ds::disclosure::Disclosure;
use ui::ds::overlays::Dialog;
use ui::ds::select::{Select, SelectItem};
use ui::forms::{Field, FormBuilder};
use ui::helpers::format_quantity;
use ui::html::{Attrs, Html, escape};
use ui::icons::icon_sized;
use ui::money_field::MoneyField;
use uuid::Uuid;

use crate::security;
use crate::trade::conversion::{self, ConvertInput, ConvertOutcome};
use crate::trade::create_form::resolve_with_providers;
use crate::trade::entry_writes::{self, TradeEntryState, WriteError};
use crate::trade::{self, TradeRecord, create_form};

/// The trade routes: Sure's `trades` resource, plus the transaction conversion actions.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/trades/new", get(new))
        .route("/trades", post(create))
        .route("/trades/{id}", get(show).patch(update).delete(destroy))
        .route("/trades/{id}/unlock", post(unlock))
        .route("/transactions/{id}/convert_to_trade", get(convert_to_trade))
        .route(
            "/transactions/{id}/create_trade_from_transaction",
            post(create_trade_from_transaction),
        )
}

/// The request's fields, as Rails' params hold them. A form body gives its pairs; a JSON body is
/// flattened into bracketed names (`entry[entryable_attributes][qty]`).
pub fn request_fields(headers: &HeaderMap, body: &[u8]) -> Vec<(String, String)> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if is_json {
        let mut out = Vec::new();
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) {
            flatten("", &value, &mut out);
        }
        return out;
    }
    form_pairs(body)
}

fn flatten(prefix: &str, value: &serde_json::Value, out: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let name = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}[{key}]")
                };
                flatten(&name, child, out);
            }
        }
        serde_json::Value::Null => out.push((prefix.to_string(), String::new())),
        serde_json::Value::String(text) => out.push((prefix.to_string(), text.clone())),
        other => out.push((prefix.to_string(), other.to_string())),
    }
}

/// `application/x-www-form-urlencoded` pairs, decoded. An empty body yields none.
fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    String::from_utf8_lossy(body)
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.replace('+', " ").into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let decoded = (bytes[index] == b'%' && index + 2 < bytes.len())
            .then(|| std::str::from_utf8(&bytes[index + 1..index + 3]).ok())
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match decoded {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The last value submitted for `name`, as Rails keeps it.
fn scalar<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// A submitted value that is present (non-blank), as `params[:x].present?`.
fn present<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    scalar(fields, name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn decimal_of(value: Option<&str>) -> Result<Option<Decimal>, ()> {
    match value {
        None => Ok(None),
        Some(text) => text.parse::<Decimal>().map(Some).map_err(|_| ()),
    }
}

fn uuid_of(value: Option<&str>) -> Result<Option<Uuid>, ()> {
    match value {
        None => Ok(None),
        Some(text) => Uuid::parse_str(text).map(Some).map_err(|_| ()),
    }
}

fn internal(error: impl std::fmt::Display) -> Response {
    tracing::error!(%error, "trades request failed");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// `account_path(account)`: where the trade's writes return.
fn account_path(account_id: Uuid) -> String {
    format!("/accounts/{account_id}")
}

/// The family's trade entry with this id, or `None`.
async fn trade_entry_in_family(
    db: &Db,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<Option<Entry>> {
    sqlx::query_as(
        "SELECT e.* FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Trade'",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(db)
    .await
}

/// The family's transaction entry with this transaction id, or `None`.
async fn transaction_entry_in_family(
    db: &Db,
    family_id: Uuid,
    transaction_id: Uuid,
) -> sqlx::Result<Option<Entry>> {
    sqlx::query_as(
        "SELECT e.* FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.entryable_type = 'Transaction' AND e.entryable_id = $1 AND a.family_id = $2",
    )
    .bind(transaction_id)
    .bind(family_id)
    .fetch_optional(db)
    .await
}

async fn account_currency(
    db: &Db,
    family_id: Uuid,
    account_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT currency FROM accounts WHERE id = $1 AND family_id = $2")
        .bind(account_id)
        .bind(family_id)
        .fetch_optional(db)
        .await
}

/// `Account#supports_trades?`: an investment account.
async fn supports_trades(db: &Db, account_id: Uuid) -> sqlx::Result<bool> {
    let accountable: Option<String> =
        sqlx::query_scalar("SELECT accountable_type FROM accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(db)
            .await?;
    Ok(accountable.as_deref() == Some("Investment"))
}

/// The ticker of the security a trade holds, for a name built from it.
async fn security_ticker(db: &Db, security_id: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT ticker FROM securities WHERE id = $1")
        .bind(security_id)
        .fetch_optional(db)
        .await
}

/// `activity_label.parameterize(separator: "_")`, the key of a trade's activity wording.
fn activity_key(label: &str) -> String {
    let mut key = String::new();
    for character in label.trim().chars() {
        if character.is_ascii_alphanumeric() {
            key.push(character.to_ascii_lowercase());
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    key.trim_matches('_').to_string()
}

/// A response carrying the body, with the cookie jar (and any flash) that goes with it.
fn html_response(jar: SignedCookieJar, status: StatusCode, body: Html) -> Response {
    (jar, (status, HtmlResponse(body.0))).into_response()
}

/// Redirects to `location` with a flash on the cookie jar.
fn redirect_with_flash(jar: SignedCookieJar, flash: &Flash, location: &str) -> Response {
    (flash::set(jar, flash), Redirect::to(location)).into_response()
}

fn write_error(error: WriteError) -> Response {
    match error {
        WriteError::NotFound => not_found(),
        WriteError::LotSourceEntryInvalid => StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        WriteError::Other(message) => {
            tracing::warn!(%message, "trade write refused");
            StatusCode::UNPROCESSABLE_ENTITY.into_response()
        }
        WriteError::Db(error) => internal(error),
    }
}

/// The dialog shell a trade form or drawer is shown in. The frame name is what Sure's `DS::Dialog`
/// renders for the drawer.
fn dialog(body: Html, drawer: bool) -> Html {
    if drawer {
        Dialog::new()
            .frame("drawer")
            .responsive()
            .body(body)
            .render()
    } else {
        Dialog::new().variant("modal").body(body).render()
    }
}

/// The values a form submitted, as its model carries them back when the form is shown again.
#[derive(Default)]
struct FormValues {
    qty: Option<Decimal>,
    price: Option<Decimal>,
    fee: Option<Decimal>,
    amount: Option<Decimal>,
    date: Option<NaiveDate>,
}

/// The new-trade form (`trades/_form`). The fields follow the activity Sure's form shows for it.
fn form_html(
    account: Option<(Uuid, String)>,
    kind: &str,
    values: &FormValues,
    errors: &[String],
    transfer_accounts: &[(Uuid, String)],
) -> Html {
    let account_id = account.as_ref().map(|(id, _)| *id);
    let currency = account
        .as_ref()
        .map(|(_, currency)| currency.clone())
        .unwrap_or_else(|| "USD".to_string());
    let url = match account_id {
        Some(id) => format!("/trades?account_id={id}"),
        None => "/trades".to_string(),
    };
    let type_choices = [
        (t("trades.form.type_buy"), "buy"),
        (t("trades.form.type_sell"), "sell"),
        (t("trades.form.type_deposit"), "deposit"),
        (t("trades.form.type_withdrawal"), "withdrawal"),
        (t("trades.form.type_dividend"), "dividend"),
        (t("trades.form.type_interest"), "interest"),
    ];
    let choices: Vec<(&str, &str)> = type_choices
        .iter()
        .map(|(text, value)| (text.as_str(), *value))
        .collect();
    let type_field = Field::new()
        .label(&t("trades.form.type"))
        .selected(kind)
        .attr("data-action", "trade-form#changeType")
        .attr(
            "data-trade-form-url-param",
            format!(
                "/trades/new?account_id={}",
                account_id.map(|id| id.to_string()).unwrap_or_default()
            ),
        )
        .attr("data-trade-form-key-param", "type");

    let form = FormBuilder::new("model");
    let mut inner = String::new();
    if !errors.is_empty() {
        let items: String = errors
            .iter()
            .map(|error| format!("<li>{}</li>", escape(error)))
            .collect();
        inner.push_str(&format!(
            "<ul class=\"text-sm text-destructive\">{items}</ul>"
        ));
    }
    inner.push_str(&form.select("type", &choices, &type_field).0);
    if matches!(kind, "buy" | "sell") {
        inner.push_str(
            &form
                .text_field(
                    "manual_ticker",
                    &Field::new()
                        .label(&t("trades.form.holding"))
                        .placeholder(&t("trades.form.ticker_placeholder"))
                        .required(),
                )
                .0,
        );
    }
    inner.push_str(
        &form
            .date_field(
                "date",
                &Field::new()
                    .label(&t("trades.form.date"))
                    .value(values.date.map(|date| date.to_string()).unwrap_or_default())
                    .required(),
            )
            .0,
    );
    if !matches!(kind, "buy" | "sell") {
        let mut amount = MoneyField::new(&form, "amount")
            .label(&t("trades.form.amount"))
            .required()
            .default_currency(&currency);
        if let Some(value) = values.amount {
            amount = amount.value_decimal(value);
        }
        inner.push_str(&amount.render().0);
    }
    if matches!(kind, "deposit" | "withdrawal") {
        // The other account of the transfer, offered when the member may write to it.
        let items: Vec<SelectItem> = transfer_accounts
            .iter()
            .map(|(id, name)| SelectItem::new(id, name))
            .collect();
        let picker = Select::new(Some("model"), "transfer_account_id", items)
            .label(&t("trades.form.account"))
            .placeholder(&t("trades.form.account_prompt"));
        inner.push_str(&picker.render().0);
    }
    if matches!(kind, "buy" | "sell") {
        inner.push_str(
            &form
                .number_field(
                    "qty",
                    &Field::new()
                        .label(&t("trades.form.qty"))
                        .value(values.qty.map(|qty| qty.to_string()).unwrap_or_default())
                        .placeholder("10")
                        .attr("min", "0.000000000000000001")
                        .attr("step", "any")
                        .required(),
                )
                .0,
        );
        let mut price = MoneyField::new(&form, "price")
            .label(&t("trades.form.price"))
            .precision(10)
            .required()
            .default_currency(&currency);
        if let Some(value) = values.price {
            price = price.value_decimal(value);
        }
        inner.push_str(&price.render().0);
        // A trade has one currency. The fee follows the price's currency picker instead of
        // submitting its own, as Sure's form does.
        let mut fee = MoneyField::new(&form, "fee")
            .label(&t("trades.form.fee"))
            .min(0)
            .default_currency(&currency)
            .hide_currency()
            .currency_source("select[name='model[currency]']");
        if let Some(value) = values.fee {
            fee = fee.value_decimal(value);
        }
        inner.push_str(&fee.render().0);
    }
    inner.push_str(&form.submit(&t("trades.form.submit")).0);

    let attrs = Attrs::new()
        .set("data-controller", "trade-form")
        .set("data-trade-type", kind);
    Html(form.form_with(&url, "post", &attrs, |_| Html(inner)).0)
}

/// `GET /trades/new`: the new-trade form. `account_id` picks the account, `type` the activity (a
/// buy by default).
async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let kind = scalar(&query, "type").unwrap_or("buy").to_string();
    let account_id = uuid_of(scalar(&query, "account_id")).ok().flatten();
    let account = match account_id {
        Some(id) => match account_currency(&state.db, current.family.id, id).await {
            Ok(Some(currency)) => Some((id, currency)),
            Ok(None) => None,
            Err(error) => return internal(error),
        },
        None => None,
    };
    let transfer_accounts = match transfer_accounts(&state.db, current.family.id).await {
        Ok(accounts) => accounts,
        Err(error) => return internal(error),
    };
    let body = dialog(
        form_html(
            account,
            &kind,
            &FormValues::default(),
            &[],
            &transfer_accounts,
        ),
        false,
    );
    html_response(jar, StatusCode::OK, body)
}

/// `POST /trades`: creates a trade, dividend, interest, fee or unlinked deposit or withdrawal.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(query): Query<Vec<(String, String)>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let fields = request_fields(&headers, &body);
    let Some(account_id) = uuid_of(scalar(&query, "account_id")).ok().flatten() else {
        return not_found();
    };
    let currency = match account_currency(&state.db, current.family.id, account_id).await {
        Ok(Some(currency)) => currency,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    let (Ok(qty), Ok(price), Ok(fee), Ok(amount)) = (
        decimal_of(present(&fields, "model[qty]")),
        decimal_of(present(&fields, "model[price]")),
        decimal_of(present(&fields, "model[fee]")),
        decimal_of(present(&fields, "model[amount]")),
    ) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let date = match present(&fields, "model[date]") {
        Some(text) => match NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            Ok(date) => date,
            Err(_) => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
        },
        None => kernel::period::today_in("UTC"),
    };
    let Ok(transfer_account_id) = uuid_of(present(&fields, "model[transfer_account_id]")) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let kind = present(&fields, "model[type]").unwrap_or("buy").to_string();
    let input = create_form::CreateInput {
        account_id,
        kind: kind.clone(),
        date,
        amount,
        currency: present(&fields, "model[currency]")
            .unwrap_or(&currency)
            .to_string(),
        qty,
        price,
        fee,
        ticker: present(&fields, "model[ticker]").map(str::to_string),
        manual_ticker: present(&fields, "model[manual_ticker]").map(str::to_string),
        transfer_account_id,
    };
    match create_form::create(&state, current.family.id, input).await {
        Ok(create_form::Outcome::Created(_)) => {
            let flash = Flash::notice(t("entries.create.success"));
            redirect_with_flash(jar, &flash, &account_path(account_id))
        }
        Ok(create_form::Outcome::Invalid(errors)) => {
            let values = FormValues {
                qty,
                price,
                fee,
                amount,
                date: Some(date),
            };
            let transfer_accounts = match transfer_accounts(&state.db, current.family.id).await {
                Ok(accounts) => accounts,
                Err(error) => return internal(error),
            };
            let body = dialog(
                form_html(
                    Some((account_id, currency)),
                    &kind,
                    &values,
                    &errors,
                    &transfer_accounts,
                ),
                false,
            );
            html_response(jar, StatusCode::UNPROCESSABLE_ENTITY, body)
        }
        Err(error) => write_error(error),
    }
}

/// `GET /trades/:id`: the drawer of a trade entry.
async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Response {
    let entry = match trade_entry_in_family(&state.db, current.family.id, id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    let record = match TradeRecord::find(&state.db, entry.id).await {
        Ok(record) => record,
        Err(error) => return internal(error),
    };
    let content = match drawer_content(&state.db, &record).await {
        Ok(content) => content,
        Err(error) => return internal(error),
    };
    html_response(jar, StatusCode::OK, dialog(content, true))
}

/// The drawer's content, in Sure's order: the header, the protection indicator and the sections.
async fn drawer_content(db: &Db, record: &TradeRecord) -> sqlx::Result<Html> {
    let lots = record.lot_choices(db).await?;
    let lot_options = lot_options(db, &lots).await?;
    let unlock_path = unlock_trade_path(record.trade.id);
    Ok(Html(format!(
        "{}{}{}",
        drawer_html(record).0,
        protection_html(record, &unlock_path).0,
        drawer_sections(record, &lot_options).0,
    )))
}

/// `unlock_trade_path(trade)`.
fn unlock_trade_path(trade_id: Uuid) -> String {
    format!("/trades/{trade_id}/unlock")
}

/// The lot choices a sale may name, with the text its lot select shows: the date, quantity and
/// price of each acquisition (`trades/show`'s `lot_option`).
async fn lot_options(db: &Db, lots: &[Uuid]) -> sqlx::Result<Vec<(Uuid, String)>> {
    let mut options = Vec::with_capacity(lots.len());
    for lot in lots {
        let (date, qty, price, currency): (
            Option<NaiveDate>,
            Decimal,
            Option<Decimal>,
            Option<String>,
        ) = sqlx::query_as(
            "SELECT e.date, t.qty, t.price, e.currency FROM entries e \
             JOIN trades t ON t.id = e.entryable_id WHERE e.id = $1",
        )
        .bind(lot)
        .fetch_one(db)
        .await?;
        let date = date
            .map(|date| kernel::i18n::l_date(date, "%B %d, %Y"))
            .unwrap_or_default();
        let qty = format_quantity(qty, true);
        let price = Money::new(
            price.unwrap_or_default(),
            currency.as_deref().unwrap_or("USD"),
        )
        .format();
        let text = t_with(
            "trades.show.lot_option",
            &[("date", &date), ("qty", &qty), ("price", &price)],
        );
        options.push((*lot, text));
    }
    Ok(options)
}

/// The protection indicator (`entries/_protection_indicator`), in the turbo frame the stream
/// replaces. It shows while a user edit or an import lock keeps the entry from sync, and not for
/// an excluded entry.
fn protection_html(record: &TradeRecord, unlock_path: &str) -> Html {
    let entry = &record.entry;
    let frame_id = escape(&format!("protection_entry_{}", entry.id));
    let protected = (entry.user_modified || entry.import_locked) && !entry.excluded;
    if !protected {
        return Html(format!("<turbo-frame id=\"{frame_id}\"></turbo-frame>"));
    }
    let mut locked: Vec<String> = Vec::new();
    for attributes in [&entry.locked_attributes, &record.trade.locked_attributes] {
        if let Some(object) = attributes.as_ref().and_then(|value| value.as_object()) {
            locked.extend(object.keys().cloned());
        }
    }
    locked.sort();
    locked.dedup();
    let fields = if locked.is_empty() {
        String::new()
    } else {
        let rows: String = locked
            .iter()
            .map(|field| format!("<li class=\"text-xs\">{}</li>", escape(field)))
            .collect();
        format!(
            "<div class=\"px-3 py-2 space-y-2 bg-surface-inset rounded-lg\">\
             <p class=\"text-sm font-medium\">{}</p><ul>{rows}</ul></div>",
            escape(&t("entries.protection.locked_fields_label"))
        )
    };
    Html(format!(
        "<turbo-frame id=\"{frame_id}\">\
         <details class=\"group shadow-border-xs bg-container rounded-xl mb-3 text-xs text-secondary\">\
         <summary class=\"flex items-center justify-between gap-2 cursor-pointer px-3 py-2\">\
         <div class=\"flex items-center gap-2\">{lock}<span class=\"font-medium uppercase\">{title}</span></div>\
         {chevron}</summary>\
         <div class=\"px-3 py-2 space-y-2\">\
         <p class=\"text-sm\">{description}</p>{fields}\
         <a href=\"{unlock}\" class=\"w-full flex items-center justify-center gap-2 px-3 py-2 text-sm font-medium rounded-lg border border-secondary text-primary hover:bg-surface-hover transition-colors\" data-turbo-method=\"post\" data-turbo-confirm=\"{confirm}\" data-turbo-frame=\"_top\">{unlock_icon}<span>{unlock_button}</span></a>\
         </div></details></turbo-frame>",
        lock = icon_sized("lock", "sm", "info").0,
        title = escape(&t("entries.protection.title")),
        chevron = icon_sized("chevron-down", "xs", "info").0,
        description = escape(&t("entries.protection.description")),
        unlock = escape(unlock_path),
        confirm = escape(&t("entries.protection.unlock_confirm")),
        unlock_icon = icon_sized("unlock", "sm", "text-primary").0,
        unlock_button = escape(&t("entries.protection.unlock_button")),
    ))
}

/// The drawer's sections (`trades/show`): the details, the lot choice, the notes and the settings.
/// Each section submits its own form, as Sure's do, so one change saves on its own.
fn drawer_sections(record: &TradeRecord, lots: &[(Uuid, String)]) -> Html {
    let trade = &record.trade;
    let entry = &record.entry;
    let linked = entry.external_id.is_some();
    let currency = entry.currency.clone().unwrap_or_else(|| "USD".to_string());
    let qty = trade.qty.unwrap_or_default();
    let entry_url = format!("/trades/{}", entry.id);
    let entryable_id = trade.id.to_string();
    let details_attrs = Attrs::new()
        .set("data-controller", "auto-submit-form")
        .set("class", "space-y-2");

    // Details: the date, the amount or the side and quantity, the price and the fee.
    let entry_form = FormBuilder::new("entry");
    let nested = FormBuilder::new("entry[entryable_attributes]");
    let mut details = String::new();
    let mut date_field = Field::new()
        .label(&t("trades.show.date_label"))
        .value(entry.date.map(|date| date.to_string()).unwrap_or_default())
        .attr("data-auto-submit-form-target", "auto");
    if linked {
        date_field = date_field.flag("disabled");
    }
    details.push_str(&entry_form.date_field("date", &date_field).0);
    if qty.is_zero() {
        let mut amount = MoneyField::new(&entry_form, "amount")
            .label(&t("trades.show.amount_label"))
            .default_currency(&currency)
            .value_decimal(entry.amount.abs());
        if linked {
            amount = amount.disabled();
        }
        details.push_str(&amount.render().0);
    } else {
        let side = if qty.is_sign_positive() {
            "outflow"
        } else {
            "inflow"
        };
        let mut nature = Field::new()
            .label(&t("trades.show.type_label"))
            .selected(side);
        if linked {
            nature = nature.flag("disabled");
        }
        details.push_str(
            &entry_form
                .select(
                    "nature",
                    &[
                        (t("trades.show.buy").as_str(), "outflow"),
                        (t("trades.show.sell").as_str(), "inflow"),
                    ],
                    &nature,
                )
                .0,
        );
        let mut quantity = Field::new()
            .label(&t("trades.show.quantity_label"))
            .value(qty.abs())
            .attr("step", "any")
            .attr("data-auto-submit-form-target", "auto");
        if linked {
            quantity = quantity.flag("disabled");
        }
        details.push_str(&nested.number_field("qty", &quantity).0);
        let mut price = MoneyField::new(&nested, "price")
            .label(&t("trades.show.cost_per_share_label"))
            .default_currency(&currency)
            .min(0)
            .step("any")
            .value_decimal(trade.price.unwrap_or_default());
        if linked {
            price = price.disabled();
        }
        details.push_str(&price.render().0);
        let mut fee = MoneyField::new(&nested, "fee")
            .label(&t("trades.show.fee_label"))
            .default_currency(&currency)
            .min(0)
            .step("any")
            .value_decimal(trade.fee);
        if linked {
            fee = fee.disabled();
        }
        details.push_str(&fee.render().0);
    }
    let detail_inner = format!(
        "<input type=\"hidden\" name=\"entry[entryable_attributes][id]\" value=\"{entryable_id}\">{details}"
    );
    let details_form =
        entry_form.form_with(&entry_url, "patch", &details_attrs, |_| Html(detail_inner));
    let mut body = String::new();
    body.push_str(
        &Disclosure::new()
            .title(&t("trades.show.details"))
            .open(true)
            .content(Html(format!(
                "<div class=\"pb-4\">{}</div>",
                details_form.0
            )))
            .render()
            .0,
    );

    // The lot a sale draws from, offered on a fifo account only.
    if !lots.is_empty() {
        // `select` takes (label, value) pairs.
        let choices: Vec<(String, String)> = lots
            .iter()
            .map(|(id, text)| (text.clone(), id.to_string()))
            .collect();
        let pairs: Vec<(&str, &str)> = choices
            .iter()
            .map(|(text, id)| (text.as_str(), id.as_str()))
            .collect();
        let stored = trade
            .lot_source_entry_id
            .map(|id| id.to_string())
            .unwrap_or_default();
        let lot_field = Field::new()
            .label(&t("trades.show.lot_label"))
            .include_blank_text(&t("trades.show.lot_oldest_first"))
            .selected(stored)
            .attr("data-auto-submit-form-target", "auto");
        let lot_inner = format!(
            "<input type=\"hidden\" name=\"entry[entryable_attributes][id]\" value=\"{entryable_id}\">{}",
            nested.select("lot_source_entry_id", &pairs, &lot_field).0
        );
        let lot_form =
            entry_form.form_with(&entry_url, "patch", &details_attrs, |_| Html(lot_inner));
        body.push_str(&format!(
            "<div class=\"mt-2 pb-4 px-3\">{}</div>",
            lot_form.0
        ));
    }

    // Additional: the note.
    let note = entry.notes.clone().unwrap_or_default();
    let note_field = Field::new()
        .label(&t("trades.show.note_label"))
        .placeholder(&t("trades.show.note_placeholder"))
        .value(note)
        .attr("rows", "5")
        .attr("data-auto-submit-form-target", "auto");
    let note_form = entry_form.form_with(&entry_url, "patch", &details_attrs, |_| {
        Html(entry_form.textarea("notes", &note_field).0)
    });
    body.push_str(
        &Disclosure::new()
            .title(&t("trades.show.additional"))
            .content(Html(format!("<div class=\"pb-4\">{}</div>", note_form.0)))
            .render()
            .0,
    );

    // Settings: exclusion from analytics, and the delete.
    let exclude = Toggle::new("entry_excluded")
        .name("entry[excluded]")
        .checked_value("1")
        .unchecked_value("0")
        .checked(entry.excluded)
        .attr("data-auto-submit-form-target", "auto")
        .render()
        .0;
    let exclude_form = entry_form.form_with(&entry_url, "patch", &details_attrs, |_| {
        Html(format!(
            "<div class=\"flex cursor-pointer items-center gap-2 justify-between\">\
             <div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{}</h4>\
             <p class=\"text-secondary\">{}</p></div>{exclude}</div>",
            escape(&t("trades.show.exclude_title")),
            escape(&t("trades.show.exclude_subtitle")),
        ))
    });
    let delete_form = FormBuilder::bare().form_with(
        &entry_url,
        "delete",
        &Attrs::new().set("class", "flex items-center justify-between gap-2 p-3"),
        |_| {
            Html(format!(
                "<div class=\"text-sm space-y-1\"><h4 class=\"text-primary\">{}</h4>\
                 <p class=\"text-secondary\">{}</p></div>\
                 <button type=\"submit\" class=\"rounded-lg px-3 py-2 text-red-500 text-sm font-medium border border-secondary\" data-turbo-confirm=\"true\">{}</button>",
                escape(&t("trades.show.delete_title")),
                escape(&t("trades.show.delete_subtitle")),
                escape(&t("trades.show.delete")),
            ))
        },
    );
    body.push_str(
        &Disclosure::new()
            .title(&t("trades.show.settings"))
            .content(Html(format!(
                "<div class=\"pb-4\">{}{}</div>",
                exclude_form.0, delete_form.0
            )))
            .render()
            .0,
    );
    Html(body)
}

/// The drawer's header: the activity, the amount, the currency and the date (`trades/_header`).
fn drawer_html(record: &TradeRecord) -> Html {
    let label = record
        .trade
        .investment_activity_label
        .clone()
        .unwrap_or_default();
    let key = activity_key(&label);
    // `I18n.exists?` is false for a blank translation, so a blank wording falls back to the amount.
    // A stored nil reads back as the missing-translation text, which counts as no wording too.
    let wording = if key.is_empty() {
        String::new()
    } else {
        kernel::i18n::t_or(&format!("trades.header.{key}"), "")
    };
    let missing = wording.is_empty() || wording.starts_with("Translation missing");
    let activity = if !missing {
        wording
    } else if record.entry.amount > Decimal::ZERO {
        t("trades.header.buy")
    } else {
        t("trades.header.sell")
    };
    let date = record
        .entry
        .date
        .map(|date| kernel::i18n::l_date(date, "%B %d, %Y"))
        .unwrap_or_else(|| "—".to_string());
    Html(format!(
        "<div id=\"{}\"><header class=\"mb-4 space-y-1\"><span class=\"text-secondary text-sm\">{}</span>\
         <h3 class=\"font-medium\"><span class=\"text-2xl text-primary privacy-sensitive\">{}</span> \
         <span class=\"text-lg text-secondary\">{}</span></h3>\
         <span class=\"text-sm text-secondary\">{}</span></header></div>",
        escape(&format!("header_entry_{}", record.entry.id)),
        escape(&activity),
        escape(&record.entry.amount.abs().to_string()),
        escape(record.entry.currency.as_deref().unwrap_or("")),
        escape(&date),
    ))
}

/// `PATCH /trades/:id`: updates an entry and its trade. The amount, name and activity label follow
/// the quantity, price, fee and nature, as Sure's `update_entry_params` computes them.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let fields = request_fields(&headers, &body);
    let entry = match trade_entry_in_family(&state.db, current.family.id, id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    let record = match TradeRecord::find(&state.db, entry.id).await {
        Ok(record) => record,
        Err(error) => return internal(error),
    };
    let ticker = match security_ticker(&state.db, record.trade.security_id).await {
        Ok(ticker) => ticker,
        Err(error) => return internal(error),
    };
    let Ok(next) = next_state(&record, ticker.as_deref(), &fields) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    match entry_writes::update(&state, current.family.id, id, next).await {
        Ok(()) if wants_turbo_stream(&headers) => match turbo_refresh(&state.db, id).await {
            Ok(response) => response,
            Err(error) => internal(error),
        },
        Ok(()) => {
            let flash = Flash::notice(t("entries.update.success"));
            redirect_with_flash(jar, &flash, &account_path(entry.account_id))
        }
        Err(error) => write_error(error),
    }
}

/// Whether the request takes a Turbo Stream reply (the quick-edit badge and the drawer's sections).
fn wants_turbo_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/vnd.turbo-stream.html"))
}

/// The Turbo Stream reply to an update: the header and the protection indicator are replaced with
/// their state after the save (`trades#update`'s `turbo_stream.replace` calls).
async fn turbo_refresh(db: &Db, entry_id: Uuid) -> Result<Response, sqlx::Error> {
    let record = TradeRecord::find(db, entry_id).await?;
    let unlock = unlock_trade_path(record.trade.id);
    let header_id = format!("header_entry_{}", record.entry.id);
    let protection_id = format!("protection_entry_{}", record.entry.id);
    let body = format!(
        "<turbo-stream action=\"replace\" target=\"{header_id}\"><template>{}</template></turbo-stream>\
         <turbo-stream action=\"replace\" target=\"{protection_id}\"><template>{}</template></turbo-stream>",
        drawer_html(&record).0,
        protection_html(&record, &unlock).0,
    );
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/vnd.turbo-stream.html")],
        body,
    )
        .into_response())
}

/// The state an update saves, from the stored trade and the submitted fields.
fn next_state(
    record: &TradeRecord,
    ticker: Option<&str>,
    fields: &[(String, String)],
) -> Result<TradeEntryState, ()> {
    let stored_label = record.trade.investment_activity_label.as_deref();
    let income = matches!(stored_label, Some("Dividend") | Some("Interest"));

    let mut amount = decimal_of(present(fields, "entry[amount]"))?;
    if income {
        // Income trades store their amount as an inflow, so the form's absolute figure is negated.
        amount = amount.map(|value| -value.abs());
    }

    let qty_input = decimal_of(present(fields, "entry[entryable_attributes][qty]"))?;
    let price_input = decimal_of(present(fields, "entry[entryable_attributes][price]"))?;
    let fee_input = decimal_of(present(fields, "entry[entryable_attributes][fee]"))?;
    let nature = present(fields, "entry[nature]");

    let mut name = present(fields, "entry[name]")
        .map(str::to_string)
        .unwrap_or_else(|| record.entry.name.clone());
    let mut qty = record.trade.qty;
    let mut fee = record.trade.fee;
    let mut label = match scalar(
        fields,
        "entry[entryable_attributes][investment_activity_label]",
    ) {
        Some(value) => trade::normalize_activity_label(Some(value)),
        None => record.trade.investment_activity_label.clone(),
    };

    if let (Some(quantity), Some(price)) = (qty_input, price_input) {
        let is_sell = nature == Some("inflow");
        let signed = if is_sell {
            -quantity.abs()
        } else {
            quantity.abs()
        };
        let fee_value = fee_input.unwrap_or(record.trade.fee);
        qty = Some(signed);
        fee = fee_value;
        amount = Some(signed * price + fee_value);
        // A Buy or Sell label follows the side. Any other activity is kept.
        if label
            .as_deref()
            .is_none_or(|value| value == "Buy" || value == "Sell")
        {
            label = Some(if is_sell { "Sell" } else { "Buy" }.to_string());
        }
        if let Some(ticker) = ticker.filter(|ticker| !ticker.is_empty()) {
            let kind = if is_sell { "sell" } else { "buy" };
            name = trade::build_name(kind, signed.abs(), ticker);
        }
    } else {
        if let Some(value) = fee_input {
            fee = value;
        }
        if qty_input.is_some() {
            qty = qty_input;
        }
    }

    let lot = match scalar(fields, "entry[entryable_attributes][lot_source_entry_id]") {
        Some(text) => uuid_of(Some(text.trim()).filter(|value| !value.is_empty()))?,
        None => record.trade.lot_source_entry_id,
    };
    let date = match present(fields, "entry[date]") {
        Some(text) => NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| ())?,
        None => record
            .entry
            .date
            .unwrap_or_else(|| kernel::period::today_in("UTC")),
    };

    Ok(TradeEntryState {
        name,
        date,
        amount: amount.unwrap_or(record.entry.amount),
        currency: present(fields, "entry[currency]")
            .map(str::to_string)
            .or_else(|| record.entry.currency.clone())
            .unwrap_or_else(|| "USD".to_string()),
        excluded: match scalar(fields, "entry[excluded]") {
            Some(value) => matches!(value, "1" | "true"),
            None => record.entry.excluded,
        },
        notes: match scalar(fields, "entry[notes]") {
            Some(value) => Some(value.to_string()).filter(|value| !value.is_empty()),
            None => record.entry.notes.clone(),
        },
        qty,
        price: price_input.or(record.trade.price),
        fee,
        label,
        lot_source_entry_id: lot,
    })
}

/// `POST /trades/:id/unlock`: clears the protection of a trade so the next sync may update it. The
/// path takes the trade's id, as Sure's `unlock_trade_path(trade)` does.
async fn unlock(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(trade_id): Path<Uuid>,
) -> Response {
    let account: Option<Uuid> = match sqlx::query_scalar(
        "SELECT e.account_id FROM entries e JOIN accounts a ON a.id = e.account_id \
         WHERE e.entryable_type = 'Trade' AND e.entryable_id = $1 AND a.family_id = $2",
    )
    .bind(trade_id)
    .bind(current.family.id)
    .fetch_optional(&state.db)
    .await
    {
        Ok(account) => account,
        Err(error) => return internal(error),
    };
    let Some(account_id) = account else {
        return not_found();
    };
    match entry_writes::unlock(&state, current.family.id, trade_id).await {
        Ok(()) => {
            let flash = Flash::notice(t("entries.unlock.success"));
            redirect_with_flash(jar, &flash, &account_path(account_id))
        }
        Err(error) => write_error(error),
    }
}

/// `DELETE /trades/:id`: deletes a trade entry and its trade.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Response {
    let entry = match trade_entry_in_family(&state.db, current.family.id, id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    match entry_writes::destroy(&state, current.family.id, id).await {
        Ok(()) => {
            let flash = Flash::notice(t("account.entries.destroy.success"));
            redirect_with_flash(jar, &flash, &account_path(entry.account_id))
        }
        Err(error) => write_error(error),
    }
}

/// The family's accounts a deposit or withdrawal may name as its other side, by name
/// (`accessible_accounts.writable_by(...).visible.alphabetically`).
async fn transfer_accounts(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "SELECT id, name FROM accounts WHERE family_id = $1 AND status = 'active' ORDER BY name",
    )
    .bind(family_id)
    .fetch_all(db)
    .await
}

/// The securities an account holds, one per ticker and sorted by ticker, as the convert form lists
/// them.
async fn account_securities(db: &Db, account_id: Uuid) -> sqlx::Result<Vec<SecurityRow>> {
    let rows: Vec<SecurityRow> = sqlx::query_as(
        "SELECT DISTINCT s.* FROM holdings h JOIN securities s ON s.id = h.security_id \
         WHERE h.account_id = $1 ORDER BY s.ticker",
    )
    .bind(account_id)
    .fetch_all(db)
    .await?;
    let mut seen = std::collections::HashSet::new();
    Ok(rows
        .into_iter()
        .filter(|security| seen.insert(security.ticker.clone()))
        .collect())
}

/// The account's name, for the convert dialog's summary.
async fn account_name(db: &Db, account_id: Uuid) -> sqlx::Result<String> {
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(account_id)
        .fetch_one(db)
        .await?;
    Ok(name.unwrap_or_default())
}

/// `GET /transactions/:id/convert_to_trade`: the dialog that turns a transaction into a trade.
async fn convert_to_trade(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    RawQuery(query): RawQuery,
) -> Response {
    let entry = match transaction_entry_in_family(&state.db, current.family.id, id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    match supports_trades(&state.db, entry.account_id).await {
        Ok(true) => {}
        Ok(false) => {
            let flash = Flash::alert(t(
                "transactions.convert_to_trade.errors.not_investment_account",
            ));
            return redirect_with_flash(jar, &flash, "/transactions");
        }
        Err(error) => return internal(error),
    }
    let params = form_pairs(query.unwrap_or_default().as_bytes());
    // Sure's view prefers the `activity_label` the badge passed, else the entry's sign decides.
    let default_label = present(&params, "activity_label")
        .map(str::to_string)
        .unwrap_or_else(|| {
            if entry.amount > Decimal::ZERO {
                "Sell".to_string()
            } else {
                "Buy".to_string()
            }
        });
    let holdings = match account_securities(&state.db, entry.account_id).await {
        Ok(holdings) => holdings,
        Err(error) => return internal(error),
    };
    let account = match account_name(&state.db, entry.account_id).await {
        Ok(name) => name,
        Err(error) => return internal(error),
    };
    html_response(
        jar,
        StatusCode::OK,
        dialog(
            convert_form_html(&entry, id, &account, &holdings, &default_label),
            false,
        ),
    )
}

/// `Security`'s combobox-style label in the convert picker: the ticker, then the name cut to 25
/// characters as Rails' `truncate(25)` cuts it.
fn holding_label(security: &SecurityRow) -> String {
    let mut label = security.ticker.clone();
    if let Some(name) = security.name.as_deref().filter(|name| !name.is_empty()) {
        let short: String = if name.chars().count() > 25 {
            format!("{}...", name.chars().take(22).collect::<String>())
        } else {
            name.to_string()
        };
        label.push_str(&format!(" - {short}"));
    }
    label
}

/// The convert dialog's form, as Sure's `transactions/convert_to_trade` shows it without a price
/// provider: the transaction's summary, the security (a pick from the account's holdings, or a
/// ticker), the quantity and price, the activity and the exchange.
fn convert_form_html(
    entry: &Entry,
    transaction_id: Uuid,
    account: &str,
    holdings: &[SecurityRow],
    default_label: &str,
) -> Html {
    let action = format!("/transactions/{transaction_id}/create_trade_from_transaction");
    let currency = entry.currency.clone().unwrap_or_default();
    let amount = Money::new(entry.amount.abs(), &currency).format();
    let form = FormBuilder::bare();

    let security_field = if holdings.is_empty() {
        form.text_field(
            "ticker",
            &Field::new()
                .label(&t("transactions.convert_to_trade.security_label"))
                .placeholder(&t("transactions.convert_to_trade.ticker_placeholder"))
                .required()
                .attr("pattern", "[A-Za-z0-9.:-]{1,20}")
                .attr("title", t("transactions.convert_to_trade.ticker_hint")),
        )
        .0 + &format!(
            "<p class=\"text-xs text-secondary\">{}</p>",
            escape(&t("transactions.convert_to_trade.ticker_hint"))
        )
    } else {
        let mut options = format!(
            "<option value=\"\">{}</option>",
            escape(&t("transactions.convert_to_trade.security_prompt"))
        );
        for security in holdings {
            options.push_str(&format!(
                "<option value=\"{}\" data-ticker=\"{}\">{}</option>",
                escape(&security.id.to_string()),
                escape(&security.ticker),
                escape(&holding_label(security))
            ));
        }
        options.push_str(&format!(
            "<option value=\"__custom__\">{}</option>",
            escape(&t("transactions.convert_to_trade.security_custom"))
        ));
        let custom = form
            .text_field(
                "custom_ticker",
                &Field::new()
                    .placeholder(&t("transactions.convert_to_trade.ticker_placeholder"))
                    .attr("pattern", "[A-Za-z0-9.:-]{1,20}")
                    .attr("title", t("transactions.convert_to_trade.ticker_hint")),
            )
            .0;
        format!(
            "<label class=\"font-medium text-sm text-primary block\" for=\"security_id\">{}</label>\
             <select id=\"security_id\" name=\"security_id\" class=\"form-field__input border border-secondary rounded-lg px-3 py-2 w-full text-primary bg-container\">{options}</select>\
             <p class=\"text-xs text-secondary mt-1\">{}</p>\
             <div class=\"hidden mt-2\" data-convert-to-trade-target=\"customWrapper\">{custom}<p class=\"text-xs text-secondary mt-1\">{}</p></div>",
            escape(&t("transactions.convert_to_trade.security_label")),
            escape(&t("transactions.convert_to_trade.security_not_listed_hint")),
            escape(&t("transactions.convert_to_trade.ticker_hint")),
        )
    };

    let quantity = form
        .number_field(
            "qty",
            &Field::new()
                .label(&t("transactions.convert_to_trade.quantity_label"))
                .placeholder(&t("transactions.convert_to_trade.quantity_placeholder"))
                .attr("step", "any"),
        )
        .0;
    let price = form
        .number_field(
            "price",
            &Field::new()
                .label(&t("transactions.convert_to_trade.price_label"))
                .placeholder(&t("transactions.convert_to_trade.price_placeholder"))
                .attr("step", "any")
                .attr("min", "0"),
        )
        .0;

    let activity_choices = [
        (t("transactions.activity_labels.buy"), "Buy"),
        (t("transactions.activity_labels.sell"), "Sell"),
    ];
    let choices: Vec<(&str, &str)> = activity_choices
        .iter()
        .map(|(text, value)| (text.as_str(), *value))
        .collect();
    let activity = Field::new()
        .label(&t("transactions.convert_to_trade.trade_type_label"))
        .selected(default_label);
    let exchange = form
        .text_field(
            "exchange_operating_mic",
            &Field::new()
                .label(&t("transactions.convert_to_trade.exchange_label"))
                .placeholder(&t("transactions.convert_to_trade.exchange_placeholder"))
                .attr("pattern", "[A-Z]{4}")
                .attr("title", t("transactions.convert_to_trade.exchange_hint")),
        )
        .0;

    let heading = escape(&t("transactions.convert_to_trade.title"));
    let description = escape(&t("transactions.convert_to_trade.description"));
    let summary = format!(
        "<div class=\"space-y-2 p-3 bg-surface-inset rounded-lg border border-primary\">\
         <div class=\"text-sm\"><span class=\"text-secondary\">{}</span> <span class=\"font-medium text-primary\">{}</span></div>\
         <div class=\"text-sm\"><span class=\"text-secondary\">{}</span> <span class=\"font-medium text-primary\">{}</span></div>\
         <div class=\"text-sm\"><span class=\"text-secondary\">{}</span> <span class=\"font-medium text-primary\">{}</span></div>\
         </div>",
        escape(&t("transactions.convert_to_trade.date_label")),
        escape(
            &entry
                .date
                .map(|date| date.format("%b %d, %Y").to_string())
                .unwrap_or_default()
        ),
        escape(&t("transactions.convert_to_trade.account_label")),
        escape(account),
        escape(&t("transactions.convert_to_trade.amount_label")),
        escape(&amount),
    );
    let body = format!(
        "{summary}<div class=\"space-y-4\">\
         <div class=\"space-y-1\">{security_field}</div>\
         <div class=\"grid grid-cols-2 gap-4\">\
         <div class=\"space-y-1\">{quantity}<p class=\"text-xs text-secondary\">{}</p></div>\
         <div class=\"space-y-1\">{price}<p class=\"text-xs text-secondary\">{}</p></div>\
         </div>\
         <p class=\"text-xs text-secondary bg-surface-inset p-2 rounded\">{}</p>\
         <div class=\"space-y-1\">{}<p class=\"text-xs text-secondary\">{}</p></div>\
         <div class=\"space-y-1\">{exchange}<p class=\"text-xs text-secondary\">{}</p></div>\
         </div>",
        escape(&t("transactions.convert_to_trade.quantity_hint")),
        escape(&t_with(
            "transactions.convert_to_trade.price_hint",
            &[("currency", &currency)]
        )),
        escape(&t_with(
            "transactions.convert_to_trade.qty_or_price_hint",
            &[("amount", &amount)]
        )),
        form.select("investment_activity_label", &choices, &activity)
            .0,
        escape(&t("transactions.convert_to_trade.trade_type_hint")),
        escape(&t("transactions.convert_to_trade.exchange_hint")),
    );
    let footer = format!(
        "<div class=\"flex justify-end gap-3 pt-4 border-t border-primary\">\
         <button type=\"button\" data-action=\"DS--dialog#close\" class=\"text-sm text-secondary\">{}</button>{}</div>",
        escape(&t("transactions.convert_to_trade.cancel")),
        form.submit(&t("transactions.convert_to_trade.submit")).0,
    );
    Html(format!(
        "<h2 class=\"text-lg font-semibold text-primary\">{heading}</h2><p class=\"text-sm text-secondary\">{description}</p>{}",
        form.form_with(
            &action,
            "post",
            &Attrs::new()
                .set("class", "space-y-4")
                .set("data-turbo-frame", "_top"),
            |_| Html(format!("{body}{footer}"))
        )
        .0
    ))
}

/// The flash redirect of a refused conversion: the conversion's error under `key`, back to
/// `location`.
fn conversion_alert(jar: SignedCookieJar, key: &str, location: &str) -> Response {
    let flash = Flash::alert(t(&format!("transactions.convert_to_trade.errors.{key}")));
    redirect_with_flash(jar, &flash, location)
}

/// Where a refused conversion returns: the page the form was opened on, else the transactions list.
fn conversion_back(headers: &HeaderMap) -> String {
    feat_accounts::turbo::same_host_referer(headers).unwrap_or_else(|| "/transactions".to_string())
}

/// Sure's `resolve_security_for_conversion`: the security the posted form names. `Err` carries the
/// flash key of the refusal.
async fn resolve_conversion_security(
    db: &Db,
    fields: &[(String, String)],
    country: Option<&str>,
) -> Result<Result<SecurityRow, &'static str>, WriteError> {
    let exchange = present(fields, "exchange_operating_mic").map(str::to_string);
    let Some(security_id) = scalar(fields, "security_id") else {
        return resolve_typed_security(db, fields, exchange.as_deref(), country).await;
    };
    if security_id == "__custom__" {
        return resolve_typed_security(db, fields, exchange.as_deref(), country).await;
    }
    let Ok(id) = Uuid::parse_str(security_id) else {
        return Ok(Err("security_not_found"));
    };
    let found: Option<SecurityRow> = sqlx::query_as("SELECT * FROM securities WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(found.ok_or("security_not_found"))
}

/// The ticker branch of the resolution: a combobox pick (`SYMBOL|MIC|provider`) or a typed ticker,
/// resolved on the exchange the form gives, as Sure's `resolve_security_for_conversion` does.
async fn resolve_typed_security(
    db: &Db,
    fields: &[(String, String)],
    exchange: Option<&str>,
    country: Option<&str>,
) -> Result<Result<SecurityRow, &'static str>, WriteError> {
    if let Some(combobox) = present(fields, "ticker") {
        let parsed = security::parse_combobox_id(combobox);
        let Some(ticker) = parsed
            .ticker
            .as_deref()
            .map(str::trim)
            .filter(|ticker| !ticker.is_empty())
        else {
            return Ok(Err("enter_ticker"));
        };
        let mic = parsed.exchange_operating_mic.as_deref().or(exchange);
        return resolve_with_providers(db, ticker, mic, country, parsed.price_provider.as_deref())
            .await
            .map(Ok);
    }
    if let Some(custom) = present(fields, "custom_ticker") {
        return resolve_with_providers(db, custom, exchange, country, None)
            .await
            .map(Ok);
    }
    Ok(Err("enter_ticker"))
}

/// `POST /transactions/:id/create_trade_from_transaction`: converts the transaction into a trade of
/// the posted security, and excludes the transaction it replaces.
async fn create_trade_from_transaction(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> Response {
    let entry = match transaction_entry_in_family(&state.db, current.family.id, id).await {
        Ok(Some(entry)) => entry,
        Ok(None) => return not_found(),
        Err(error) => return internal(error),
    };
    let back = conversion_back(&headers);
    match supports_trades(&state.db, entry.account_id).await {
        Ok(true) => {}
        Ok(false) => return conversion_alert(jar, "not_investment_account", &back),
        Err(error) => return internal(error),
    }
    if entry.excluded {
        return conversion_alert(jar, "already_converted", &back);
    }

    let fields = request_fields(&headers, &body);
    let security =
        match resolve_conversion_security(&state.db, &fields, current.family.country.as_deref())
            .await
        {
            Ok(Ok(security)) => security,
            Ok(Err(key)) => return conversion_alert(jar, key, &back),
            Err(WriteError::Db(error)) => return internal(error),
            Err(error) => {
                let message = t_with(
                    "transactions.convert_to_trade.errors.unexpected_error",
                    &[("error", &error.to_string())],
                );
                return redirect_with_flash(jar, &Flash::alert(message), &back);
            }
        };

    let input = ConvertInput {
        // `params[:qty].to_d.abs`: a value that does not read as a number is zero.
        qty: present(&fields, "qty").map(|text| text.parse::<Decimal>().unwrap_or_default().abs()),
        price: present(&fields, "price").map(|text| text.parse::<Decimal>().unwrap_or_default()),
        activity_label: present(&fields, "investment_activity_label").map(str::to_string),
        trade_name: scalar(&fields, "trade_name").map(str::to_string),
    };
    match conversion::convert(&state, current.family.id, entry.id, &security, &input).await {
        Ok(ConvertOutcome::Converted { account_id }) => {
            let flash = Flash::notice(t("transactions.convert_to_trade.success"));
            redirect_with_flash(jar, &flash, &account_path(account_id))
        }
        Ok(ConvertOutcome::AlreadyConverted) => conversion_alert(jar, "already_converted", &back),
        Ok(ConvertOutcome::EnterQtyOrPrice) => conversion_alert(jar, "enter_qty_or_price", &back),
        Ok(ConvertOutcome::InvalidQtyOrPrice) => {
            conversion_alert(jar, "invalid_qty_or_price", &back)
        }
        Err(WriteError::NotFound) => not_found(),
        Err(error) => {
            let message = t_with(
                "transactions.convert_to_trade.errors.unexpected_error",
                &[("error", &error.to_string())],
            );
            redirect_with_flash(jar, &Flash::alert(message), &back)
        }
    }
}
