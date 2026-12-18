//! Sure's layouts (`application`, `auth`, `blank`, `settings`, `wizard`, `print`, `onboardings`)
//! and the shared document shell (`layouts/shared/_htmldoc`, `_head`).
//!
//! A handler builds a [`Layout`] from the request (usually with [`Layout::for_user`]), puts what
//! Rails would `content_for` into a [`Page`], and calls the layout it wants:
//!
//! ```ignore
//! let html = Layout::for_user(&current, &secret).flash(&flash).application(&Page::new(body).title("Home"));
//! ```

mod pages;
pub mod parts;

use chrono::Datelike;
use kernel::{
    AppState,
    auth::{CurrentUser, flash::Flash},
    events,
    hooks::LayoutContext,
};
use uuid::Uuid;

use crate::{
    assets,
    html::{Html, escape},
};
pub use parts::{Legal, MenuUser, NavItem};

const SIDEBAR_WIDTHS_JS: &str = include_str!("sidebar_widths.js");
const SIDEBAR_PRESERVE_JS: &str = include_str!("sidebar_preserve.js");

/// `Accountable::TYPES` underscored: the account groups the sidebar script recognises.
const ACCOUNT_GROUP_KEYS: &str = r#"["depository","investment","crypto","property","vehicle","other_asset","credit_card","loan","other_liability"]"#;

/// The signed-in user's part of the layout: theme, sidebar state and the user menu.
#[derive(Clone, Debug, Default)]
pub struct LayoutUser {
    pub id: String,
    pub theme: Option<String>,
    pub show_sidebar: bool,
    pub menu: MenuUser,
}

/// Content that other workstreams fill in. Layouts render these as given; [`layout_slots`]
/// fills them from the kernel's hooks and events.
#[derive(Clone, Debug, Default)]
pub struct Slots {
    /// The account list in the desktop sidebar.
    pub sidebar_accounts: Html,
    /// The account list in the mobile sidebar overlay.
    pub sidebar_accounts_mobile: Html,
    /// Inside `#sync-toast` of the notification tray.
    pub sync_toast: Html,
    /// The family's `<turbo-stream-source>`.
    pub stream_source: Html,
}

/// The Turbo Stream every page of a family subscribes to (`turbo_stream_from Current.family`).
/// Broadcasters publish to this name.
pub fn family_stream(family_id: Uuid) -> String {
    events::family_stream(family_id)
}

/// Renders the slots for a signed-in request from `state.hooks`. A missing provider leaves a slot
/// empty; a failing one is logged and leaves it empty, so one feature cannot break every page.
///
/// The sidebar provider runs once for the desktop sidebar and once for the mobile overlay, with
/// `LayoutContext::mobile` set for the second, so it can keep its element ids unique.
pub async fn layout_slots(state: &AppState, family_id: Uuid, user_id: Uuid) -> Slots {
    let context = LayoutContext {
        family_id,
        user_id,
        mobile: false,
    };
    let slot = |name: &str, rendered: Option<anyhow::Result<String>>| match rendered {
        Some(Ok(html)) => Html::raw(html),
        Some(Err(error)) => {
            tracing::error!(slot = name, %error, "layout slot failed");
            Html::default()
        }
        None => Html::default(),
    };
    let sidebar = slot(
        "sidebar_accounts",
        state
            .hooks
            .render_sidebar_accounts(state.clone(), context.clone())
            .await,
    );
    let sidebar_mobile = slot(
        "sidebar_accounts_mobile",
        state
            .hooks
            .render_sidebar_accounts(
                state.clone(),
                LayoutContext {
                    mobile: true,
                    ..context.clone()
                },
            )
            .await,
    );
    let sync_toast = slot(
        "sync_toast",
        state.hooks.render_sync_toast(state.clone(), context).await,
    );
    Slots {
        sidebar_accounts_mobile: sidebar_mobile,
        sidebar_accounts: sidebar,
        sync_toast,
        stream_source: Html::raw(events::turbo_stream_source(
            &state.config.secret_key_base,
            &family_stream(family_id),
        )),
    }
}

