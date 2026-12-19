//! Profile, preferences and appearance screens.

use askama::Template;
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{Html as HtmlResponse, IntoResponse, Redirect, Response};
use axum::routing::{get, patch};
use axum_extra::extract::cookie::{Cookie, SignedCookieJar};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::models::{Role, UiLayout};
use std::collections::HashMap;
use ui::html::Html;
use ui::i18n::{t_or, t_with};
use ui::layouts::{Layout, Page};
use uuid::Uuid;

#[derive(Template)]
#[template(path = "settings/profile.html")]
struct ProfilePage {
    initials: String,
    first_name: String,
    last_name: String,
    email: String,
    pending_email_notice: Option<String>,
    email_field_label: String,
    user_id: String,
    csrf_token: String,
    first_name_label: String,
    last_name_label: String,
    email_label: String,
    save: String,
    danger_title: String,
    delete_label: String,
    confirm_delete: String,
    show_reset: bool,
    reset_label: String,
    reset_warning: String,
    confirm_reset: String,
    household: Html,
}

fn form_value<'a>(form: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    form.get(key).map(String::as_str)
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings/profile", get(profile))
        .route(
            "/settings/preferences",
            get(preferences).patch(update_preferences),
        )
        .route(
            "/settings/appearance",
            get(appearance).patch(update_appearance),
        )
        .route("/users/{id}", patch(update_user).delete(delete_user))
        .route(
            "/users/{id}/reset",
            axum::routing::delete(super::reset::reset),
        )
}

async fn render(
    state: &AppState,
    current: &CurrentUser,
    path: &str,
    section: &str,
    title: &str,
    body: String,
) -> Response {
    let mut layout = Layout::for_request(state, current).await.path(path);
    if let Some(user) = layout.user.as_mut() {
        user.menu.settings_path = "/settings/profile".into();
    }
    let mut page = Page::new(Html::raw(body)).title(title);
    page.page_title = Some(title.to_string());
    page.settings_nav = ui::layouts::settings_nav::settings_nav(section);
    HtmlResponse(layout.settings(&page).0).into_response()
}

/// The sections other crates add to the profile page, between the profile form and the danger
/// zone (the household members of WS-43). A failing section is logged and left out.
async fn profile_sections(
    state: &AppState,
    current: &CurrentUser,
    headers: &axum::http::HeaderMap,
) -> Html {
    let context = kernel::hooks::ProfileContext {
        family_id: current.family.id,
        user_id: current.user.id,
        base_url: request_base_url(headers),
    };
    let mut html = String::new();
    for rendered in state.hooks.render_profile_sections(state, &context).await {
        match rendered {
            Ok(section) => html.push_str(&section),
            Err(error) => tracing::error!(%error, "profile section failed to render"),
        }
    }
    Html::raw(html)
}

/// `scheme://host` of the request, behind a proxy as `X-Forwarded-Proto` says.
fn request_base_url(headers: &axum::http::HeaderMap) -> String {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let scheme = header("x-forwarded-proto")
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| matches!(*value, "http" | "https"))
        .unwrap_or("http");
    format!("{scheme}://{}", header("host").unwrap_or("localhost"))
}

