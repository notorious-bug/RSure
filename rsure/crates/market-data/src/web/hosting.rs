//! The market data and sync parts of the Hosting settings page.
//!
//! Ports `Settings::HostingsController` (`show`, `update`, `reset_market_data`) and the
//! `_sync_settings` and `_danger_zone_settings` partials. RSure is single-user and self-hosted, so
//! Sure's instance-wide checks (super admin, self-hosting guard, instance settings manager) have no
//! counterpart: any signed-in user may save these settings and reset market data.

use std::collections::HashMap;

use anyhow::Result;
use askama::Template;
use axum::Router;
use axum::extract::{Form, State};
use axum::response::{Html as HtmlResponse, IntoResponse, Redirect, Response};
use axum::routing::{delete, get};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::db::Db;
use kernel::models::Settings;
use serde_json::json;
use ui::ds::button::Button;
use ui::forms::FormBuilder;
use ui::helpers::CustomConfirm;
use ui::html::Html;
use ui::i18n::{t, t_or};
use ui::layouts::{Layout, Page};

const PATH: &str = "/settings/hosting";
const RESET_MARKET_DATA_PATH: &str = "/settings/hosting/reset_market_data";

/// The form fields of the rows this page renders (`setting[...]` in Sure's form).
const AUTO_SYNC_ENABLED: &str = "setting[auto_sync_enabled]";
const AUTO_SYNC_TIME: &str = "setting[auto_sync_time]";
const MARKET_DATA_SYNC_ENABLED: &str = "setting[market_data_sync_enabled]";
const MARKET_DATA_SYNC_TIME: &str = "setting[market_data_sync_time]";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(show).patch(update).put(update))
        .route(RESET_MARKET_DATA_PATH, delete(reset_market_data))
}

/// Outcome of queueing a market data reset (`MarketDataResetJob.enqueue_once`).
///
/// TEMPORARY SHIM: task I owns `market_data::jobs::{enqueue_reset, ResetEnqueue}`. Once it lands,
/// delete this enum and `enqueue_reset` below and import the jobs module's items instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetEnqueue {
    Queued,
    AlreadyQueued,
    Failed,
}

/// TEMPORARY SHIM for `market_data::jobs::enqueue_reset`; always reports `Queued` and enqueues nothing.
pub async fn enqueue_reset(_db: &Db) -> Result<ResetEnqueue> {
    Ok(ResetEnqueue::Queued)
}

/// `flash[:notice]` or `flash[:alert]` for a queued reset, as `MarketDataResetsController` reports it.
pub fn reset_flash(outcome: ResetEnqueue) -> Flash {
    match outcome {
        ResetEnqueue::Queued => {
            Flash::notice(t("settings.hostings.reset_market_data.market_data_reset"))
        }
        ResetEnqueue::AlreadyQueued => Flash::notice(t(
            "settings.hostings.reset_market_data.market_data_reset_already_queued",
        )),
        ResetEnqueue::Failed => Flash::alert(t(
            "settings.hostings.reset_market_data.market_data_reset_failed",
        )),
    }
}

/// `Setting.valid_auto_sync_time?`: `H:MM` or `HH:MM` with the hour at most 23 and the minute two
/// digits at most 59, after stripping surrounding whitespace.
fn valid_sync_time(value: &str) -> bool {
    let Some((hour, minute)) = value.trim().split_once(':') else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let hour_ok = (1..=2).contains(&hour.len())
        && digits(hour)
        && hour.parse::<u8>().is_ok_and(|hour| hour <= 23);
    let minute_ok = minute.len() == 2
        && digits(minute)
        && minute.parse::<u8>().is_ok_and(|minute| minute <= 59);
    hour_ok && minute_ok
}

/// `Current.family&.timezone.presence || "UTC"`.
fn current_timezone(current: &CurrentUser) -> &str {
    current
        .family
        .timezone
        .as_deref()
        .filter(|timezone| !timezone.trim().is_empty())
        .unwrap_or("UTC")
}

#[derive(Template)]
#[template(path = "settings/hostings/show.html")]
struct ShowPage {
    csrf_token: String,
    sync_title: String,
    sync: SyncSettings,
    danger_title: String,
    danger: DangerZone,
}

/// `_sync_settings.html.erb`: the two daily schedules, each a toggle and a time.
struct SyncSettings {
    auto_sync_enabled: bool,
    auto_sync_time: String,
    auto_sync_toggle: Html,
    auto_sync_label: String,
    auto_sync_description: String,
    auto_sync_time_label: String,
    auto_sync_time_description: String,
    market_data_sync_enabled: bool,
    market_data_sync_time: String,
    market_data_sync_toggle: Html,
    market_data_sync_label: String,
    market_data_sync_description: String,
    market_data_sync_time_label: String,
    market_data_sync_time_description: String,
}

/// `_danger_zone_settings.html.erb`, reduced to the reset: a provider is always configured in RSure
/// (Frankfurter and Yahoo Finance need no key), so the reset is always offered.
struct DangerZone {
    heading: String,
    warning: String,
    button: Html,
}

fn toggle(form: &FormBuilder, method: &str, checked: bool) -> Html {
    form.toggle(method, checked)
        .data("auto_submit_form_target", "auto")
        .render()
}

