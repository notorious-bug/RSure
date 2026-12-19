//! Sure's `splits_controller` and `splits/*` views: the split editor dialog and the actions behind
//! it. The id in these URLs is the entry's id.

use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDate, Utc};
use feat_taxonomy::models::category;
use feat_taxonomy::pickers::{MerchantSelect, TagSelect};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::{Category, Merchant, Tag};
use kernel::money::Money;
use rust_decimal::Decimal;
use std::str::FromStr;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::ds::{
    button::Button,
    select::{SelectItem, SelectObject},
};
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape};
use ui::i18n::t;
use ui::icons::Icon;
use uuid::Uuid;

use crate::http::{Fields, dialog_page, redirect_back_or_to, redirect_with};
use crate::references::{RawReferences, SplitReferences, available_merchant_ids};
use crate::service::{self, SplitError, SplitPart};

const TRANSACTIONS: &str = "/transactions";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/transactions/{entry_id}/split/new", get(new))
        .route("/transactions/{entry_id}/split/edit", get(edit))
        .route(
            "/transactions/{entry_id}/split",
            axum::routing::post(create).patch(update).delete(destroy),
        )
}

/// The entry a split dialog is about.
#[derive(Debug, sqlx::FromRow)]
struct EntryRow {
    id: Uuid,
    name: String,
    date: Option<NaiveDate>,
    amount: Decimal,
    currency: Option<String>,
    parent_entry_id: Option<Uuid>,
    category_name: Option<String>,
    category_color: Option<String>,
    category_icon: Option<String>,
}