async fn profile(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: axum::http::HeaderMap,
) -> Response {
    let household = profile_sections(&state, &current, &headers).await;
    let label =
        |key: &str, fallback: &str| t_or(&format!("settings.profiles.show.{key}"), fallback);
    let body = ProfilePage {
        initials: current.user.initials(),
        first_name: current
            .user
            .first_name
            .as_deref()
            .unwrap_or_default()
            .to_owned(),
        last_name: current
            .user
            .last_name
            .as_deref()
            .unwrap_or_default()
            .to_owned(),
        email: current.user.email.as_deref().unwrap_or_default().to_owned(),
        pending_email_notice: current.user.unconfirmed_email.as_ref().map(|pending| {
            let link = format!(
                "<a class=\"hover:underline text-secondary\" href=\"/users/{}/resend_confirmation_email\">{}</a>",
                current.user.id,
                ui::html::escape(&t_or(
                    "settings.profiles.show.resend_confirmation_link",
                    "request a new confirmation email",
                )),
            );
            t_with(
                "settings.profiles.show.unconfirmed_email_notice_html",
                &[
                    ("email", &ui::html::escape(pending.as_str())),
                    ("resend_link", &link),
                ],
            )
        }),
        email_field_label: t_or("settings.profiles.show.email", "Email"),
        user_id: current.user.id.to_string(),
        csrf_token: current.csrf_token(&state.config.secret_key_base),
        first_name_label: label("first_name", "First name"),
        last_name_label: label("last_name", "Last name"),
        email_label: label("email", "Email address"),
        save: label("save", "Save"),
        danger_title: label("danger_zone_title", "Danger zone"),
        delete_label: label("delete_account", "Delete account"),
        confirm_delete: label("confirm_delete.title", "Delete account?"),
        show_reset: matches!(current.user.role, Role::Admin | Role::SuperAdmin),
        reset_label: label("reset_account", "Reset account"),
        reset_warning: label(
            "reset_account_warning",
            "Resetting your account will delete all your accounts, categories, merchants, tags, and other data, but keep your user account intact.",
        ),
        confirm_reset: label("confirm_reset.title", "Reset account?"),
        household,
    }
    .render();
    let body = match body {
        Ok(body) => body,
        Err(error) => return kernel::AppError::from(error).into_response(),
    };
    render(
        &state,
        &current,
        "/settings/profile",
        "profile",
        &t_or("settings.profiles.show.page_title", "Profile"),
        body,
    )
    .await
}

const DATE_FORMATS: &[&str] = &[
    "%m-%d-%Y", "%d.%m.%Y", "%d-%m-%Y", "%Y-%m-%d", "%d/%m/%Y", "%Y/%m/%d", "%m/%d/%Y", "%e/%m/%Y",
    "%Y.%m.%d", "%Y%m%d", "%d %b %Y",
];

#[derive(Template)]
#[template(path = "settings/preferences.html")]
struct PreferencesPage {
    csrf_token: String,
    general: String,
    budget: String,
    transactions: String,
    fields: Vec<PreferenceField>,
    currency_choices: Vec<CurrencyChoice>,
    base_currency: String,
    manage_currencies: String,
    currency_search: String,
    no_currencies: String,
    all_currencies: Html,
    base_only: Html,
    month_start: i32,
    month_start_label: String,
    investment_contributions: bool,
    investment_label: String,
    submit: Html,
    features: Vec<FeatureSetting>,
}

struct CurrencyChoice {
    code: String,
    name: String,
    is_base: bool,
    checked: bool,
}

struct PreferenceField {
    name: &'static str,
    label: String,
    value: String,
    options: Vec<(String, String)>,
}

struct FeatureSetting {
    path: &'static str,
    field: &'static str,
    disable: bool,
    button: Html,
}