async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    let db = &state.db;
    let auto_sync_enabled = Settings::auto_sync_enabled(db).await?;
    let market_data_sync_enabled = Settings::market_data_sync_enabled(db).await?;
    let setting = FormBuilder::new("setting");
    let label = |key: &str, fallback: &str| {
        t_or(&format!("settings.hostings.sync_settings.{key}"), fallback)
    };

    let reset_confirm = CustomConfirm::new()
        .title(&t("settings.hostings.show.confirm_reset_market_data.title"))
        .body(&t("settings.hostings.show.confirm_reset_market_data.body"))
        .btn_text(&t("settings.hostings.show.reset_market_data"))
        .destructive(true)
        .to_data_attribute()
        .to_string();
    let reset_button = Button::new()
        .variant("destructive")
        .text(&t("settings.hostings.show.reset_market_data"))
        .href(RESET_MARKET_DATA_PATH)
        .method("delete")
        .class("w-full md:w-auto")
        .confirm(&reset_confirm)
        .render();

    let body = ShowPage {
        csrf_token: current.csrf_token(&state.config.secret_key_base),
        sync_title: t("settings.hostings.show.sync_settings"),
        sync: SyncSettings {
            auto_sync_enabled,
            auto_sync_time: Settings::auto_sync_time(db).await?,
            auto_sync_toggle: toggle(&setting, "auto_sync_enabled", auto_sync_enabled),
            auto_sync_label: label("auto_sync_label", "Enable automatic sync"),
            auto_sync_description: label(
                "auto_sync_description",
                "When enabled, all accounts will be automatically synced daily at the specified time.",
            ),
            auto_sync_time_label: label("auto_sync_time_label", "Sync time (HH:MM)"),
            auto_sync_time_description: label(
                "auto_sync_time_description",
                "Specify the time of day when automatic sync should occur.",
            ),
            market_data_sync_enabled,
            market_data_sync_time: Settings::market_data_sync_time(db).await?,
            market_data_sync_toggle: toggle(
                &setting,
                "market_data_sync_enabled",
                market_data_sync_enabled,
            ),
            market_data_sync_label: label("market_data_sync_label", "Enable daily market data import"),
            market_data_sync_description: label(
                "market_data_sync_description",
                "When enabled, security prices are imported automatically once a day (Monday-Friday) at the specified time.",
            ),
            market_data_sync_time_label: label("market_data_sync_time_label", "Market data import time (HH:MM)"),
            market_data_sync_time_description: label(
                "market_data_sync_time_description",
                "Specify the time of day when the daily security price import should run — e.g. shortly after your primary exchange closes.",
            ),
        },
        danger_title: t("settings.hostings.show.danger_zone"),
        danger: DangerZone {
            heading: t("settings.hostings.show.reset_market_data"),
            warning: t("settings.hostings.show.reset_market_data_warning"),
            button: reset_button,
        },
    }
    .render()?;

    Ok(page(&state, &current, jar, body).await)
}

/// Wraps a settings body in the settings layout, showing the flash the last response left, as
/// `feat-settings` does for its pages.
async fn page(
    state: &AppState,
    current: &CurrentUser,
    jar: SignedCookieJar,
    body: String,
) -> Response {
    let title = t("settings.hostings.show.title");
    let (jar, notice) = flash::take(jar);
    let mut layout = Layout::for_request(state, current)
        .await
        .path(PATH)
        .flash(&notice);
    if let Some(user) = layout.user.as_mut() {
        user.menu.settings_path = "/settings/profile".into();
    }
    let mut page = Page::new(Html::raw(body)).title(&title);
    page.page_title = Some(title.clone());
    page.breadcrumbs = vec![
        (t_or("breadcrumbs.home", "Home"), Some("/".into())),
        (title, None),
    ];
    (jar, HtmlResponse(layout.settings(&page).0)).into_response()
}

fn redirect_with_flash(jar: SignedCookieJar, flash: &Flash) -> Response {
    (flash::set(jar, flash), Redirect::to(PATH)).into_response()
}

/// `Settings::HostingsController#update`, for the fields this page renders. Sure writes each setting
/// in turn and stops at the first invalid time, so a valid toggle sent with an invalid time still saves.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    // Repeated keys (a hidden "0" then a checkbox "1") resolve to the last value, as in Rails.
    let form: HashMap<String, String> = fields.into_iter().collect();
    let db = &state.db;
    let timezone = current_timezone(&current);

    if let Some(enabled) = form.get(AUTO_SYNC_ENABLED) {
        Settings::set(db, "auto_sync_enabled", json!(enabled == "1")).await?;
    }
    if let Some(time) = form.get(AUTO_SYNC_TIME) {
        if !valid_sync_time(time) {
            return Ok(redirect_with_flash(
                jar,
                &Flash::alert(t("settings.hostings.update.invalid_sync_time")),
            ));
        }
        Settings::set(db, "auto_sync_time", json!(time)).await?;
        Settings::set(db, "auto_sync_timezone", json!(timezone)).await?;
    }

    if let Some(enabled) = form.get(MARKET_DATA_SYNC_ENABLED) {
        Settings::set(db, "market_data_sync_enabled", json!(enabled == "1")).await?;
    }
    if let Some(time) = form.get(MARKET_DATA_SYNC_TIME) {
        if !valid_sync_time(time) {
            return Ok(redirect_with_flash(
                jar,
                &Flash::alert(t("settings.hostings.update.invalid_sync_time")),
            ));
        }
        Settings::set(db, "market_data_sync_time", json!(time)).await?;
        Settings::set(db, "market_data_sync_timezone", json!(timezone)).await?;
    }

    Ok(redirect_with_flash(
        jar,
        &Flash::notice(t("settings.hostings.update.success")),
    ))
}

/// `Settings::HostingsController#reset_market_data`.
async fn reset_market_data(State(state): State<AppState>, jar: SignedCookieJar) -> Response {
    let outcome = match enqueue_reset(&state.db).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(error = %error, "market data reset could not be queued");
            ResetEnqueue::Failed
        }
    };
    redirect_with_flash(jar, &reset_flash(outcome))
}