async fn find_entry(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<Option<EntryRow>> {
    sqlx::query_as(
        "SELECT e.id, e.name, e.date, e.amount, e.currency, e.parent_entry_id, \
                c.name AS category_name, c.color AS category_color, c.lucide_icon AS category_icon \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         LEFT JOIN categories c ON c.id = t.category_id \
         WHERE e.id = $1 AND a.family_id = $2",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&state.db)
    .await
}

/// `resolve_to_parent!`: a part opens its parent's split.
async fn resolve_to_parent(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> sqlx::Result<Option<EntryRow>> {
    let Some(entry) = find_entry(state, family_id, entry_id).await? else {
        return Ok(None);
    };
    match entry.parent_entry_id {
        Some(parent_id) => find_entry(state, family_id, parent_id).await,
        None => Ok(Some(entry)),
    }
}

/// The pickers' records: `set_form_options`.
struct FormOptions {
    categories: Vec<Category>,
    merchants: Vec<Merchant>,
    tags: Vec<Tag>,
}

async fn form_options(state: &AppState, family_id: Uuid) -> anyhow::Result<FormOptions> {
    let categories = category::list_by_hierarchy(&state.db, family_id).await?;
    let mut conn = state.db.acquire().await?;
    let ids = available_merchant_ids(&mut conn, family_id, Utc::now().naive_utc()).await?;
    let merchants: Vec<Merchant> =
        sqlx::query_as("SELECT * FROM merchants WHERE id = ANY($1) ORDER BY lower(name), id")
            .bind(&ids)
            .fetch_all(&mut *conn)
            .await?;
    let tags = feat_taxonomy::models::tag::list(&state.db, family_id).await?;
    Ok(FormOptions {
        categories,
        merchants,
        tags,
    })
}

/// `GET /transactions/:id/split/new`.
async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(entry_id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(entry) = find_entry(&state, current.family.id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let options = form_options(&state, current.family.id).await?;
    let body = editor(&entry, &options, None);
    Ok(dialog_page(
        &state,
        &current,
        jar,
        &format!("/transactions/{entry_id}/split/new"),
        &t("splits.new.title"),
        body,
    )
    .await)
}

/// One stored part, as the edit dialog pre-fills a row.
#[derive(Debug, sqlx::FromRow)]
struct ChildRow {
    name: String,
    amount: Decimal,
    category_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
    tag_ids: Vec<Uuid>,
}

/// `GET /transactions/:id/split/edit`.
async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(entry_id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let Some(entry) = resolve_to_parent(&state, family_id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let children: Vec<ChildRow> = sqlx::query_as(
        "SELECT c.name, c.amount, t.category_id, t.merchant_id, \
                COALESCE((SELECT array_agg(g.tag_id ORDER BY g.created_at, g.id) FROM taggings g \
                          WHERE g.taggable_type = 'Transaction' AND g.taggable_id = t.id), \
                         '{}') AS tag_ids \
         FROM entries c JOIN transactions t ON t.id = c.entryable_id AND c.entryable_type = 'Transaction' \
         WHERE c.parent_entry_id = $1 ORDER BY c.created_at, c.id",
    )
    .bind(entry.id)
    .fetch_all(&state.db)
    .await?;
    if children.is_empty() {
        return Ok(redirect_with(
            jar,
            TRANSACTIONS,
            &Flash::alert(t("splits.edit.not_split")),
        ));
    }
    let options = form_options(&state, family_id).await?;
    let body = editor(&entry, &options, Some(&children));
    Ok(dialog_page(
        &state,
        &current,
        jar,
        &format!("/transactions/{entry_id}/split/edit"),
        &t("splits.edit.title"),
        body,
    )
    .await)
}

/// `POST /transactions/:id/split`.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Path(entry_id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let not_splittable = || Flash::alert(t("splits.create.not_splittable"));
    let state_of = {
        let mut conn = state.db.acquire().await?;
        match service::state_of(&mut conn, family_id, entry_id).await {
            Ok(state_of) => state_of,
            Err(SplitError::NotFound(_)) => return Ok(StatusCode::NOT_FOUND.into_response()),
            Err(error) => return Err(anyhow::Error::from(error).into()),
        }
    };
    if !state_of.splittable {
        return Ok(redirect_back_or_to(
            jar,
            &headers,
            TRANSACTIONS,
            &not_splittable(),
        ));
    }
    let parts = build_parts(&state, family_id, &fields).await?;
    let flash = match service::split_once(&state, family_id, entry_id, &parts, false).await {
        Ok(true) => Flash::notice(t("splits.create.success")),
        Ok(false) => not_splittable(),
        Err(SplitError::Invalid(message)) => Flash::alert(message),
        Err(SplitError::NotFound(_)) => return Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) => return Err(anyhow::Error::from(error).into()),
    };
    Ok(redirect_back_or_to(jar, &headers, TRANSACTIONS, &flash))
}

/// `PATCH /transactions/:id/split`.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(entry_id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let Some(parent) = resolve_to_parent(&state, family_id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let parts = build_parts(&state, family_id, &fields).await?;
    let flash = match service::resplit(&state, family_id, parent.id, &parts).await {
        Ok(true) => Flash::notice(t("splits.update.success")),
        Ok(false) => Flash::alert(t("splits.edit.not_split")),
        Err(SplitError::PartTransferred) => Flash::alert(t("splits.edit.part_transferred")),
        Err(SplitError::Invalid(message)) => Flash::alert(message),
        Err(SplitError::NotFound(_)) => return Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) => return Err(anyhow::Error::from(error).into()),
    };
    Ok(redirect_with(jar, TRANSACTIONS, &flash))
}

/// `DELETE /transactions/:id/split`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(entry_id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let Some(parent) = resolve_to_parent(&state, family_id, entry_id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let flash = match service::unsplit_once(&state, family_id, parent.id).await {
        Ok(true) => Flash::notice(t("splits.destroy.success")),
        Ok(false) => Flash::alert(t("splits.edit.not_split")),
        Err(SplitError::PartTransferred) => Flash::alert(t("splits.edit.part_transferred")),
        Err(SplitError::Invalid(message)) => Flash::alert(message),
        Err(SplitError::NotFound(_)) => return Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) => return Err(anyhow::Error::from(error).into()),
    };
    Ok(redirect_with(jar, TRANSACTIONS, &flash))
}

// ---------------------------------------------------------------- submitted parts

/// A submitted row, before its references are scoped.
#[derive(Debug, Default)]
struct RawPart {
    name: String,
    amount: String,
    excluded: Option<String>,
    references: RawReferences,
}