async fn preferences(State(state): State<AppState>, current: CurrentUser) -> Response {
    use kernel::localize::SUPPORTED_LOCALES;
    use kernel::money::Currency;
    use kernel::period::{Period, today_in};
    use ui::ds::button::Button;

    let family = &current.family;
    let user = &current.user;
    let label =
        |key: &str, fallback: &str| t_or(&format!("settings.preferences.show.{key}"), fallback);
    let field = |name, label: String, value: &str, options| PreferenceField {
        name,
        label,
        value: value.to_owned(),
        options,
    };
    let mut locales = vec![(String::new(), label("language_auto", "Browser language"))];
    locales.extend(
        SUPPORTED_LOCALES
            .into_iter()
            .map(|locale| (locale.into(), locale.into())),
    );
    let base_currency = family.currency.as_deref().unwrap_or("USD");
    let enabled_currencies = family.enabled_currencies.as_deref().unwrap_or(&[]);
    let currencies = Currency::as_options();
    let currency_choices = currencies
        .iter()
        .map(|currency| {
            let is_base = currency.iso_code == base_currency;
            CurrencyChoice {
                code: currency.iso_code.clone(),
                name: currency.name.clone(),
                is_base,
                checked: is_base || enabled_currencies.contains(&currency.iso_code),
            }
        })
        .collect();
    let currency_action = |text: &str, action: &str| {
        Button::new()
            .variant("ghost")
            .text(text)
            .attr("type", "button")
            .attr("data-action", action)
            .render()
    };
    let timezone = family.timezone.as_deref().unwrap_or("UTC");
    let today = today_in(timezone);
    let date_formats = DATE_FORMATS
        .iter()
        .map(|format| (format.to_string(), today.format(format).to_string()))
        .collect();
    let feature = |path, field, enabled, enable: &str, disable: &str| FeatureSetting {
        path,
        field,
        disable: enabled,
        button: Button::new()
            .variant("secondary")
            .text(if enabled { disable } else { enable })
            .attr("type", "submit")
            .render(),
    };
    let body = PreferencesPage {
        csrf_token: current.csrf_token(&state.config.secret_key_base),
        general: label("general_title", "General"),
        budget: label("budget_title", "Budget"),
        transactions: label("transactions_title", "Transactions"),
        fields: vec![
            field(
                "user[locale]",
                label("language", "Language"),
                user.locale.as_deref().unwrap_or(""),
                locales,
            ),
            field(
                "user[family_attributes][currency]",
                label("base_currency_label", "Currency"),
                base_currency,
                currencies
                    .iter()
                    .map(|currency| (currency.iso_code.clone(), currency.name.clone()))
                    .collect(),
            ),
            field(
                "user[family_attributes][date_format]",
                label("date_format", "Date format"),
                family.date_format.as_deref().unwrap_or("%Y-%m-%d"),
                date_formats,
            ),
            field(
                "user[family_attributes][timezone]",
                label("timezone", "Time zone"),
                timezone,
                vec![],
            ),
            field(
                "user[default_period]",
                label("default_period", "Default period"),
                &user.default_period,
                Period::key_options(),
            ),
        ],
        currency_choices,
        base_currency: base_currency.to_owned(),
        manage_currencies: label("manage_currencies", "Manage currencies"),
        currency_search: label("currency_search_placeholder", "Search currencies"),
        no_currencies: label("no_matching_currencies", "No matching currencies"),
        all_currencies: currency_action(
            &label("select_all_currencies", "Select all"),
            "currency-preferences#selectAll",
        ),
        base_only: currency_action(
            &label("select_base_only", "Base currency only"),
            "currency-preferences#selectBaseOnly",
        ),
        month_start: family.month_start_day,
        month_start_label: label("month_start_day", "Month start day"),
        investment_contributions: family.investment_contributions_as_spending,
        investment_label: label(
            "investment_contributions_as_spending",
            "Investment contributions as spending",
        ),
        submit: Button::new()
            .variant("primary")
            .text(&t_or("helpers.submit.update", "Save preferences"))
            .attr("type", "submit")
            .render(),
        features: vec![
            feature(
                "/auto_matches/update_settings",
                "auto_match_transfers_disabled",
                !family.auto_match_transfers_disabled,
                &label(
                    "enable_transfer_matching",
                    "Enable automatic transfer matching",
                ),
                &label(
                    "disable_transfer_matching",
                    "Disable automatic transfer matching",
                ),
            ),
            feature(
                "/recurring_transactions/update_settings",
                "recurring_transactions_disabled",
                !family.recurring_transactions_disabled,
                &label(
                    "enable_recurring_transactions",
                    "Enable recurring transactions",
                ),
                &label(
                    "disable_recurring_transactions",
                    "Disable recurring transactions",
                ),
            ),
        ],
    }
    .render();
    match body {
        Ok(body) => {
            render(
                &state,
                &current,
                "/settings/preferences",
                "preferences",
                &label("page_title", "Preferences"),
                body,
            )
            .await
        }
        Err(error) => kernel::AppError::from(error).into_response(),
    }
}

fn selected_currencies(
    fields: &[(String, String)],
    base_currency: &str,
) -> Result<Option<Vec<String>>, ()> {
    let mut submitted = fields
        .iter()
        .filter(|(name, _)| {
            matches!(
                name.as_str(),
                "user[family_attributes][enabled_currencies][]"
                    | "user[family_attributes][enabled_currencies]"
            )
        })
        .peekable();
    if submitted.peek().is_none() {
        return Ok(None);
    }

    let mut currencies = vec![base_currency.to_owned()];
    for (_, value) in submitted {
        for code in value
            .split(',')
            .map(str::trim)
            .filter(|code| !code.is_empty())
        {
            currencies.push(kernel::money::parse_currency(Some(code)).ok_or(())?);
        }
    }
    currencies.sort();
    currencies.dedup();
    Ok(Some(currencies))
}