/// Everything about the request a layout reads (`Current`, `request`, config).
#[derive(Clone, Debug)]
pub struct Layout {
    pub locale: String,
    /// The CSP nonce for inline scripts and styles.
    pub nonce: String,
    pub csrf_token: Option<String>,
    pub user: Option<LayoutUser>,
    pub flash_notice: Option<String>,
    pub flash_alert: Option<String>,
    pub current_path: String,
    /// The `@os` class on `<html>`.
    pub os: String,
    pub year: i32,
    pub product_name: String,
    pub brand_name: String,
    pub legal: Legal,
    pub development: bool,
    pub slots: Slots,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            locale: "en".into(),
            nonce: String::new(),
            csrf_token: None,
            user: None,
            flash_notice: None,
            flash_alert: None,
            current_path: "/".into(),
            os: String::new(),
            year: chrono::Local::now().year(),
            product_name: std::env::var("PRODUCT_NAME").unwrap_or_else(|_| "Sure".into()),
            brand_name: std::env::var("BRAND_NAME").unwrap_or_else(|_| "FOSS".into()),
            legal: Legal::from_env(),
            development: false,
            slots: Slots::default(),
        }
    }
}

/// What a controller hands the layout: the page body plus the `content_for` blocks.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub body: Html,
    pub title: Option<String>,
    pub head: Html,
    /// `(name, path)`; the last is the current page.
    pub breadcrumbs: Vec<(String, Option<String>)>,
    /// `content_for :breadcrumbs`, replacing the list above.
    pub breadcrumbs_html: Option<Html>,
    pub page_title: Option<String>,
    pub page_actions: Option<Html>,
    pub page_header: Option<Html>,
    pub system_alerts: Html,
    /// `content_for :sidebar`, replacing the account list.
    pub sidebar: Option<Html>,
    pub footer: Option<Html>,
    pub prev_nav: Option<Html>,
    pub header_nav: Html,
    pub cancel_action: Option<Html>,
    pub previous_path: Option<String>,
    pub cancel_path: Option<String>,
    /// `@drawer_src`: opens the drawer frame on arrival.
    pub drawer_src: Option<String>,
    /// `settings/settings_nav`, `settings_nav_footer_mobile` and `settings_nav_footer`.
    pub settings_nav: Html,
    pub settings_footer_mobile: Html,
    pub settings_footer: Html,
    /// Which tab of the sign-in / sign-up switch is active, on `sessions#new` and `registrations#new`.
    pub auth_tab: Option<AuthTab>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthTab {
    SignIn,
    SignUp,
}

impl Page {
    pub fn new(body: Html) -> Self {
        Page {
            body,
            ..Page::default()
        }
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn breadcrumbs(mut self, crumbs: &[(&str, Option<&str>)]) -> Self {
        self.breadcrumbs = crumbs
            .iter()
            .map(|(n, p)| (n.to_string(), p.map(str::to_string)))
            .collect();
        self
    }
}

impl Layout {
    pub fn new() -> Self {
        Self::default()
    }

    /// A signed-in request: the user's theme, sidebar and menu, the CSRF token and locale.
    pub fn for_user(current: &CurrentUser, secret_key_base: &str) -> Self {
        let user = &current.user;
        let locale = user
            .locale
            .clone()
            .or_else(|| current.family.locale.clone())
            .unwrap_or_else(|| "en".into());
        Layout {
            locale,
            csrf_token: Some(current.csrf_token(secret_key_base)),
            user: Some(LayoutUser {
                id: user.id.to_string(),
                theme: user.theme.clone(),
                show_sidebar: user.show_sidebar.unwrap_or(true),
                menu: MenuUser {
                    display_name: user.display_name(),
                    email: user.email.as_deref().map(str::to_string),
                    initials: user.initials(),
                    session_path: format!("/sessions/{}", current.session.id),
                    settings_path: "/settings/profile".into(),
                },
            }),
            ..Layout::default()
        }
    }

