//! `SecuritiesController#index`: the options of the security combobox, as a Turbo Stream. The
//! options are `Security.search_provider`'s results, so a search for a listing the family has not
//! yet stored finds it at the provider. The option markup follows Sure's
//! `securities/_combobox_security` partial and the listbox that hotwire_combobox's
//! `async_combobox_options` appends to.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::i18n::{t_or, t_with};
use market_data::provider::Providers;
use market_data::search::{SearchResult, search_provider};
use serde::Deserialize;
use ui::html::escape;

use crate::security::ComboboxOption;
use crate::security::exchanges::exchange_name_for;

/// The combobox's search: Sure's `securities#index`, which searches providers only.
pub fn routes() -> Router<AppState> {
    Router::new().route("/securities", get(index))
}

#[derive(Debug, Deserialize)]
struct SearchParams {
    q: Option<String>,
    country_code: Option<String>,
    /// The combobox's field id, which the options are appended to (hotwire_combobox's `for_id`).
    for_id: Option<String>,
}

async fn index(
    State(state): State<AppState>,
    _current: CurrentUser,
    Query(params): Query<SearchParams>,
) -> Result<Response, kernel::AppError> {
    let country = params.country_code.as_deref().filter(|c| !c.is_empty());
    let providers = Providers::from_settings(&state.db).await?;
    let results = search_provider(
        &state.db,
        &providers,
        params.q.as_deref().unwrap_or(""),
        country,
        None,
    )
    .await?;
    let options: Vec<ComboboxOption> = results.iter().map(to_combobox_option).collect();
    let stream = async_combobox_options(params.for_id.as_deref().unwrap_or(""), &options);
    Ok((
        [(
            header::CONTENT_TYPE,
            "text/vnd.turbo-stream.html; charset=utf-8",
        )],
        stream,
    )
        .into_response())
}

/// `Security#to_combobox_option` for a search result.
fn to_combobox_option(result: &SearchResult) -> ComboboxOption {
    ComboboxOption {
        symbol: Some(result.ticker.clone()),
        name: result.name.clone(),
        logo_url: result.logo_url.clone(),
        exchange_operating_mic: result.exchange_operating_mic.clone(),
        country_code: result.country_code.clone(),
        price_provider: result.price_provider.clone(),
        currency: result.currency.clone(),
        isin: result.isin.clone(),
    }
}

/// `Security::ComboboxOption#to_combobox_display`, the text the combobox filters on.
fn to_combobox_display(option: &ComboboxOption) -> String {
    let symbol = option.symbol.clone().unwrap_or_default();
    let name = option.name.clone().unwrap_or_default();
    let exchange = exchange_name(option);
    t_with(
        "securities.combobox.display",
        &[
            ("symbol", &symbol),
            ("name", &name),
            ("exchange", &exchange),
        ],
    )
}

/// `Security.exchange_name_for`, empty without a MIC.
fn exchange_name(option: &ComboboxOption) -> String {
    exchange_name_for(option.exchange_operating_mic.as_deref()).unwrap_or_default()
}

/// hotwire_combobox's `async_combobox_options`: one `role=option` item per option, appended before
/// the listbox's pagination marker, and the pagination frame emptied so the listbox does not ask
/// for a next page. The value is `id` and the filtered text is `to_combobox_display`.
fn async_combobox_options(for_id: &str, options: &[ComboboxOption]) -> String {
    let for_id = escape(for_id);
    let mut items = String::new();
    for (index, option) in options.iter().enumerate() {
        let display = escape(&to_combobox_display(option));
        let value = escape(&option.id());
        items.push_str(&format!(
            "<li role=\"option\" id=\"{for_id}-hw-option-{index}\" class=\"hw-combobox__option\" \
             aria-selected=\"false\" data-value=\"{value}\" data-filterable-as=\"{display}\" \
             data-autocompletable-as=\"{display}\" data-action=\"click->hw-combobox#selectOnClick\">{}</li>",
            option_partial(option)
        ));
    }
    format!(
        "<turbo-stream action=\"before\" target=\"{for_id}__hw_combobox_pagination__wrapper\"><template>{items}</template></turbo-stream>\
         <turbo-stream action=\"replace\" target=\"{for_id}__hw_combobox_pagination\"><template><turbo-frame id=\"{for_id}__hw_combobox_pagination\"></turbo-frame></template></turbo-stream>"
    )
}