async fn update_preferences(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let form: HashMap<_, _> = fields.iter().cloned().collect();
    let enabled =
        |key: &str| form_value(&form, key).is_some_and(|v| matches!(v, "1" | "true" | "on"));
    let currency = form_value(&form, "user[family_attributes][currency]")
        .unwrap_or(current.family.currency.as_deref().unwrap_or("USD"));
    let locale =
        form_value(&form, "user[locale]").unwrap_or(current.user.locale.as_deref().unwrap_or("en"));
    let date_format = form_value(&form, "user[family_attributes][date_format]")
        .unwrap_or(current.family.date_format.as_deref().unwrap_or("%Y-%m-%d"));
    let timezone = form_value(&form, "user[family_attributes][timezone]")
        .unwrap_or(current.family.timezone.as_deref().unwrap_or(""));
    if validate_onboarding_preferences(&state.db, currency, locale, date_format, timezone)
        .await
        .is_err()
    {
        return Ok(Redirect::to("/settings/preferences").into_response());
    }
    let currency =
        kernel::money::parse_currency(Some(currency)).unwrap_or_else(|| currency.to_string());
    let Ok(enabled_currencies) = selected_currencies(&fields, &currency) else {
        return Ok(Redirect::to("/settings/preferences").into_response());
    };
    let day = form_value(&form, "user[family_attributes][month_start_day]")
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|v| (1..=28).contains(v));
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE families SET currency = $2, date_format = $3, timezone = NULLIF($4, ''), month_start_day = COALESCE($5,month_start_day), investment_contributions_as_spending = COALESCE($6,investment_contributions_as_spending), enabled_currencies = COALESCE($7,enabled_currencies), updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
        .bind(current.family.id).bind(currency).bind(date_format).bind(timezone).bind(day)
        .bind((form.contains_key("save_budget") || form.contains_key("user[family_attributes][investment_contributions_as_spending]")).then(|| enabled("user[family_attributes][investment_contributions_as_spending]"))).bind(enabled_currencies)
        .execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE users SET locale = NULLIF($2, ''), updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(current.user.id)
    .bind(locale)
    .execute(&mut *tx)
    .await?;
    if let Some(period) = form_value(&form, "user[default_period]")
        .filter(|period| kernel::period::Period::valid_key(period))
    {
        sqlx::query("UPDATE users SET default_period = $2 WHERE id = $1")
            .bind(current.user.id)
            .bind(period)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/settings/preferences").into_response())
}

#[derive(askama::Template)]
#[template(path = "settings/appearance.html")]
struct AppearancePage {
    csrf_token: String,
    ui_layout: String,
    themes: Vec<AppearanceOption>,
    account_orders: Vec<AppearanceOption>,
    account_groups: Vec<AppearanceGroup>,
    dashboard_two_column: bool,
    disable_modal_click_outside: bool,
    show_split_grouped: bool,
    auto_generate_transaction_names: bool,
    admin: bool,
}

struct AppearanceOption {
    value: String,
    label: String,
    selected: bool,
}

struct AppearanceGroup {
    key: String,
    label: String,
    checked: bool,
}

