//! Sure's `transactions#new` and `transactions#create`: the expense and income form. The fields
//! keep Sure's names (`entry[name]`, `entry[amount]`, `entry[nature]`, …).

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::NaiveDate;
use feat_taxonomy::models::{category, merchant, tag};
use feat_taxonomy::pickers::{CategorySelect, MerchantSelect, TagSelect};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::models::TransactionKind;
use kernel::money::Money;
use kernel::period::today_in;
use rust_decimal::Decimal;
use ui::combobox::Combobox;
use ui::forms::FormBuilder;
use ui::html::Html;
use ui::i18n::t;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::service::{self, Nature, NewTransaction};

/// The submitted form as ordered pairs, as WS-10 reads it.
pub type Fields = Vec<(String, String)>;

fn field<'a>(fields: &'a Fields, key: &str) -> &'a str {
    fields
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.trim())
        .unwrap_or("")
}

/// What the form shows. Values are kept as typed so a 422 re-renders them.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub name: String,
    pub date: String,
    pub amount: String,
    pub nature: Nature,
    pub currency: String,
    pub account_id: String,
    pub category_id: String,
    pub merchant_id: String,
    pub tag_ids: Option<Vec<String>>,
    pub notes: String,
    pub excluded: bool,
}

impl Draft {
    /// The blank form: today in the family's time zone, the family's currency, an outflow.
    pub fn new_for(timezone: Option<&str>, currency: Option<&str>) -> Self {
        Self {
            name: String::new(),
            date: today_in(timezone.unwrap_or("")).to_string(),
            amount: String::new(),
            nature: Nature::Outflow,
            currency: currency.unwrap_or("USD").to_string(),
            account_id: String::new(),
            category_id: String::new(),
            merchant_id: String::new(),
            tag_ids: None,
            notes: String::new(),
            excluded: false,
        }
    }

    /// Reads `entry[...]` from the submitted fields. Missing values stay empty.
    pub fn from_fields(fields: &Fields) -> Self {
        let tag_field = "entry[entryable_attributes][tag_ids][]";
        let tag_ids = fields
            .iter()
            .filter(|(key, _)| key == tag_field)
            .map(|(_, value)| value.trim().to_owned())
            .collect::<Vec<_>>();
        Self {
            name: field(fields, "entry[name]").to_string(),
            date: field(fields, "entry[date]").to_string(),
            amount: field(fields, "entry[amount]").to_string(),
            nature: if field(fields, "entry[nature]") == "inflow" {
                Nature::Inflow
            } else {
                Nature::Outflow
            },
            currency: field(fields, "entry[currency]").to_string(),
            account_id: field(fields, "entry[account_id]").to_string(),
            category_id: field(fields, "entry[entryable_attributes][category_id]").to_string(),
            merchant_id: field(fields, "entry[entryable_attributes][merchant_id]").to_string(),
            tag_ids: (!tag_ids.is_empty()).then_some(tag_ids),
            notes: field(fields, "entry[notes]").to_string(),
            excluded: field(fields, "entry[excluded]") == "1",
        }
    }
}

fn invalid_message(label: &str) -> String {
    format!("{label} {}", t("errors.messages.invalid"))
}

fn blank_message(label: &str) -> String {
    format!("{label} {}", t("errors.messages.blank"))
}

struct ValidatedTransaction {
    input: NewTransaction,
    tag_ids: Option<Vec<Uuid>>,
}