/// Sure's `securities/_combobox_security` partial: the logo, the name and exchange line, and the
/// currency and country on the right.
fn option_partial(option: &ComboboxOption) -> String {
    let mut html = String::from("<div class=\"flex items-center\">");
    if let Some(logo) = option.logo_url.as_deref().filter(|logo| !logo.is_empty()) {
        html.push_str(&format!(
            "<img src=\"{}\" alt=\"{}\" class=\"rounded-full h-8 w-8 inline-block mr-2\">",
            escape(logo),
            escape(&image_alt(logo))
        ));
    }
    let name = option
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .or(option.symbol.as_deref())
        .unwrap_or_default();
    let exchange_label = t_with(
        "securities.combobox.exchange_label",
        &[
            ("symbol", &option.symbol.clone().unwrap_or_default()),
            ("exchange", &exchange_name(option)),
        ],
    );
    html.push_str(&format!(
        "<div class=\"flex items-center justify-between w-full\">\
         <div class=\"flex flex-col\"><span class=\"text-sm font-medium\">{}</span>\
         <span class=\"text-xs text-secondary\">{}",
        escape(name),
        escape(&exchange_label)
    ));
    if let Some(isin) = option.isin.as_deref().filter(|isin| !isin.is_empty()) {
        html.push_str(&format!(
            "<span class=\"text-xs text-tertiary\">&middot; {}</span>",
            escape(isin)
        ));
    }
    if let Some(provider) = option
        .price_provider
        .as_deref()
        .filter(|provider| !provider.is_empty())
    {
        let label = t_or(
            &format!("securities.providers.{provider}"),
            &humanize(provider),
        );
        html.push_str(&format!(
            "<span class=\"text-xs text-tertiary\">&middot; {}</span>",
            escape(&label)
        ));
    }
    html.push_str("</span></div><div class=\"flex items-center gap-1.5\">");
    if let Some(currency) = option.currency.as_deref().filter(|c| !c.is_empty()) {
        html.push_str(&format!(
            "<span class=\"text-xs text-secondary bg-container-inset rounded-sm px-1.5 py-1\">{}</span>",
            escape(currency)
        ));
    }
    if let Some(country) = option.country_code.as_deref().filter(|c| !c.is_empty()) {
        let upper = escape(&country.to_uppercase());
        html.push_str(&format!(
            "<div class=\"flex items-center bg-container-inset rounded-sm px-1.5 py-1 gap-1\">\
             <img src=\"https://hatscripts.github.io/circle-flags/flags/{}.svg\" class=\"h-4 rounded-sm\" \
             alt=\"{upper} flag\" title=\"{upper}\"><span class=\"text-xs text-secondary\">{upper}</span></div>",
            escape(&country.to_lowercase())
        ));
    }
    html.push_str("</div></div></div>");
    html
}

/// Rails' `image_tag` alt text for a URL: its file name without the extension, spaced and
/// capitalised.
fn image_alt(src: &str) -> String {
    let path = src.split(['?', '#']).next().unwrap_or_default();
    let file = path.rsplit('/').next().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    capitalize(&stem.replace(['-', '_'], " "))
}

/// Rails' `String#humanize` for a provider key: "yahoo_finance" reads "Yahoo finance".
fn humanize(key: &str) -> String {
    capitalize(&key.replace('_', " "))
}

/// The first character upper case and the rest lower case, as Rails' `capitalize`.
fn capitalize(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
