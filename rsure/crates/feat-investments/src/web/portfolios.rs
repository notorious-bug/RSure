//! `PortfoliosController` (Sure's app/controllers/portfolios_controller.rb): the family-wide investment
//! hub and the preferences of its sections.
//!
//! Single user, so the family is the signed-in user's and there is no sharing scope. The preview gate
//! runs before the period is read, so a request the gate turns away never saves its `period` as the
//! user's default (Sure's `before_action` order).

pub mod views;

use std::collections::HashMap;

use analytics::investment_statement::{InvestmentAccount, InvestmentStatement, Position};
use analytics::scope::FamilyScope;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html as HtmlResponse, IntoResponse, Response};
use axum::routing::{get, patch};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppError;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::{AccountableType, Family, SectionNamespace, User};
use kernel::money::Money;
use kernel::period::{Period, PeriodContext, PeriodParams};
use serde_json::Value;
use ui::html::Html;
use ui::i18n::t;
use ui::layouts::{Layout, Page};
use uuid::Uuid;

use crate::investment::portfolio_sections::{Section, SectionRegistry};
use crate::web::holdings::family_today;
use views::{AccountCard, HoldingRowView, PositionView, SectionView, SortState};

/// `Portfolio::SectionRegistry::KEYS`: the built-in section keys the preferences endpoint accepts.
const SECTION_KEYS: [&str; 2] = ["holdings", "accounts"];
/// `InvestmentStatement::HOLDINGS_SORT_KEYS` and `HOLDINGS_SORT_DIRECTIONS`.
const HOLDINGS_SORT_KEYS: [&str; 5] = ["value", "weight", "return", "day_change", "name"];
const HOLDINGS_SORT_DIRECTIONS: [&str; 2] = ["asc", "desc"];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/portfolio", get(show))
        .route("/portfolio/update_preferences", patch(update_preferences))
}

fn internal<E: std::error::Error + Send + Sync + 'static>(error: E) -> AppError {
    AppError(anyhow::Error::new(error))
}

/// `require_preview_features!`: an alert and a redirect home for a user without the preview flag.
/// `None` lets the request on.
fn preview_gate(current: &CurrentUser, jar: &SignedCookieJar) -> Option<Response> {
    if current.user.preferences().preview_features_enabled() {
        return None;
    }
    let jar = flash::set(jar.clone(), &Flash::alert(t("preview.not_enabled")));
    Some((jar, redirect("/")).into_response())
}

fn redirect(path: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, path.to_string())]).into_response()
}

/// `Periodable#set_period`: the period the request asks for. A valid `period` param is saved as the
/// user's default, the one write this reads.
async fn resolve_period(
    db: &Db,
    current: &CurrentUser,
    params: &HashMap<String, String>,
    today: chrono::NaiveDate,
) -> Result<Period, AppError> {
    let param = |name: &str| params.get(name).map(String::as_str);
    let wants_all_time = param("period").or(Some(current.user.default_period.as_str()))
        == Some("all_time")
        && param("start_date").is_none();

    let mut context = PeriodContext {
        today,
        month_start_day: u32::try_from(current.family.month_start_day).unwrap_or(1),
        ..Default::default()
    };
    if wants_all_time {
        context.earliest_activity_date = Family::earliest_activity_date(db, current.family.id)
            .await
            .map_err(internal)?;
        context.oldest_entry_date = Some(
            Family::oldest_entry_date(db, current.family.id, today)
                .await
                .map_err(internal)?,
        );
    }
    let selection = Period::from_params(
        &PeriodParams {
            start_date: param("start_date"),
            end_date: param("end_date"),
            period: param("period"),
            default_period: Some(current.user.default_period.as_str()),
        },
        &context,
    );
    if let Some(key) = selection.persist_default.as_deref() {
        User::set_default_period(db, current.user.id, key)
            .await
            .map_err(internal)?;
    }
    Ok(selection.period)
}

