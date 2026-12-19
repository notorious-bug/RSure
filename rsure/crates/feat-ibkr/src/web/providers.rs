//! `Settings::ProvidersController#show`, reduced to the IBKR panel: the Providers page lists only
//! Interactive Brokers, so its shell is the lede and the panel.

use super::SettingsAdmin;
use askama::Template;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::flash;
use ui::i18n::t;
use ui::layouts::{Layout, Page};

use super::PROVIDERS_PATH;
use super::panel::{self, PanelOptions};

#[derive(Template)]
#[template(path = "settings/providers/show.html")]
struct ShowPage {
    lede: String,
    panel_html: String,
}

/// `GET /settings/providers`.
pub async fn show(
    State(state): State<AppState>,
    SettingsAdmin(current): SettingsAdmin,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    let panel_html = panel::render(&state.db, current.family.id, PanelOptions::default()).await?;
    let body = ShowPage {
        lede: t("settings.providers.bank_sync.lede"),
        panel_html,
    }
    .render()?;

    let title = t("settings.providers.bank_sync.page_title");
    let (jar, notice) = flash::take(jar);
    let layout = Layout::for_request(&state, &current)
        .await
        .path(PROVIDERS_PATH)
        .flash(&notice);
    let mut page = Page::new(ui::html::Html::raw(body)).title(&title);
    page.page_title = Some(title.clone());
    page.breadcrumbs = vec![(t("breadcrumbs.home"), Some("/".into())), (title, None)];
    page.settings_nav = ui::layouts::settings_nav::settings_nav("providers");
    Ok((jar, axum::response::Html(layout.settings(&page).0)).into_response())
}