/// Checks the draft the way Sure's model validations do, and returns the input for the service.
/// The inner `Err` carries the messages to show; the outer `Err` is a database failure.
async fn validate(
    state: &AppState,
    family_id: Uuid,
    draft: &Draft,
) -> anyhow::Result<Result<ValidatedTransaction, Vec<String>>> {
    let mut errors = Vec::new();

    let name = draft.name.trim().to_string();
    if name.is_empty() {
        errors.push(blank_message(&t("transactions.form.description")));
    }

    let date = NaiveDate::parse_from_str(&draft.date, "%Y-%m-%d").ok();
    if date.is_none() {
        errors.push(blank_message(&t("transactions.form.date")));
    }

    let amount = Decimal::from_str_exact(&draft.amount).ok();
    if amount.is_none() {
        errors.push(blank_message(&t("transactions.form.amount")));
    }

    let currency = draft.currency.trim().to_uppercase();
    let currency_known = !currency.is_empty() && Money::try_new(Decimal::ZERO, &currency).is_ok();
    if !currency_known {
        errors.push(blank_message(&t("transactions.form.currency")));
    }

    let account_id = draft.account_id.parse::<Uuid>().ok();
    let account_owned = match account_id {
        Some(id) => sqlx::query_scalar::<_, i64>(
            "SELECT 1::bigint FROM accounts WHERE id = $1 AND family_id = $2",
        )
        .bind(id)
        .bind(family_id)
        .fetch_optional(&state.db)
        .await?
        .is_some(),
        None => false,
    };
    if !account_owned {
        errors.push(blank_message(&t("transactions.form.account")));
    }

    let category_id = optional_owned(
        state,
        "SELECT 1::bigint FROM categories WHERE id = $1 AND family_id = $2",
        family_id,
        &draft.category_id,
        &mut errors,
        &t("transactions.form.category_label"),
    )
    .await?;
    let merchant_id = optional_owned(
        state,
        "SELECT 1::bigint FROM merchants WHERE id = $1 AND family_id = $2",
        family_id,
        &draft.merchant_id,
        &mut errors,
        &t("transactions.form.merchant_label"),
    )
    .await?;

    let tag_ids = if let Some(values) = &draft.tag_ids {
        let ids = values
            .iter()
            .filter(|value| !value.is_empty())
            .map(|value| Uuid::parse_str(value))
            .collect::<Result<std::collections::BTreeSet<_>, _>>();
        match ids {
            Ok(ids) => {
                let ids: Vec<_> = ids.into_iter().collect();
                let owned: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM tags WHERE family_id = $1 AND id = ANY($2)",
                )
                .bind(family_id)
                .bind(&ids)
                .fetch_one(&state.db)
                .await?;
                if owned != ids.len() as i64 {
                    errors.push(invalid_message(&t("transactions.form.tags_label")));
                }
                Some(ids)
            }
            Err(_) => {
                errors.push(invalid_message(&t("transactions.form.tags_label")));
                None
            }
        }
    } else {
        None
    };

    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    Ok(Ok(ValidatedTransaction {
        input: NewTransaction {
            account_id: account_id.expect("validated above"),
            name,
            date: date.expect("validated above"),
            amount: amount.expect("validated above"),
            nature: draft.nature,
            currency,
            kind: TransactionKind::Standard,
            category_id,
            merchant_id,
            notes: Some(draft.notes.trim().to_string()).filter(|n| !n.is_empty()),
            excluded: draft.excluded,
        },
        tag_ids,
    }))
}

/// A category or merchant id from the form. Blank means none; an id that is not one of the
/// family's rows is an error, as Sure's association check would reject it.
async fn optional_owned(
    state: &AppState,
    owned_sql: &'static str,
    family_id: Uuid,
    value: &str,
    errors: &mut Vec<String>,
    label: &str,
) -> anyhow::Result<Option<Uuid>> {
    if value.is_empty() {
        return Ok(None);
    }
    let Ok(id) = value.parse::<Uuid>() else {
        errors.push(blank_message(label));
        return Ok(None);
    };
    let found: Option<i64> = sqlx::query_scalar(owned_sql)
        .bind(id)
        .bind(family_id)
        .fetch_optional(&state.db)
        .await?;
    if found.is_none() {
        errors.push(blank_message(label));
        return Ok(None);
    }
    Ok(Some(id))
}

fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

pub async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    let (jar, flash) = flash::take(jar);
    let draft = Draft::new_for(
        current.family.timezone.as_deref(),
        current.family.currency.as_deref(),
    );
    let response = render(
        &state,
        &current,
        &draft,
        Target::New,
        Vec::new(),
        StatusCode::OK,
        &flash,
    )
    .await?;
    Ok((jar, response).into_response())
}