/// `GET /portfolio`.
async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    if let Some(response) = preview_gate(&current, &jar) {
        return Ok(response);
    }
    let db = &state.db;
    let family_id = current.family.id;
    let today = family_today(&current.family);
    // The period is read, and so saved, before any section; no section reads it yet.
    let _period = resolve_period(db, &current, &params, today).await?;

    let scope = FamilyScope::load(db, family_id, today)
        .await
        .map_err(internal)?;
    let statement = crate::holding::investment_statement(db.clone(), scope);

    // The holdings sort state, reduced to the statement's whitelists so nothing else reaches a link.
    let sort = params
        .get("sort")
        .map(String::as_str)
        .filter(|sort| HOLDINGS_SORT_KEYS.contains(sort));
    let dir = params
        .get("dir")
        .map(String::as_str)
        .filter(|dir| HOLDINGS_SORT_DIRECTIONS.contains(dir));

    let cards = account_cards(db, family_id, &statement).await?;
    if cards.is_empty() {
        let body = views::page(views::empty_state());
        return Ok(page_response(&state, &current, jar, body).await);
    }

    let sort_state = SortState {
        sort: sort.unwrap_or("value").to_string(),
        dir: dir.unwrap_or("desc").to_string(),
    };
    let rows = holdings_rows(db, &statement, sort.unwrap_or(""), dir.unwrap_or("")).await?;

    let user = &current.user;
    let built_in = vec![
        Section {
            key: "holdings".to_string(),
            title: "portfolios.sections.holdings".to_string(),
            partial: "portfolios/holdings".to_string(),
            locals: (),
            visible: !rows.is_empty(),
            collapsible: true,
        },
        Section {
            key: "accounts".to_string(),
            title: "portfolios.sections.accounts".to_string(),
            partial: "portfolios/accounts".to_string(),
            locals: (),
            visible: !cards.is_empty(),
            collapsible: true,
        },
    ];
    let saved = user
        .preferences()
        .section_order(SectionNamespace::Portfolio);
    let registry = SectionRegistry::new(built_in, &saved, vec![]);

    let holdings_body = views::holdings(&rows, &sort_state);
    let accounts_body = views::accounts(&cards);
    let mut sections: Vec<SectionView> = Vec::new();
    for section in registry.sections() {
        if !section.visible {
            continue;
        }
        let (key, title, body) = if section.key == "holdings" {
            (
                "holdings",
                "portfolios.sections.holdings",
                holdings_body.clone(),
            )
        } else {
            (
                "accounts",
                "portfolios.sections.accounts",
                accounts_body.clone(),
            )
        };
        sections.push(SectionView {
            key,
            title,
            collapsed: user
                .preferences()
                .section_collapsed(SectionNamespace::Portfolio, key),
            body,
        });
    }

    let body = views::page(views::reorderable_sections(&sections));
    Ok(page_response(&state, &current, jar, body).await)
}

/// The application layout around the hub, with the flash the last response left (`layout` default).
async fn page_response(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    body: Html,
) -> Response {
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(state, current)
        .await
        .path("/portfolio")
        .flash(&notice);
    let mut page = Page::new(body).title(&t("portfolios.show.title"));
    page.page_title = Some(t("portfolios.show.title"));
    let html = layout.application(&page);
    (jar, (StatusCode::OK, HtmlResponse(html.0))).into_response()
}

/// The investment accounts the cards show, in name order (case-insensitive, id breaking ties).
async fn account_cards(
    db: &Db,
    family_id: Uuid,
    statement: &InvestmentStatement,
) -> Result<Vec<AccountCard>, AppError> {
    let mut accounts: Vec<InvestmentAccount> = statement
        .investment_accounts()
        .await
        .map_err(internal)?
        .as_ref()
        .clone();
    accounts.sort_by(|a, b| {
        let name =
            |account: &InvestmentAccount| account.name.clone().unwrap_or_default().to_lowercase();
        name(a).cmp(&name(b)).then_with(|| a.id.cmp(&b.id))
    });

    let kinds: HashMap<Uuid, (String, Option<String>)> =
        sqlx::query_as::<_, (Uuid, String, Option<String>)>(
            "SELECT a.id, a.accountable_type, i.subtype FROM accounts a \
             LEFT JOIN investments i ON i.id = a.accountable_id AND a.accountable_type = 'Investment' \
             WHERE a.family_id = $1",
        )
        .bind(family_id)
        .fetch_all(db)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|(id, kind, subtype)| (id, (kind, subtype)))
        .collect();

    Ok(accounts
        .into_iter()
        .map(|account| {
            // Crypto accounts have no accountable type in v1 (see `AccountableType`), so their card
            // reads the investment label of their (absent) subtype.
            let (_kind, subtype) = kinds.get(&account.id).cloned().unwrap_or_default();
            AccountCard {
                id: account.id,
                name: account.name.clone().unwrap_or_default(),
                subtype_label: feat_accounts::accountable::short_subtype_label(
                    AccountableType::Investment,
                    subtype.as_deref(),
                ),
                balance: Money::new(account.balance, &account.currency),
            }
        })
        .collect())
}