    /// `for_user` plus the slots from the hooks: what an authenticated page handler calls.
    pub async fn for_request(state: &AppState, current: &CurrentUser) -> Self {
        let mut layout = Self::for_user(current, &state.config.secret_key_base);
        layout.slots = layout_slots(state, current.family.id, current.user.id).await;
        layout
    }

    pub fn flash(mut self, flash: &Flash) -> Self {
        self.flash_notice = flash.notice.clone();
        self.flash_alert = flash.alert.clone();
        self
    }

    pub fn nonce(mut self, nonce: &str) -> Self {
        self.nonce = nonce.into();
        self
    }

    pub fn path(mut self, path: &str) -> Self {
        self.current_path = path.into();
        self
    }

    pub fn csrf_token(mut self, token: Option<&str>) -> Self {
        self.csrf_token = token.map(str::to_string);
        self
    }

    pub fn slots(mut self, slots: Slots) -> Self {
        self.slots = slots;
        self
    }

    fn nonce_attr(&self) -> String {
        format!(" nonce=\"{}\"", escape(&self.nonce))
    }

    fn theme(&self) -> &str {
        self.user
            .as_ref()
            .and_then(|u| u.theme.as_deref())
            .unwrap_or("system")
    }

    /// `layouts/shared/_head`.
    pub fn head(&self, page: &Page) -> Html {
        let nonce = self.nonce_attr();
        let title = page
            .title
            .clone()
            .unwrap_or_else(|| self.product_name.clone());
        let mut out = String::from("<head>");
        out.push_str(&format!("<title>{}</title>", escape(&title)));
        if let Some(token) = &self.csrf_token {
            out.push_str(&format!(
                "<meta name=\"csrf-param\" content=\"authenticity_token\" /><meta name=\"csrf-token\" content=\"{}\" />",
                escape(token)
            ));
        }
        if !self.nonce.is_empty() {
            out.push_str(&format!(
                "<meta name=\"csp-nonce\" content=\"{}\" />",
                escape(&self.nonce)
            ));
        }
        for (logical, track) in [("tailwind.css", true), ("hotwire_combobox.css", false)] {
            if let Some(url) = assets::asset_path(logical) {
                let track = if track {
                    " data-turbo-track=\"reload\""
                } else {
                    ""
                };
                out.push_str(&format!(
                    "<link rel=\"stylesheet\" href=\"{url}\"{track} />"
                ));
            }
        }
        out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, maximum-scale=1, viewport-fit=cover\">");
        let left_open = self.user.as_ref().is_some_and(|u| u.show_sidebar);
        out.push_str(&format!(
            "<script{nonce}>{}</script>",
            SIDEBAR_WIDTHS_JS.replace("__LEFT_OPEN__", if left_open { "true" } else { "false" })
        ));
        out.push_str(&self.importmap_tags());
        out.push_str(&format!(
            "<script{nonce}>\n  if (localStorage.theme === 'dark' || (!('theme' in localStorage) && window.matchMedia('(prefers-color-scheme: dark)').matches)) {{\n    document.documentElement.setAttribute(\"data-theme\", \"dark\");\n  }}\n</script>"
        ));
        out.push_str(&format!(
            "<script{nonce}>\n  if (localStorage.getItem('privacyMode') === 'true') {{\n    document.documentElement.classList.add('privacy-mode');\n  }}\n</script>"
        ));
        out.push_str("<meta name=\"turbo-refresh-method\" content=\"morph\"><meta name=\"turbo-refresh-scroll\" content=\"preserve\">");
        out.push_str(&format!(
            "<meta name=\"mobile-web-app-capable\" content=\"yes\"><meta name=\"apple-mobile-web-app-capable\" content=\"yes\"><meta name=\"apple-mobile-web-app-status-bar-style\" content=\"black-translucent\"><meta name=\"apple-mobile-web-app-title\" content=\"{}\"><meta name=\"color-scheme\" content=\"dark light\">",
            escape(&self.product_name)
        ));
        out.push_str("<meta name=\"msapplication-TileColor\" content=\"#0B0B0B\"><meta name=\"theme-color\" content=\"#F9F9F9\" media=\"(prefers-color-scheme: light)\"><meta name=\"theme-color\" content=\"#0B0B0B\" media=\"(prefers-color-scheme: dark)\">");
        out.push_str("<link rel=\"manifest\" href=\"/manifest.json\"><link rel=\"apple-touch-icon\" href=\"/apple-touch-icon.png\"><link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"/apple-touch-icon.png\"><link rel=\"apple-touch-icon\" sizes=\"512x512\" href=\"/logo-pwa.png\"><link rel=\"icon\" sizes=\"192x192\" type=\"image/png\" href=\"/android-chrome-192x192.png\">");
        out.push_str(&page.head.0);
        out.push_str("</head>");
        Html(out)
    }