async fn appearance(State(state): State<AppState>, current: CurrentUser) -> Response {
    let preference_bool = |key: &str| {
        current
            .user
            .preferences
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };
    let current_groups = current
        .user
        .preferences
        .get("always_expanded_account_groups")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    let groups = [
        ("depository", "Depository"),
        ("investment", "Investment"),
        ("crypto", "Crypto"),
        ("property", "Property"),
        ("vehicle", "Vehicle"),
        ("other_asset", "Other asset"),
        ("credit_card", "Credit card"),
        ("loan", "Loan"),
        ("other_liability", "Other liability"),
    ];
    let account_groups = groups
        .iter()
        .map(|(key, fallback)| AppearanceGroup {
            key: (*key).to_string(),
            label: t_or(&format!("accounts.types_plural.{key}"), fallback),
            checked: current_groups.contains(key),
        })
        .collect();
    let theme = current.user.theme.as_deref().unwrap_or("system");
    let themes = ["light", "dark", "system"]
        .iter()
        .map(|value| AppearanceOption {
            value: (*value).to_string(),
            label: t_or(&format!("settings.appearances.show.theme_{value}"), value),
            selected: theme == *value,
        })
        .collect();
    let order = current
        .user
        .default_account_order
        .as_deref()
        .unwrap_or("balance_desc");
    let order_options = [
        ("name_asc", "Name, ascending"),
        ("name_desc", "Name, descending"),
        ("balance_asc", "Balance, ascending"),
        ("balance_desc", "Balance, descending"),
        ("manual", "Manual"),
    ];
    let account_orders = order_options
        .iter()
        .map(|(value, fallback)| AppearanceOption {
            value: (*value).to_string(),
            label: t_or(
                &format!("settings.preferences.show.default_account_order_{value}"),
                fallback,
            ),
            selected: order == *value,
        })
        .collect();
    let body = AppearancePage {
        csrf_token: current.csrf_token(&state.config.secret_key_base),
        ui_layout: match current.user.ui_layout {
            Some(UiLayout::Intro) => "intro",
            _ => "dashboard",
        }
        .to_string(),
        themes,
        account_orders,
        account_groups,
        dashboard_two_column: preference_bool("dashboard_two_column"),
        disable_modal_click_outside: preference_bool("disable_modal_click_outside"),
        show_split_grouped: preference_bool("show_split_grouped"),
        auto_generate_transaction_names: current.family.auto_generate_transaction_names,
        admin: matches!(
            current.user.role,
            kernel::models::Role::Admin | kernel::models::Role::SuperAdmin
        ),
    }
    .render()
    .unwrap_or_default();
    render(
        &state,
        &current,
        "/settings/appearance",
        "appearance",
        &t_or("settings.appearances.show.page_title", "Appearance"),
        body,
    )
    .await
}