/// The holdings table's rows, each with the positions it rolls up.
async fn holdings_rows(
    db: &Db,
    statement: &InvestmentStatement,
    sort: &str,
    dir: &str,
) -> Result<Vec<HoldingRowView>, AppError> {
    let rows = statement
        .holdings_table_rows(sort, dir)
        .await
        .map_err(internal)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let positions = statement.current_holdings().await.map_err(internal)?;
    let names = account_names(db, &positions).await?;
    let mut by_security: HashMap<Uuid, Vec<PositionView>> = HashMap::new();
    for position in positions.iter() {
        by_security
            .entry(position.security.id)
            .or_default()
            .push(position_view(position, &names));
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let positions = by_security.remove(&row.security.id).unwrap_or_default();
            HoldingRowView { row, positions }
        })
        .collect())
}

fn position_view(position: &Position, names: &HashMap<Uuid, String>) -> PositionView {
    PositionView {
        holding_id: position.holding.id,
        account_name: names
            .get(&position.holding.account_id)
            .cloned()
            .unwrap_or_default(),
        qty: position.holding.qty,
        crypto: position.security.is_crypto(),
        avg_cost: position
            .avg_cost()
            .map(|cost| Money::new(cost, &position.holding.currency)),
        amount: position.amount_money(),
    }
}

/// The names of the accounts the positions sit in, read once for the page.
async fn account_names(db: &Db, positions: &[Position]) -> Result<HashMap<Uuid, String>, AppError> {
    let ids: Vec<Uuid> = positions.iter().map(|p| p.holding.account_id).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Option<String>)> =
        sqlx::query_as("SELECT id, name FROM accounts WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(db)
            .await
            .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect())
}

/// `PATCH /portfolio/update_preferences`: saves the order and collapsed set of the portfolio's
/// sections. Only the registry's own keys are stored; a body whose `preferences` is not an object is
/// refused.
async fn update_preferences(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    body: Bytes,
) -> Result<Response, AppError> {
    if let Some(response) = preview_gate(&current, &jar) {
        return Ok(response);
    }
    let Some(preferences) = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|json| json.get("preferences").cloned())
        .filter(Value::is_object)
    else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };

    // An order must be an array and collapsed flags an object; within them only the registry's keys
    // survive, and a repeated key is kept once, at its first place.
    let order = preferences
        .get("portfolio_section_order")
        .and_then(Value::as_array)
        .map(|items| {
            let mut kept: Vec<String> = Vec::new();
            for item in items {
                let key = match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                if SECTION_KEYS.contains(&key.as_str()) && !kept.contains(&key) {
                    kept.push(key);
                }
            }
            Value::Array(kept.into_iter().map(Value::String).collect())
        });
    let collapsed = preferences
        .get("portfolio_collapsed_sections")
        .and_then(Value::as_object)
        .map(|flags| {
            Value::Object(
                flags
                    .iter()
                    .filter(|(key, _)| SECTION_KEYS.contains(&key.as_str()))
                    .map(|(key, flag)| (key.clone(), flag.clone()))
                    .collect(),
            )
        });

    User::update_section_preferences(
        &state.db,
        current.user.id,
        SectionNamespace::Portfolio,
        order.as_ref(),
        collapsed.as_ref(),
    )
    .await
    .map_err(internal)?;
    Ok(StatusCode::OK.into_response())
}