pub async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let draft = Draft::from_fields(&fields);
    match validate(&state, current.family.id, &draft).await? {
        Ok(ValidatedTransaction { input, tag_ids }) => {
            let account_id = input.account_id;
            service::create_transaction_with_tags(
                &state,
                current.family.id,
                input,
                tag_ids.as_deref().unwrap_or_default(),
            )
            .await?;
            let jar = flash::set(jar, &Flash::notice(t("transactions.create.created")));
            Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
        }
        Err(errors) => {
            render(
                &state,
                &current,
                &draft,
                Target::New,
                errors,
                StatusCode::UNPROCESSABLE_ENTITY,
                &Flash::default(),
            )
            .await
        }
    }
}

/// A transaction of the family as the form shows it, with its account. `None` when the entry is
/// not a transaction of the family (another family's entry is not found).
async fn load_draft(
    state: &AppState,
    family_id: Uuid,
    entry_id: Uuid,
) -> anyhow::Result<Option<(Uuid, Draft)>> {
    let row: Option<StoredRow> = sqlx::query_as(
        "SELECT e.account_id, e.name, e.date, e.amount, e.currency, e.notes, e.excluded, \
           t.category_id, t.merchant_id, ARRAY(
               SELECT g.tag_id FROM taggings g JOIN tags ON tags.id = g.tag_id
               WHERE g.taggable_type = 'Transaction' AND g.taggable_id = t.id
                   AND tags.family_id = a.family_id ORDER BY g.tag_id
           ) AS tag_ids \
         FROM entries e \
         JOIN accounts a ON a.id = e.account_id \
         JOIN transactions t ON t.id = e.entryable_id \
         WHERE e.id = $1 AND a.family_id = $2 AND e.entryable_type = 'Transaction'",
    )
    .bind(entry_id)
    .bind(family_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let draft = Draft {
        name: row.name,
        date: row.date.map(|d| d.to_string()).unwrap_or_default(),
        // The column keeps four decimal places; the form shows the figure the user typed.
        amount: row.amount.abs().normalize().to_string(),
        nature: if row.amount < Decimal::ZERO {
            Nature::Inflow
        } else {
            Nature::Outflow
        },
        currency: row.currency.unwrap_or_default(),
        account_id: row.account_id.to_string(),
        category_id: row.category_id.map(|id| id.to_string()).unwrap_or_default(),
        merchant_id: row.merchant_id.map(|id| id.to_string()).unwrap_or_default(),
        tag_ids: Some(row.tag_ids.iter().map(Uuid::to_string).collect()),
        notes: row.notes.unwrap_or_default(),
        excluded: row.excluded,
    };
    Ok(Some((row.account_id, draft)))
}

#[derive(sqlx::FromRow)]
struct StoredRow {
    account_id: Uuid,
    name: String,
    date: Option<NaiveDate>,
    amount: Decimal,
    currency: Option<String>,
    notes: Option<String>,
    excluded: bool,
    category_id: Option<Uuid>,
    merchant_id: Option<Uuid>,
    tag_ids: Vec<Uuid>,
}

/// `GET /transactions/:id`: the form filled with the stored transaction.
pub async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let (jar, flash) = flash::take(jar);
    let Some((_, draft)) = load_draft(&state, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let response = render(
        &state,
        &current,
        &draft,
        Target::Edit(id),
        Vec::new(),
        StatusCode::OK,
        &flash,
    )
    .await?;
    Ok((jar, response).into_response())
}