async fn update_appearance(
    State(state): State<AppState>,
    current: CurrentUser,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    let value = |key: &str| {
        pairs
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    let submitted = |key: &str| pairs.iter().any(|(name, _)| name == key);
    let truthy = |key: &str| {
        pairs
            .iter()
            .any(|(name, value)| name == key && matches!(value.as_str(), "1" | "true" | "on"))
    };
    let theme = value("user[theme]").filter(|v| ["light", "dark", "system"].contains(v));
    let order = value("user[default_account_order]").filter(|v| {
        [
            "name_asc",
            "name_desc",
            "balance_asc",
            "balance_desc",
            "manual",
        ]
        .contains(v)
    });
    let layout = value("user[ui_layout]").and_then(|v| match v {
        "dashboard" => Some(UiLayout::Dashboard),
        "intro" => Some(UiLayout::Intro),
        _ => None,
    });
    let groups_key = "user[account_groups][]";
    let valid_groups = [
        "depository",
        "investment",
        "crypto",
        "property",
        "vehicle",
        "other_asset",
        "credit_card",
        "loan",
        "other_liability",
    ];
    let mut tx = state.db.begin().await?;
    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT preferences FROM users WHERE id = $1 FOR UPDATE")
            .bind(current.user.id)
            .fetch_one(&mut *tx)
            .await?;
    let mut preferences = stored.as_object().cloned().unwrap_or_default();
    for (field, key) in [
        ("user[dashboard_two_column]", "dashboard_two_column"),
        (
            "user[disable_modal_click_outside]",
            "disable_modal_click_outside",
        ),
        ("user[show_split_grouped]", "show_split_grouped"),
    ] {
        if submitted(field) {
            preferences.insert(key.into(), serde_json::Value::Bool(truthy(field)));
        }
    }
    if submitted(groups_key) {
        let groups: Vec<String> = pairs
            .iter()
            .filter(|(name, value)| {
                name == groups_key && !value.is_empty() && valid_groups.contains(&value.as_str())
            })
            .map(|(_, value)| value.clone())
            .collect();
        preferences.insert(
            "always_expanded_account_groups".into(),
            serde_json::json!(groups),
        );
    }
    sqlx::query("UPDATE users SET theme = COALESCE($2, theme), default_account_order = COALESCE($3, default_account_order), ui_layout = COALESCE($4, ui_layout), preferences = $5, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
        .bind(current.user.id).bind(theme).bind(order).bind(layout).bind(serde_json::Value::Object(preferences)).execute(&mut *tx).await?;
    let family_toggle = "family[auto_generate_transaction_names]";
    if matches!(
        current.user.role,
        kernel::models::Role::Admin | kernel::models::Role::SuperAdmin
    ) && submitted(family_toggle)
    {
        sqlx::query("UPDATE families SET auto_generate_transaction_names = $2 WHERE id = $1")
            .bind(current.family.id)
            .bind(truthy(family_toggle))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to("/settings/appearance").into_response())
}

async fn update_user(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Path(id): Path<Uuid>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, kernel::AppError> {
    if id != current.user.id {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let form: HashMap<_, _> = fields.iter().cloned().collect();
    if let Some(new_email) = form_value(&form, "user[email]")
        && kernel::models::normalize_email(new_email)
            != current.user.email.as_deref().unwrap_or_default()
    {
        return Ok(crate::recovery::change_email(&state, &current, jar, new_email).await);
    }
    let family_key = |name: &str| format!("user[family_attributes][{name}]");
    let regional = ["currency", "locale", "date_format", "timezone"];
    let family_fields = ["name", "moniker", "country", "month_start_day"];
    let may_update_family = matches!(
        current.user.role,
        kernel::models::Role::Admin | kernel::models::Role::SuperAdmin
    );
    let currency = form_value(&form, &family_key("currency"));
    let base_currency = currency
        .or(current.family.currency.as_deref())
        .unwrap_or("USD");
    let enabled_currencies = if may_update_family {
        let Ok(value) = selected_currencies(&fields, base_currency) else {
            return Ok(Redirect::to("/settings/preferences").into_response());
        };
        value
    } else {
        None
    };
    let family_changed = may_update_family
        && (enabled_currencies.is_some()
            || regional
                .iter()
                .chain(&family_fields)
                .any(|field| form.contains_key(&family_key(field))));
    let locale = form_value(&form, &family_key("locale"));
    let date_format = form_value(&form, &family_key("date_format"));
    let timezone = form_value(&form, &family_key("timezone"));
    if family_changed
        && regional
            .iter()
            .any(|field| form.contains_key(&family_key(field)))
        && validate_onboarding_preferences(
            &state.db,
            currency.unwrap_or("USD"),
            locale.unwrap_or(""),
            date_format.unwrap_or("%Y-%m-%d"),
            timezone.unwrap_or(""),
        )
        .await
        .is_err()
    {
        return Ok(Redirect::to("/onboarding/preferences").into_response());
    }
    let mut tx = state.db.begin().await?;
    if family_changed {
        let month_start = form_value(&form, &family_key("month_start_day"))
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|day| (1..=28).contains(day));
        let moniker = form_value(&form, &family_key("moniker"))
            .filter(|value| ["Family", "Group"].contains(value));
        sqlx::query(
            "UPDATE families SET name = COALESCE($2,name), moniker = COALESCE($3,moniker),
               country = COALESCE($4,country), currency = COALESCE($5,currency),
               locale = COALESCE($6,locale), date_format = COALESCE($7,date_format),
               timezone = CASE WHEN $8::text IS NULL THEN timezone ELSE NULLIF($8,'') END,
               month_start_day = COALESCE($9,month_start_day), updated_at = $10,
               enabled_currencies = COALESCE($11, enabled_currencies)
             WHERE id = $1",
        )
        .bind(current.family.id)
        .bind(form_value(&form, &family_key("name")))
        .bind(moniker)
        .bind(form_value(&form, &family_key("country")))
        .bind(currency)
        .bind(locale)
        .bind(date_format)
        .bind(timezone)
        .bind(month_start)
        .bind(chrono::Utc::now().naive_utc())
        .bind(enabled_currencies)
        .execute(&mut *tx)
        .await?;
    }

    let name = |field| {
        form_value(&form, field)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(kernel::encryption::EncryptedText::from)
    };
    let theme = form_value(&form, "user[theme]")
        .filter(|theme| ["light", "dark", "system"].contains(theme));
    let period = form_value(&form, "user[default_period]")
        .filter(|period| kernel::period::Period::valid_key(period));
    let preferences_saved = form.contains_key("user[set_onboarding_preferences_at]");
    let completed = preferences_saved && form_value(&form, "user[redirect_to]") == Some("tools");
    let locale = preferences_saved
        .then(|| form_value(&form, &family_key("locale")))
        .flatten()
        .filter(|locale| kernel::localize::SUPPORTED_LOCALES.contains(locale));
    sqlx::query(
        "UPDATE users SET
           first_name = CASE WHEN $2 THEN $3 ELSE first_name END,
           last_name = CASE WHEN $4 THEN $5 ELSE last_name END,
           theme = COALESCE($6, theme),
           default_period = COALESCE($7, default_period),
           locale = COALESCE($8, locale),
           set_onboarding_preferences_at = CASE WHEN $9 THEN $11 ELSE set_onboarding_preferences_at END,
           onboarded_at = CASE WHEN $10 THEN $11 ELSE onboarded_at END,
           updated_at = $11
         WHERE id = $1 AND family_id = $12",
    )
    .bind(id)
    .bind(form.contains_key("user[first_name]"))
    .bind(name("user[first_name]"))
    .bind(form.contains_key("user[last_name]"))
    .bind(name("user[last_name]"))
    .bind(theme)
    .bind(period)
    .bind(locale)
    .bind(preferences_saved)
    .bind(completed)
    .bind(chrono::Utc::now().naive_utc())
    .bind(current.family.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let destination = match form_value(&form, "user[redirect_to]") {
        Some("onboarding_preferences") => "/onboarding/preferences",
        Some("tools" | "home") => "/",
        Some("preferences") => "/settings/preferences",
        Some("appearance") => "/settings/appearance",
        _ => "/settings/profile",
    };
    Ok(Redirect::to(destination).into_response())
}

async fn delete_user(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    if id != current.user.id {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let mut tx = state.db.begin().await?;
    if let Some(email) = current.user.email.as_deref() {
        let deactivated = email.replacen('@', &format!("-deactivated-{}@", Uuid::new_v4()), 1);
        sqlx::query("UPDATE users SET email = $2, active = false, sessions_count = 0, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
            .bind(id).bind(kernel::encryption::EncryptedEmail::new(deactivated)).execute(&mut *tx).await?;
    } else {
        sqlx::query("UPDATE users SET active = false, sessions_count = 0, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1")
            .bind(id).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let jar = jar.remove(
        Cookie::build(kernel::auth::SESSION_COOKIE)
            .path("/")
            .build(),
    );
    Ok((jar, Redirect::to("/sessions/new")).into_response())
}

/// Shared validation used by first-run preferences and the settings form.
pub(crate) async fn validate_onboarding_preferences(
    db: &kernel::db::Db,
    currency: &str,
    locale: &str,
    date_format: &str,
    timezone: &str,
) -> Result<(), ()> {
    let normalized_currency = kernel::money::parse_currency(Some(currency)).ok_or(())?;
    if currency != normalized_currency {
        return Err(());
    }
    if !locale.is_empty() && !kernel::localize::SUPPORTED_LOCALES.contains(&locale) {
        return Err(());
    }
    if !DATE_FORMATS.contains(&date_format) {
        return Err(());
    }
    let rails_timezone = include_str!("../../kernel/data/time_zone_mapping.txt")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .any(|(label, _)| label == timezone);
    if !timezone.is_empty() && !rails_timezone {
        let known_timezone: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)")
                .bind(timezone)
                .fetch_one(db)
                .await
                .map_err(|_| ())?;
        if !known_timezone {
            return Err(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{routes, validate_onboarding_preferences};
    use axum::{
        body::Body,
        http::{Request, header},
        response::IntoResponse,
    };
    use axum_extra::extract::cookie::SignedCookieJar;
    use chrono::Utc;
    use kernel::{
        auth::{cookie_key, session_cookie},
        models::Session,
        test_support::{self, identify},
    };
    use tower::ServiceExt;

    async fn signed_in_router() -> (test_support::TestDb, axum::Router, String, String) {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let state = test_support::app_state(&db);
        let session = Session::create(
            &db,
            identify("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .unwrap();
        let token = kernel::auth::csrf::token(&state.config.secret_key_base, session.id);
        let response = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id))
            .into_response();
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let router = kernel::auth::protect(ui::context::layer(routes(), &state), &state)
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                kernel::localize::localize,
            ))
            .with_state(state);
        (db, router, cookie, token)
    }

    async fn get(router: axum::Router, cookie: &str, path: &str) -> String {
        let response = router
            .oneshot(
                Request::get(path)
                    .header(header::COOKIE, cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        String::from_utf8(
            http_body_util::BodyExt::collect(response.into_body())
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn settings_pages_render_the_settings_navigation() {
        let (db, router, cookie, _token) = signed_in_router().await;
        assert!(
            validate_onboarding_preferences(&db, "NOPE", "en", "%Y-%m-%d", "")
                .await
                .is_err()
        );
        assert!(
            validate_onboarding_preferences(&db, "USD", "unsupported", "%Y-%m-%d", "")
                .await
                .is_err()
        );
        assert!(
            validate_onboarding_preferences(&db, "USD", "en", "invalid", "")
                .await
                .is_err()
        );
        for (path, title) in [
            ("/settings/profile", "Profile"),
            ("/settings/preferences", "Preferences"),
            ("/settings/appearance", "Appearance"),
        ] {
            let html = get(router.clone(), &cookie, path).await;
            assert!(html.contains(title), "{path}: {html}");
            assert!(html.contains("/settings/preferences"));
            assert!(html.contains("/settings/appearance"));
        }
    }
    #[tokio::test]
    async fn admin_reset_queues_a_job_that_clears_the_family_but_keeps_its_users() {
        let (db, router, cookie, token) = signed_in_router().await;
        let user_id = identify("family_admin");
        let family_id: uuid::Uuid = sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&*db)
            .await
            .unwrap();
        let count = |table: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM {table} WHERE family_id = '{family_id}'"
                )))
                .fetch_one(&db)
                .await
                .unwrap()
            }
        };
        assert!(count("accounts").await > 0);

        let page = get(router.clone(), &cookie, "/settings/profile").await;
        assert!(page.contains(&format!("/users/{user_id}/reset")), "{page}");

        let response = router
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/users/{user_id}/reset"))
                    .header(header::COOKIE, &cookie)
                    .header("x-csrf-token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
        let queued: i64 =
            sqlx::query_scalar("SELECT count(*) FROM rsure_jobs WHERE name = 'family_reset'")
                .fetch_one(&*db)
                .await
                .unwrap();
        assert_eq!(queued, 1);

        let users = count("users").await;
        crate::reset::reset_family(&db, family_id).await.unwrap();
        for table in [
            "accounts",
            "categories",
            "tags",
            "merchants",
            "budgets",
            "rules",
        ] {
            assert_eq!(count(table).await, 0, "{table}");
        }
        assert_eq!(count("users").await, users);
        for table in [
            "entries",
            "transactions",
            "balances",
            "holdings",
            "taggings",
        ] {
            let left: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                    .fetch_one(&*db)
                    .await
                    .unwrap();
            let other_family: i64 =
                sqlx::query_scalar("SELECT count(*) FROM accounts WHERE family_id <> $1")
                    .bind(family_id)
                    .fetch_one(&*db)
                    .await
                    .unwrap();
            if other_family == 0 {
                assert_eq!(left, 0, "{table}");
            }
        }
    }

    #[tokio::test]
    async fn user_profile_and_appearance_updates_persist() {
        let (db, router, cookie, token) = signed_in_router().await;
        let user_id = identify("family_admin");
        let form =
            format!("authenticity_token={token}&user%5Bfirst_name%5D=Sam&user%5Blast_name%5D=Sure");
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/users/{user_id}"))
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
        let form =
            format!("authenticity_token={token}&user%5Btheme%5D=dark&user%5Bui_layout%5D=intro");
        let response = router
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/settings/appearance")
                    .header(header::COOKIE, &cookie)
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(form))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
        let user: kernel::models::User = sqlx::query_as("SELECT * FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&*db)
            .await
            .unwrap();
        assert_eq!(user.first_name.as_deref(), Some("Sam"));
        assert_eq!(user.last_name.as_deref(), Some("Sure"));
        assert_eq!(user.theme.as_deref(), Some("dark"));
        assert_eq!(user.ui_layout, Some(kernel::models::UiLayout::Intro));
    }
}