/// `split[splits][<index>][<field>]` and `split[splits][][<field>]`, in the order they arrive.
/// An index groups a row; an empty one (a list of rows) starts a new row when a field repeats.
fn raw_parts(fields: &Fields) -> Vec<RawPart> {
    let mut rows: Vec<(Option<String>, RawPart, Vec<&str>)> = Vec::new();
    for (key, value) in fields {
        let Some(rest) = key.strip_prefix("split[splits][") else {
            continue;
        };
        let Some((index, rest)) = rest.split_once(']') else {
            continue;
        };
        let (field, is_list) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((field, "[]")) => (field, true),
            Some((field, "")) => (field, false),
            _ => continue,
        };
        let slot = if index.is_empty() {
            let start_new = match rows.last() {
                Some((None, _, seen)) => !is_list && seen.contains(&field),
                _ => true,
            };
            if start_new {
                rows.push((None, RawPart::default(), Vec::new()));
            }
            rows.len() - 1
        } else {
            match rows.iter().position(|(i, ..)| i.as_deref() == Some(index)) {
                Some(position) => position,
                None => {
                    rows.push((Some(index.to_string()), RawPart::default(), Vec::new()));
                    rows.len() - 1
                }
            }
        };
        let (_, part, seen) = &mut rows[slot];
        seen.push(field);
        match field {
            "name" => part.name = value.clone(),
            "amount" => part.amount = value.clone(),
            "excluded" => part.excluded = Some(value.clone()),
            "category_id" => part.references.category_id = Some(value.clone()),
            "merchant_id" => part.references.merchant_id = Some(value.clone()),
            "tag_ids" => part.references.tag_ids.push(value.clone()),
            _ => {}
        }
    }
    rows.into_iter().map(|(_, part, _)| part).collect()
}

/// Ruby's `String#to_d`: the number a string starts with, else zero.
fn to_decimal(value: &str) -> Decimal {
    let value = value.trim();
    let end = value
        .char_indices()
        .take_while(|(i, c)| {
            c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+'))
        })
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    let mut prefix = &value[..end];
    // "1.2.3" reads as 1.2.
    if let Some(second_dot) = prefix
        .match_indices('.')
        .nth(1)
        .map(|(position, _)| position)
    {
        prefix = &prefix[..second_dot];
    }
    Decimal::from_str(prefix.trim_end_matches('.')).unwrap_or(Decimal::ZERO)
}

/// `build_parts`: the amounts are as the user sees them (positive is money out), so they are
/// negated for storage, and the references are scoped to what the family may use.
async fn build_parts(
    state: &AppState,
    family_id: Uuid,
    fields: &Fields,
) -> anyhow::Result<Vec<SplitPart>> {
    let mut conn = state.db.acquire().await?;
    let references =
        SplitReferences::for_family(&mut conn, family_id, Utc::now().naive_utc()).await?;
    Ok(raw_parts(fields)
        .into_iter()
        .map(|raw| {
            let scoped = references.scope(&raw.references);
            SplitPart {
                name: raw.name,
                amount: -to_decimal(&raw.amount),
                notes: None,
                category_id: scoped.category_id,
                merchant_id: scoped.merchant_id,
                tag_ids: scoped.tag_ids,
                excluded: matches!(raw.excluded.as_deref(), Some("true" | "1")),
            }
        })
        .collect())
}

// ---------------------------------------------------------------- views

/// `(-amount).to_f`: a float as Ruby prints it.
fn ruby_float(value: Decimal) -> String {
    let text = value.normalize().to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

fn category_items(categories: &[Category]) -> Vec<SelectItem> {
    categories
        .iter()
        .map(|c| {
            SelectItem::new(c.id, &category::display_name(&c.name)).with_object(SelectObject {
                color: Some(c.color.clone()),
                lucide_icon: Some(c.lucide_icon.clone()),
                logo_url: None,
                parent_id: c.parent_id.map(|id| id.to_string()),
            })
        })
        .collect()
}

/// The values a row starts with.
#[derive(Default)]
struct RowValues<'a> {
    name: Option<&'a str>,
    amount: Option<String>,
    category_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
    tag_ids: Vec<Uuid>,
}