/// `PATCH /transactions/:id`. The account cannot change: the service keeps the entry in its
/// account, so a different account is a validation error.
pub async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Form(fields): Form<Fields>,
) -> Result<Response, kernel::AppError> {
    let Some((stored_account, _)) = load_draft(&state, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let draft = Draft::from_fields(&fields);
    let outcome = validate(&state, current.family.id, &draft).await?;
    let errors = match outcome {
        Ok(ValidatedTransaction { input, tag_ids }) if input.account_id == stored_account => {
            match service::update_transaction_with_tags(
                &state,
                current.family.id,
                id,
                input,
                tag_ids.as_deref(),
            )
            .await
            {
                Ok(()) => {
                    let jar = flash::set(jar, &Flash::notice(t("transactions.update.updated")));
                    return Ok(
                        (jar, redirect(&format!("/accounts/{stored_account}"))).into_response()
                    );
                }
                // A rule of Sure's entry validations: shown on the form like any other error.
                Err(error) => match error.downcast::<service::Invalid>() {
                    Ok(invalid) => vec![invalid.to_string()],
                    Err(error) => return Err(error.into()),
                },
            }
        }
        Ok(_) => vec![format!(
            "{} {}",
            t("transactions.form.account"),
            t("errors.messages.invalid")
        )],
        Err(errors) => errors,
    };
    render(
        &state,
        &current,
        &draft,
        Target::Edit(id),
        errors,
        StatusCode::UNPROCESSABLE_ENTITY,
        &Flash::default(),
    )
    .await
}

/// `DELETE /transactions/:id`, then back to the account.
pub async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some((account_id, _)) = load_draft(&state, current.family.id, id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    match service::delete_transaction(&state, current.family.id, id).await {
        Ok(()) => {
            let jar = flash::set(jar, &Flash::notice(t("entries.destroy.success")));
            Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
        }
        // `rescue Entry::SplitPartTransferredError`.
        Err(error) if error.is::<service::SplitPartTransferred>() => {
            let jar = flash::set(
                jar,
                &Flash::alert(t("account.entries.destroy.part_transferred")),
            );
            Ok((jar, redirect(&format!("/accounts/{account_id}"))).into_response())
        }
        // A part of a split goes only with its split.
        Err(error) if error.is::<service::SplitPartDeletion>() => {
            Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response())
        }
        Err(error) => Err(error.into()),
    }
}

/// Which form the page shows: a new transaction or an edit of one.
#[derive(Clone, Copy)]
enum Target {
    New,
    Edit(Uuid),
}

struct SelectOption {
    value: String,
    label: String,
    selected: bool,
}

