//! The account set-up screens: choosing which IBKR accounts to create or link, and linking one to an
//! existing manual investment account. Ports `IbkrItemsController` `select_accounts`,
//! `setup_accounts`, `complete_account_setup`, `select_existing_account` and `link_existing_account`,
//! and the `setup_accounts` and `select_existing_account` views.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::{NaiveDateTime, Utc};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::Account;
use kernel::money::Money;
use kernel::sync;
use uuid::Uuid;

use super::items::{form_value, not_found, owned_item, present, request_sync_unless_running};
use super::{ACCOUNTS_PATH, PROVIDERS_PATH, Tx, queries, turbo};
use crate::models::IbkrAccount;
use crate::models::IbkrItem;
use crate::models::account as ibkr_account;
use crate::models::item;
use ui::ds::button::Button;
use ui::ds::link::Link;
use ui::ds::overlays::Dialog;
use ui::forms::FormBuilder;
use ui::html::{Attrs, Html, escape};
use ui::i18n::t;
use ui::layouts::{Layout, Page};

/// `GET /ibkr_items/select_accounts`: opens the connection to set up (`ibkr_item_id`, or the first
/// one that is configured), or tells the modal that none is configured.
pub async fn select_accounts(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    let mut conn = db.acquire().await?;
    let active: Vec<IbkrItem> = item::ordered(&mut conn, family_id)
        .await?
        .into_iter()
        .filter(|item| item.scheduled_for_deletion != Some(true))
        .collect();
    drop(conn);

    let chosen = match query.get("ibkr_item_id").filter(|id| !id.is_empty()) {
        Some(id) => active.iter().find(|item| item.id.to_string() == *id),
        None => active
            .iter()
            .find(|item| item.credentials_configured())
            .or(active.first()),
    };

    let Some(chosen) = chosen else {
        let message = t("ibkr_items.select_accounts.not_configured");
        let flash = Flash::alert(message);
        let jar = kernel::auth::flash::set(jar, &flash);
        if let Some(frame) = headers.get("turbo-frame").and_then(|v| v.to_str().ok()) {
            let body = format!(
                "<turbo-frame id=\"{}\">{}</turbo-frame>",
                escape(frame),
                turbo::redirect(PROVIDERS_PATH)
            );
            return Ok((
                jar,
                [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                body,
            )
                .into_response());
        }
        return Ok(turbo::redirect_to(PROVIDERS_PATH, StatusCode::FOUND));
    };

    Ok(turbo::redirect_to(
        &format!("/ibkr_items/{}/setup_accounts", chosen.id),
        StatusCode::FOUND,
    ))
}

/// `GET /ibkr_items/:id/setup_accounts`: the dialog that lists the item's accounts, with the
/// accounts that are not set up yet selected.
pub async fn setup_accounts(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    let Some(item) = owned_item(db, family_id, id).await? else {
        return Ok(not_found());
    };

    let mut conn = db.acquire().await?;
    let ibkr_accounts = queries::ibkr_accounts(&mut conn, id).await?;
    let mut linked = Vec::new();
    let mut unlinked = Vec::new();
    for account in ibkr_accounts {
        match ibkr_account::current_account(&mut conn, account.id).await? {
            Some(rsure_account) => linked.push((account, rsure_account)),
            None => unlinked.push(account),
        }
    }
    let no_accounts = linked.is_empty() && unlinked.is_empty();

    let latest = queries::latest_sync_status(&mut conn, id).await?;
    let should_sync = latest.as_deref() != Some("completed");
    let mut syncing = queries::syncing(&mut conn, id).await?;
    if no_accounts && !syncing && should_sync {
        drop(conn);
        sync::request_item(db, crate::syncer::KIND, id, None).await?;
        syncing = true;
    } else {
        drop(conn);
    }

    let mut conn = db.acquire().await?;
    let linkable = queries::linkable_investment_accounts(&mut conn, family_id).await?;
    let last_synced_at = queries::last_synced_at(&mut conn, id).await?;
    drop(conn);

    let waiting_for_sync = no_accounts && syncing;
    let no_accounts_found = no_accounts && !syncing && last_synced_at.is_some();
    let body = SetupBody {
        body_html: setup_body_html(
            &item,
            &linked,
            &unlinked,
            &linkable,
            waiting_for_sync,
            no_accounts_found,
        ),
    }
    .render()?;

    if headers.contains_key("turbo-frame") {
        return Ok(body.into_response());
    }
    let title = t("ibkr_items.setup_accounts.page_title");
    let layout = Layout::for_request(&state, &current).await;
    let mut page = Page::new(Html::raw(body)).title(&title);
    page.page_title = Some(title);
    Ok(layout.application(&page).0.into_response())
}

#[derive(Template)]
#[template(path = "ibkr_items/setup_accounts.html")]
struct SetupBody {
    body_html: String,
}

/// The dialog body: waiting, nothing found, or the forms for the accounts.
fn setup_body_html(
    item: &IbkrItem,
    linked: &[(IbkrAccount, Account)],
    unlinked: &[IbkrAccount],
    linkable: &[Account],
    waiting_for_sync: bool,
    no_accounts_found: bool,
) -> String {
    let tx = Tx;
    let cancel = Link::new()
        .text(&tx.get("ibkr_items.setup_accounts.buttons.cancel"))
        .variant("secondary")
        .href(ACCOUNTS_PATH)
        .frame("_top")
        .render();
    let body = if waiting_for_sync {
        format!(
            "<div id=\"ibkr-sync-spinner\" class=\"flex flex-col items-center justify-center py-6 space-y-3\">\
               <p class=\"text-secondary text-center\">{}</p></div>\
             <div class=\"flex gap-3 justify-center\">{}{}</div>",
            escape(&tx.get("ibkr_items.setup_accounts.status.fetching_accounts")),
            Link::new()
                .text(&tx.get("ibkr_items.setup_accounts.buttons.refresh"))
                .variant("secondary")
                .icon("refresh-cw")
                .href(&format!("/ibkr_items/{}/setup_accounts", item.id))
                .frame("_top")
                .render()
                .0,
            cancel.0,
        )
    } else if no_accounts_found {
        format!(
            "<div class=\"no-accounts-found flex flex-col items-center justify-center py-6 space-y-3\">\
               <p class=\"text-primary text-center font-medium\">{}</p>\
               <p class=\"text-secondary text-center text-sm\">{}</p></div>\
             <div class=\"flex gap-3 justify-center\">{}</div>",
            escape(&tx.get("ibkr_items.setup_accounts.status.no_accounts_found_title")),
            escape(&tx.get("ibkr_items.setup_accounts.status.no_accounts_found_description")),
            Link::new()
                .text(&tx.get("ibkr_items.setup_accounts.buttons.back_to_settings"))
                .variant("secondary")
                .href(PROVIDERS_PATH)
                .frame("_top")
                .render()
                .0,
        )
    } else {
        let mut parts = String::new();
        if !unlinked.is_empty() {
            parts.push_str(&create_form_html(item.id, unlinked, &cancel.0));
        }
        if !unlinked.is_empty() && !linkable.is_empty() {
            parts.push_str(&link_existing_html(unlinked, linkable));
        }
        if !linked.is_empty() {
            parts.push_str(&linked_html(linked, unlinked.is_empty()));
        }
        parts
    };

    let info = format!(
        "<div class=\"bg-surface border border-primary p-4 rounded-lg\">\
           <p class=\"text-sm text-primary mb-2\"><strong>{title}</strong></p>\
           <ul class=\"text-xs text-secondary space-y-1 list-disc list-inside\">\
             <li>{item1}</li><li>{item2}</li><li>{item3}</li>\
           </ul>\
           <p class=\"text-xs text-warning mt-2\">{warning}</p>\
         </div>",
        title = escape(&tx.get("ibkr_items.setup_accounts.info_box.title")),
        item1 = escape(&tx.get("ibkr_items.setup_accounts.info_box.items.item_1")),
        item2 = escape(&tx.get("ibkr_items.setup_accounts.info_box.items.item_2")),
        item3 = escape(&tx.get("ibkr_items.setup_accounts.info_box.items.item_3")),
        warning = escape(&tx.get("ibkr_items.setup_accounts.info_box.warning")),
    );

    Dialog::new()
        .auto_open(true)
        .disable_frame()
        .header(
            ui::ds::overlays::DialogHeader::new()
                .title(&tx.get("ibkr_items.setup_accounts.dialog_title")),
        )
        .body(Html::raw(format!(
            "<div class=\"space-y-6\">{info}{body}</div>"
        )))
        .render()
        .0
}

/// The checkboxes that create one RSure account per selected IBKR account.
fn create_form_html(item_id: Uuid, unlinked: &[IbkrAccount], cancel: &str) -> String {
    let tx = Tx;
    let rows: String = unlinked
        .iter()
        .map(|account| {
            format!(
                "<div class=\"border border-primary rounded-lg p-4 hover:bg-surface transition-colors\">\
                   <div class=\"flex items-center gap-3\">\
                     <input type=\"checkbox\" id=\"account_{id}\" name=\"account_ids[]\" value=\"{id}\" checked class=\"cursor-pointer\">\
                     <label for=\"account_{id}\" class=\"flex-1 cursor-pointer\">\
                       <h4 class=\"font-medium text-primary\">{name}</h4>\
                       <p class=\"text-sm text-secondary\">{summary}</p>{ibkr_id}\
                     </label>\
                   </div>\
                 </div>",
                id = account.id,
                name = escape(&account_name(account)),
                summary = escape(&account_summary(account, &tx)),
                ibkr_id = account
                    .ibkr_account_id
                    .as_deref()
                    .filter(|id| present(id))
                    .map(|id| format!(
                        "<p class=\"text-xs text-secondary\">{}</p>",
                        escape(&tx.with("ibkr_items.setup_accounts.available_accounts.account_id", &[("account_id", id)]))
                    ))
                    .unwrap_or_default(),
            )
        })
        .collect();
    let submit = Button::new()
        .text(&tx.get("ibkr_items.setup_accounts.buttons.create_selected_accounts"))
        .variant("primary")
        .icon("plus")
        .class("flex-1")
        .render();
    format!(
        "<form action=\"/ibkr_items/{item}/complete_account_setup\" method=\"post\" data-turbo-frame=\"_top\">\
           <div class=\"space-y-4\"><h3 class=\"font-medium text-primary\">{available}</h3>{rows}</div>\
           <div class=\"flex gap-3 mt-6\">{submit}{cancel}</div>\
         </form>",
        item = item_id,
        available = escape(&tx.get("ibkr_items.setup_accounts.available_accounts.title")),
        submit = submit.0,
    )
}

/// The "link to an existing account" forms, one per unlinked IBKR account.
fn link_existing_html(unlinked: &[IbkrAccount], linkable: &[Account]) -> String {
    let tx = Tx;
    let options: String = linkable
        .iter()
        .map(|account| {
            format!(
                "<option value=\"{}\">{}</option>",
                account.id,
                escape(&tx.with(
                    "ibkr_items.setup_accounts.link_existing.manual_account_option",
                    &[
                        ("name", &account.name.clone().unwrap_or_default()),
                        (
                            "balance",
                            &money_text(
                                account.balance.unwrap_or_default(),
                                account.currency.as_deref()
                            )
                        ),
                    ],
                ))
            )
        })
        .collect();
    let forms: String = unlinked
        .iter()
        .map(|account| {
            format!(
                "<form action=\"/ibkr_items/link_existing_account\" method=\"post\" data-turbo-frame=\"_top\">\
                   <input type=\"hidden\" name=\"ibkr_account_id\" value=\"{id}\">\
                   <p class=\"text-xs text-primary mb-1\">{name}</p>\
                   <div class=\"flex items-center gap-2\">\
                     <select name=\"account_id\" class=\"bg-container border border-primary rounded px-2 py-1 text-sm text-primary flex-1 min-w-0\">\
                       <option value=\"\">{prompt}</option>{options}\
                     </select>\
                     {submit}\
                   </div>\
                 </form>",
                id = account.id,
                name = escape(&account_name(account)),
                prompt = escape(&tx.get("ibkr_items.setup_accounts.link_existing.select_prompt")),
                options = options,
                submit = Button::new()
                    .text(&tx.get("ibkr_items.setup_accounts.buttons.link"))
                    .variant("secondary")
                    .size("sm")
                    .render()
                    .0,
            )
        })
        .collect();
    format!(
        "<div class=\"border-t border-secondary pt-4 mt-2\">\
           <p class=\"text-xs text-secondary mb-3\">{}</p>\
           <div class=\"space-y-2\">{forms}</div>\
         </div>",
        escape(&tx.get("ibkr_items.setup_accounts.link_existing.description")),
    )
}

/// The accounts already set up, each linked to its RSure account.
fn linked_html(linked: &[(IbkrAccount, Account)], nothing_left: bool) -> String {
    let tx = Tx;
    let rows: String = linked
        .iter()
        .map(|(account, rsure)| {
            format!(
                "<div class=\"border border-success/20 bg-success/5 rounded-lg p-4 mb-2\">\
                   <h4 class=\"font-medium text-primary\">{name}</h4>\
                   <p class=\"text-sm text-secondary\">{linked_to}</p>\
                 </div>",
                name = escape(&account_name(account)),
                linked_to = tx.with(
                    "ibkr_items.setup_accounts.linked_accounts.linked_to_html",
                    &[(
                        "account",
                        &format!(
                            "<a class=\"link\" href=\"/accounts/{}\">{}</a>",
                            rsure.id,
                            escape(&rsure.name.clone().unwrap_or_default())
                        )
                    )],
                ),
            )
        })
        .collect();
    let done = if nothing_left {
        format!(
            "<div class=\"flex justify-end mt-4\">{}</div>",
            Link::new()
                .text(&tx.get("ibkr_items.setup_accounts.buttons.done"))
                .variant("primary")
                .href(ACCOUNTS_PATH)
                .frame("_top")
                .render()
                .0
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"{}\"><h3 class=\"font-medium text-primary mb-4\">{}</h3>{rows}{done}</div>",
        if nothing_left {
            ""
        } else {
            "border-t border-primary pt-6 mt-4"
        },
        escape(&tx.get("ibkr_items.setup_accounts.linked_accounts.title")),
    )
}

fn account_name(account: &IbkrAccount) -> String {
    account
        .name
        .clone()
        .filter(|name| present(name))
        .or_else(|| account.ibkr_account_id.clone())
        .unwrap_or_default()
}

fn account_summary(account: &IbkrAccount, tx: &Tx) -> String {
    tx.with(
        "ibkr_items.setup_accounts.available_accounts.account_summary",
        &[
            (
                "account_type",
                &tx.get("ibkr_items.setup_accounts.available_accounts.account_type_investment"),
            ),
            (
                "balance",
                &money_text(
                    account.current_balance.unwrap_or_default(),
                    account.currency.as_deref(),
                ),
            ),
        ],
    )
}

/// `number_to_currency` with the currency's symbol, in the currency's own format.
fn money_text(amount: rust_decimal::Decimal, currency: Option<&str>) -> String {
    Money::new(amount, currency.filter(|c| present(c)).unwrap_or("USD")).format()
}

/// `POST /ibkr_items/:id/complete_account_setup`: creates and links an RSure investment account for
/// each selected IBKR account that has none.
pub async fn complete_account_setup(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    let Some(item) = owned_item(db, family_id, id).await? else {
        return Ok(not_found());
    };

    let selected: Vec<String> = fields
        .iter()
        .filter(|(key, value)| key == "account_ids[]" && present(value))
        .map(|(_, value)| value.clone())
        .collect();
    let now = Utc::now().naive_utc();
    let mut created = 0usize;

    for raw_id in &selected {
        let Ok(ibkr_id) = Uuid::parse_str(raw_id) else {
            continue;
        };
        let mut conn = db.acquire().await?;
        let Some(ibkr) = queries::ibkr_accounts(&mut conn, id)
            .await?
            .into_iter()
            .find(|account| account.id == ibkr_id)
        else {
            continue;
        };
        drop(conn);

        let mut tx = db.begin().await?;
        sqlx::query("SELECT id FROM ibkr_accounts WHERE id = $1 FOR UPDATE")
            .bind(ibkr.id)
            .execute(&mut *tx)
            .await?;
        if ibkr_account::current_account(&mut tx, ibkr.id)
            .await?
            .is_some()
        {
            tx.rollback().await?;
            continue;
        }
        let account_id = match ibkr_account::create_from_ibkr_account(&mut tx, &item, &ibkr, now)
            .await
        {
            Ok(account_id) => account_id,
            Err(error) => {
                tx.rollback().await?;
                tracing::error!(%error, ibkr_account = %ibkr.id, "failed to create IBKR account");
                continue;
            }
        };
        tx.commit().await?;
        created += 1;

        let mut conn = db.acquire().await?;
        let Some(account) = queries::family_account(&mut conn, family_id, account_id).await? else {
            continue;
        };
        let reloaded = queries::ibkr_accounts(&mut conn, id)
            .await?
            .into_iter()
            .find(|row| row.id == ibkr.id)
            .unwrap_or(ibkr);
        drop(conn);
        if let Err(error) = crate::processor::process(db, &reloaded, &account, now).await {
            tracing::error!(%error, ibkr_account = %reloaded.id, "failed to process IBKR account after setup");
        }
    }

    let mut conn = db.acquire().await?;
    let unlinked = item::unlinked_accounts_count(&mut conn, id).await?;
    queries::set_pending_account_setup(&mut conn, id, unlinked > 0, now).await?;
    drop(conn);
    if created > 0 {
        request_sync_unless_running(db, id).await?;
    }

    let setup_path = format!("/ibkr_items/{id}/setup_accounts");
    if created > 0 {
        let message = t_count("ibkr_items.complete_account_setup.success", created);
        return Ok(turbo::redirect_with(
            jar,
            &Flash::notice(message),
            ACCOUNTS_PATH,
            StatusCode::SEE_OTHER,
        ));
    }
    let message = if selected.is_empty() {
        t("ibkr_items.complete_account_setup.none_selected")
    } else {
        t("ibkr_items.complete_account_setup.none_created")
    };
    Ok(turbo::redirect_with(
        jar,
        &Flash::alert(message),
        &setup_path,
        StatusCode::SEE_OTHER,
    ))
}

/// A pluralised translation with `count`.
fn t_count(key: &str, count: usize) -> String {
    ui::i18n::t_with(key, &[("count", &count)])
}

/// `GET /ibkr_items/select_existing_account`: the modal that lists the IBKR accounts not linked yet.
pub async fn select_existing_account(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    let Some(account_id) = query
        .get("account_id")
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Ok(not_found());
    };
    let item_id = query
        .get("ibkr_item_id")
        .filter(|id| !id.is_empty())
        .and_then(|id| Uuid::parse_str(id).ok());
    let mut conn = db.acquire().await?;
    let Some(account) = queries::family_account(&mut conn, family_id, account_id).await? else {
        return Ok(not_found());
    };
    let available = queries::unlinked_ibkr_accounts(&mut conn, family_id, item_id).await?;
    drop(conn);

    let body = select_existing_html(&account, &available)?;
    Ok(body.into_response())
}

#[derive(Template)]
#[template(path = "ibkr_items/select_existing_account.html")]
struct SelectExistingBody {
    body_html: String,
}

fn select_existing_html(
    account: &Account,
    available: &[IbkrAccount],
) -> Result<String, askama::Error> {
    let tx = Tx;
    let body = if available.is_empty() {
        format!(
            "<div class=\"p-4 text-sm text-secondary\"><p class=\"mb-2\">{}</p>\
               <ul class=\"list-disc list-inside space-y-1\"><li>{}</li><li>{}</li></ul></div>",
            escape(&tx.get("ibkr_items.select_existing_account.no_accounts_available")),
            escape(&tx.get("ibkr_items.select_existing_account.run_sync_hint")),
            escape(&tx.get("ibkr_items.select_existing_account.wait_for_sync")),
        )
    } else {
        let rows: String = available
            .iter()
            .map(|ibkr| {
                format!(
                    "<label class=\"flex items-center gap-3 p-2 rounded border border-secondary hover:border-primary cursor-pointer\">\
                       <input type=\"radio\" name=\"ibkr_account_id\" value=\"{id}\">\
                       <div class=\"flex flex-col\">\
                         <span class=\"text-sm text-primary font-medium\">{name}</span>\
                         <span class=\"text-xs text-secondary\">{currency} • {balance_label}: {balance}</span>\
                       </div>\
                     </label>",
                    id = ibkr.id,
                    name = escape(&account_name(ibkr)),
                    currency = escape(ibkr.currency.as_deref().unwrap_or_default()),
                    balance_label = escape(&tx.get("ibkr_items.select_existing_account.balance")),
                    balance = escape(&money_text(ibkr.current_balance.unwrap_or_default(), ibkr.currency.as_deref())),
                )
            })
            .collect();
        let form = FormBuilder::bare().form_with(
            "/ibkr_items/link_existing_account",
            "post",
            &Attrs::new()
                .data("turbo-frame", "_top")
                .set("class", "space-y-4"),
            |f| {
                Html(format!(
                    "{}<div class=\"space-y-2 max-h-64 overflow-auto\">{rows}</div>\
                     <div class=\"flex items-center justify-end gap-2\">{submit}{cancel}</div>",
                    ui::html::hidden_field_tag("account_id", &account.id.to_string()).0,
                    submit = f
                        .submit(&tx.get("ibkr_items.select_existing_account.link"))
                        .0,
                    cancel = Link::new()
                        .text(&tx.get("ibkr_items.select_existing_account.cancel"))
                        .variant("secondary")
                        .href(ACCOUNTS_PATH)
                        .frame("_top")
                        .render()
                        .0,
                ))
            },
        );
        form.0
    };
    let dialog = Dialog::new()
        .auto_open(true)
        .disable_frame()
        .header(
            ui::ds::overlays::DialogHeader::new()
                .title(&tx.get("ibkr_items.select_existing_account.title")),
        )
        .body(Html::raw(body))
        .render();
    SelectExistingBody {
        body_html: dialog.0,
    }
    .render()
}

/// `POST /ibkr_items/link_existing_account`: links an IBKR account to a manual investment account.
pub async fn link_existing_account(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let family_id = current.family.id;
    let db = &state.db;
    let account_id = form_value(&fields, "account_id").and_then(|id| Uuid::parse_str(&id).ok());
    let ibkr_id = form_value(&fields, "ibkr_account_id").and_then(|id| Uuid::parse_str(&id).ok());

    let mut conn = db.acquire().await?;
    let account = match account_id {
        Some(id) => queries::family_account(&mut conn, family_id, id).await?,
        None => None,
    };
    let ibkr = match ibkr_id {
        Some(id) => ibkr_account::find(&mut conn, family_id, id).await?,
        None => None,
    };
    let (Some(account), Some(ibkr)) = (account, ibkr) else {
        return Ok(turbo::redirect_with(
            jar,
            &Flash::alert(t("ibkr_items.link_existing_account.not_found")),
            PROVIDERS_PATH,
            StatusCode::FOUND,
        ));
    };
    let manual_investment = account.accountable_type.as_deref() == Some("Investment")
        && !queries::has_account_provider(&mut conn, account.id).await?
        && account.plaid_account_id.is_none()
        && account.simplefin_account_id.is_none();
    drop(conn);
    let account_path = format!("/accounts/{}", account.id);
    if !manual_investment {
        return Ok(turbo::redirect_with(
            jar,
            &Flash::alert(t("ibkr_items.link_existing_account.only_manual_investment")),
            &account_path,
            StatusCode::FOUND,
        ));
    }

    let now: NaiveDateTime = Utc::now().naive_utc();
    let mut tx = db.begin().await?;
    sqlx::query("SELECT id FROM ibkr_accounts WHERE id = $1 FOR UPDATE")
        .bind(ibkr.id)
        .execute(&mut *tx)
        .await?;
    if ibkr_account::current_account(&mut tx, ibkr.id)
        .await?
        .is_some()
    {
        tx.rollback().await?;
        return Ok(turbo::redirect_with(
            jar,
            &Flash::alert(t("ibkr_items.link_existing_account.already_linked")),
            &account_path,
            StatusCode::FOUND,
        ));
    }
    let linked =
        ibkr_account::ensure_account_provider(&mut tx, ibkr.id, Some(account.id), now).await;
    if let Err(error) = linked {
        tx.rollback().await?;
        tracing::error!(%error, "failed to link IBKR account");
        return Ok(turbo::redirect_with(
            jar,
            &Flash::alert(t("ibkr_items.link_existing_account.failed")),
            PROVIDERS_PATH,
            StatusCode::FOUND,
        ));
    }
    tx.commit().await?;

    if let Err(error) = crate::processor::process(db, &ibkr, &account, now).await {
        tracing::error!(%error, ibkr_account = %ibkr.id, "failed to process linked IBKR account");
    }
    request_sync_unless_running(db, ibkr.ibkr_item_id).await?;

    Ok(turbo::redirect_with(
        jar,
        &Flash::notice(t("ibkr_items.link_existing_account.success")),
        &account_path,
        StatusCode::SEE_OTHER,
    ))
}