/// `splits/_row`.
fn row(index: &str, values: &RowValues<'_>, options: &FormOptions, removable: bool) -> Html {
    // Rails ids a nested form's fields `split_splits_0_name` while their names stay
    // `split[splits][0][name]`. `FormBuilder` derives both from one object name, so the row is
    // built with the id form and the names are restored below.
    let id_scope = format!("split_splits_{index}");
    let form = FormBuilder::new(&id_scope);
    let mut name = Field::new()
        .label(&t("splits.new.name_label"))
        .placeholder(&t("splits.new.name_placeholder"))
        .required()
        .attr("autocomplete", "off")
        .container_class("w-full md:flex-1 min-w-0")
        .data("split_transaction_target", "nameInput");
    if let Some(value) = values.name {
        name = name.value(value);
    }
    let mut amount = Field::new()
        .label(&t("splits.new.amount_label"))
        .placeholder("0.00")
        .attr("step", "0.01")
        .required()
        .attr("autocomplete", "off")
        .container_class("flex-1 md:flex-none md:w-32")
        .data("split_transaction_target", "amountInput")
        .data("action", "input->split-transaction#updateRemaining");
    if let Some(value) = &values.amount {
        amount = amount.value(value);
    }
    let remove = if removable {
        Icon::new("x")
            .size("sm")
            .as_button(true)
            .attrs(
                Attrs::new()
                    .aria("label", t("splits.new.remove_row"))
                    .data("action", "click->split-transaction#removeRow"),
            )
            .render()
            .0
    } else {
        "<div class=\"w-8 shrink-0 hidden md:block\"></div>".to_string()
    };

    let mut category = form
        .collection_select("category_id", category_items(&options.categories))
        .include_blank(&t("splits.new.uncategorized"))
        .label(&t("splits.new.category_label"))
        .variant("badge")
        .searchable()
        .scoped_ids();
    if let Some(id) = values.category_id {
        category = category.selected(id);
    }
    let merchant = MerchantSelect::new(
        &form,
        "merchant_id",
        options.merchants.clone(),
        values.merchant_id,
    )
    .label(&t("splits.new.merchant_label"))
    .include_blank(&t("splits.new.no_merchant"))
    .render();
    let tags = TagSelect::new(&form, options.tags.clone(), values.tag_ids.clone())
        .label(&t("splits.new.tags_label"))
        .compact(true)
        .render();

    let html = format!(
        "<div class=\"p-3 rounded-lg border border-secondary bg-container space-y-2\" data-split-transaction-target=\"row\">\
         <div class=\"flex flex-wrap md:flex-nowrap items-center gap-2\">{}{}{remove}</div>\
         <div class=\"grid grid-cols-1 md:grid-cols-2 items-start gap-2\">\
         <div class=\"category-select-container min-w-0\">{}</div>\
         <div class=\"min-w-0\">{merchant}</div>\
         <div class=\"min-w-0 md:col-span-2\">{tags}</div></div></div>",
        form.text_field("name", &name),
        form.number_field("amount", &amount),
        category.render(),
    );
    Html(html.replace(&format!("{id_scope}["), &format!("split[splits][{index}][")))
}