async fn render(
    state: &AppState,
    current: &CurrentUser,
    draft: &Draft,
    target: Target,
    errors: Vec<String>,
    status: StatusCode,
    flash: &Flash,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let (title, action, editing) = match target {
        Target::New => (
            t("transactions.new.new_transaction"),
            "/transactions".to_string(),
            false,
        ),
        Target::Edit(id) => (
            t("transactions.form.details"),
            format!("/transactions/{id}"),
            true,
        ),
    };
    let accounts: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, name FROM accounts WHERE family_id = $1 AND status IN ('active', 'draft') \
         ORDER BY name",
    )
    .bind(family_id)
    .fetch_all(&state.db)
    .await?;
    let accounts = accounts
        .into_iter()
        .map(|(id, name)| SelectOption {
            value: id.to_string(),
            selected: id.to_string() == draft.account_id,
            label: name,
        })
        .collect();

    let form = FormBuilder::new("entry[entryable_attributes]");
    let none = t("transactions.form.none");
    let categories = category::list_by_hierarchy(&state.db, family_id)
        .await
        .map_err(anyhow::Error::from)?;
    let merchants = merchant::list(&state.db, family_id)
        .await
        .map_err(anyhow::Error::from)?;
    let tags = tag::list(&state.db, family_id)
        .await
        .map_err(anyhow::Error::from)?;
    let selected_tags = draft
        .tag_ids
        .iter()
        .flatten()
        .filter_map(|id| id.parse().ok())
        .collect();
    let mut tag_picker = TagSelect::new(&form, tags, selected_tags);
    if let Target::Edit(id) = target {
        tag_picker = tag_picker
            .auto_submit(true)
            .update_url(&format!("/transactions/{id}/tags"));
    }
    let (sections, split_part) = match target {
        Target::Edit(id) => transaction_sections(state, family_id, id).await?,
        Target::New => (String::new(), false),
    };
    let view = NewView {
        title,
        action,
        editing,
        csrf_token: ui::context::csrf_token().unwrap_or_default(),
        errors,
        name: draft.name.clone(),
        name_suggestions: if !editing && draft.name.is_empty() {
            Combobox::new(
                &FormBuilder::new("entry"),
                "name",
                "/transactions/name_suggestions",
            )
            .label(&t("transactions.form.description"))
            .placeholder(&t("transactions.form.description_placeholder"))
            .required()
            .name_when_new("entry[name]")
            .render()
            .0
        } else {
            String::new()
        },
        date: draft.date.clone(),
        amount: draft.amount.clone(),
        currency: draft.currency.clone(),
        notes: draft.notes.clone(),
        excluded: draft.excluded,
        expense_selected: draft.nature == Nature::Outflow,
        income_selected: draft.nature == Nature::Inflow,
        accounts,
        category: CategorySelect::new(&form, categories)
            .selected_id(draft.category_id.parse().ok())
            .blank_label(&none)
            .locked(current.family.categories_locked)
            .render()
            .0,
        merchant: MerchantSelect::new(
            &form,
            "merchant_id",
            merchants,
            draft.merchant_id.parse().ok(),
        )
        .label(&t("transactions.form.merchant_label"))
        .include_blank(&none)
        .render()
        .0,
        tags: tag_picker.render().0,
        labels: Labels::load(),
        sections,
        split_part,
    };
    let body = view.render().unwrap_or_default();

    let layout = Layout::for_request(state, current)
        .await
        .path("/transactions/new")
        .flash(flash);
    let page = Page::new(Html::raw(body))
        .title(&t("transactions.new.new_transaction"))
        .breadcrumbs(&[("Home", Some("/")), ("Transactions", Some("/transactions"))]);
    let response = HtmlResponse(layout.application(&page).0).into_response();
    Ok((status, response).into_response())
}

/// The attachments and split sections of a stored transaction, and whether it is a split part.
/// `id` is the entry's id.
async fn transaction_sections(
    state: &AppState,
    family_id: Uuid,
    id: Uuid,
) -> Result<(String, bool), kernel::AppError> {
    let mut conn = state.db.acquire().await?;
    let transaction_id: Uuid = sqlx::query_scalar(
        "SELECT entryable_id FROM entries WHERE id = $1 AND entryable_type = 'Transaction'",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    let sections =
        feat_splits::sections::transaction_sections(&mut conn, family_id, id, transaction_id)
            .await
            .map_err(anyhow::Error::from)?;
    Ok((sections.html.0, sections.split.child))
}

/// The labels the form template shows, looked up once per render.
struct Labels {
    account: String,
    amount: String,
    date: String,
    description: String,
    expense: String,
    income: String,
    notes: String,
    submit: String,
    excluded: String,
    delete: String,
}

impl Labels {
    fn load() -> Self {
        Self {
            account: t("transactions.form.account"),
            amount: t("transactions.form.amount"),
            date: t("transactions.form.date"),
            description: t("transactions.form.description"),
            expense: t("transactions.form.expense"),
            income: t("transactions.form.income"),
            notes: t("transactions.form.note_label"),
            submit: t("transactions.form.submit"),
            excluded: t("transactions.show.exclude"),
            delete: t("transactions.show.delete_title"),
        }
    }
}

#[derive(Template)]
#[template(path = "transactions/new.html")]
struct NewView {
    title: String,
    action: String,
    editing: bool,
    csrf_token: String,
    errors: Vec<String>,
    name: String,
    name_suggestions: String,
    date: String,
    amount: String,
    currency: String,
    notes: String,
    excluded: bool,
    expense_selected: bool,
    income_selected: bool,
    accounts: Vec<SelectOption>,
    category: String,
    merchant: String,
    tags: String,
    labels: Labels,
    /// The attachments and split sections under the form, for a stored transaction.
    sections: String,
    /// A part of a split cannot be deleted on its own.
    split_part: bool,
}