    /// `javascript_importmap_tags`: the import map, the preloads and the entry module.
    fn importmap_tags(&self) -> String {
        let nonce = self.nonce_attr();
        let mut out = format!(
            "<script type=\"importmap\" data-turbo-track=\"reload\"{nonce}>{}</script>",
            assets::importmap_json()
        );
        for url in assets::preload_urls() {
            out.push_str(&format!(
                "<link rel=\"modulepreload\" href=\"{url}\"{nonce}>"
            ));
        }
        out.push_str(&format!(
            "<script type=\"module\"{nonce}>import \"application\"</script>"
        ));
        out
    }

    /// `layouts/shared/_htmldoc`.
    pub fn htmldoc(&self, page: &Page, sidebar_aware: bool, content: &Html) -> Html {
        let theme = escape(self.theme());
        let os = escape(&self.os);
        let sidebar_attrs = if sidebar_aware {
            " data-controller=\"notification-tray\""
        } else {
            ""
        };
        let dev = if self.development {
            "<button hidden data-controller=\"hotkey\" data-hotkey=\"t t /\" data-action=\"theme#toggle\"></button>"
        } else {
            ""
        };
        let drawer = match page.drawer_src.as_deref() {
            Some(src) => format!(
                "<turbo-frame id=\"drawer\" src=\"{}\" refresh=\"morph\"></turbo-frame>",
                escape(src)
            ),
            None => "<turbo-frame id=\"drawer\"></turbo-frame>".to_string(),
        };
        let tray_attrs = if sidebar_aware {
            " data-notification-tray-target=\"tray\" data-action=\"turbo:before-morph-attribute->notification-tray#preserveStyle\""
        } else {
            ""
        };
        let tray = parts::notification_tray(
            self.flash_notice.as_deref(),
            self.flash_alert.as_deref(),
            &self.slots.sync_toast,
        );
        Html(format!(
            "<!DOCTYPE html>\n<html lang=\"{lang}\" data-theme=\"{theme}\" data-controller=\"theme viewport\" data-theme-user-preference-value=\"{theme}\" class=\"h-[var(--app-height, 100dvh)] text-primary bg-surface overflow-hidden overscroll-none font-sans {os}\">{head}<body class=\"h-[var(--app-height)] overflow-hidden antialiased\"{sidebar_attrs}>{dev}{stream}<turbo-frame id=\"modal\"></turbo-frame>{drawer}{confirm}{content}<div class=\"fixed z-50 top-6 md:top-4 left-1/2 -translate-x-1/2 w-full md:w-80 px-4 md:px-0 mx-auto md:mx-0 md:right-auto pt-[env(safe-area-inset-top)]\"{tray_attrs}>{tray}</div></body></html>",
            lang = escape(&self.locale),
            head = self.head(page),
            stream = self.slots.stream_source,
            confirm = parts::confirm_dialog(),
        ))
    }

    pub(crate) fn sidebar_preserve_script(&self) -> String {
        format!(
            "<script{nonce}>{js}</script>",
            nonce = self.nonce_attr(),
            js = SIDEBAR_PRESERVE_JS.replace("__GROUP_KEYS__", ACCOUNT_GROUP_KEYS)
        )
    }

    pub(crate) fn page_active(&self, path: &str) -> bool {
        crate::helpers::page_active(&self.current_path, path)
    }
}

mod settings_nav;
pub use settings_nav::settings_nav;