/// `splits/new` and `splits/edit`: the editor dialog. `children` pre-fills the rows of an edit.
fn editor(entry: &EntryRow, options: &FormOptions, children: Option<&[ChildRow]>) -> Html {
    let editing = children.is_some();
    let currency = entry.currency.clone().unwrap_or_default();
    let original = Money::try_new(-entry.amount, &currency)
        .map(|money| money.format())
        .unwrap_or_else(|_| ruby_float(-entry.amount));
    let date = entry
        .date
        .map(|date| date.format("%b %d, %Y").to_string())
        .unwrap_or_default();
    let category_line = match (
        &entry.category_name,
        &entry.category_color,
        &entry.category_icon,
    ) {
        (Some(name), Some(color), Some(icon)) => format!(
            "<span class=\"text-secondary\">&middot;</span><span style=\"color: {}\">{}</span><span>{}</span>",
            escape(color),
            Icon::new(icon.as_str())
                .size("xs")
                .color("current")
                .render(),
            escape(&category::display_name(name)),
        ),
        _ => String::new(),
    };
    let header = Html(format!(
        "<div class=\"flex items-start justify-between gap-4\"><div>\
         <h2 class=\"text-lg font-semibold text-primary\">{}</h2>\
         <p class=\"text-sm text-secondary flex items-center gap-1.5\"><span>{}</span>{category_line}</p></div>\
         <div class=\"text-right shrink-0\">\
         <p class=\"text-xs font-medium text-secondary uppercase tracking-wide\">{}</p>\
         <p class=\"text-lg font-semibold text-primary\">{}</p></div></div>",
        escape(&entry.name),
        escape(&date),
        escape(&t("splits.new.original_amount")),
        escape(&original),
    ));

    let rows = match children {
        Some(children) => children
            .iter()
            .enumerate()
            .map(|(index, child)| {
                row(
                    &index.to_string(),
                    &RowValues {
                        name: Some(&child.name),
                        amount: Some(ruby_float(-child.amount)),
                        category_id: child.category_id,
                        merchant_id: child.merchant_id,
                        tag_ids: child.tag_ids.clone(),
                    },
                    options,
                    true,
                )
                .0
            })
            .collect::<String>(),
        None => {
            row(
                "0",
                &RowValues {
                    name: Some(&entry.name),
                    ..RowValues::default()
                },
                options,
                false,
            )
            .0
        }
    };
    let template = row("ROW_IDX_PLACEHOLDER", &RowValues::default(), options, true);
    let total = ruby_float(-entry.amount);
    let remaining_classes = if editing {
        "p-3 rounded-lg border border-secondary bg-container text-sm"
    } else {
        "p-3 rounded-lg border border-destructive bg-red-tint-10 text-sm"
    };
    let remaining_value_class = if editing {
        "font-semibold text-primary"
    } else {
        "font-semibold text-destructive"
    };
    let error_class = if editing {
        "text-destructive text-xs mt-1.5 hidden"
    } else {
        "text-destructive text-xs mt-1.5"
    };

    let attrs = Attrs::new()
        .set("class", "space-y-3")
        .data("controller", "split-transaction")
        .data("split_transaction_total_value", &total)
        .data("split_transaction_currency_value", &currency)
        .data("turbo_frame", "_top");
    let method = if editing { "patch" } else { "post" };
    let url = format!("/transactions/{}/split", entry.id);
    let form = FormBuilder::bare().form_with(&url, method, &attrs, |_| {
        let cancel = Button::new()
            .text(&t("splits.new.cancel"))
            .variant("outline")
            .attr("type", "button")
            .data("action", "click->DS--dialog#close")
            .render();
        let submit = Button::new()
            .text(&t(if editing { "splits.edit.submit" } else { "splits.new.submit" }))
            .variant("primary")
            .attr("type", "submit")
            .data("split_transaction_target", "submitButton")
            .render();
        Html(format!(
            "<div data-split-transaction-target=\"rowsContainer\" class=\"space-y-3\">{rows}</div>\
             <template data-split-transaction-target=\"rowTemplate\">{template}</template>\
             <button type=\"button\" class=\"flex items-center justify-center gap-1.5 w-full py-2 text-sm font-medium text-secondary hover:text-primary border border-dashed border-secondary hover:border-primary rounded-lg transition-colors\" data-action=\"click-&gt;split-transaction#addRow\">{plus}{add_row}</button>\
             <div data-split-transaction-target=\"remainingContainer\" class=\"{remaining_classes}\">\
             <div class=\"flex items-center justify-between\"><span class=\"text-secondary font-medium\">{remaining}</span>\
             <span data-split-transaction-target=\"remaining\" class=\"{remaining_value_class}\">{total}</span></div>\
             <p data-split-transaction-target=\"error\" class=\"{error_class}\">{must_match}</p></div>\
             <div class=\"flex justify-end gap-3 pt-4 border-t border-primary\">{cancel}{submit}</div>",
            plus = Icon::new("plus").size("sm").render(),
            add_row = escape(&t("splits.new.add_row")),
            remaining = escape(&t("splits.new.remaining")),
            must_match = escape(&t("splits.new.amounts_must_match")),
        ))
    });
    Dialog::new()
        .header(DialogHeader::new().content(header))
        .body(form)
        .render()
}
