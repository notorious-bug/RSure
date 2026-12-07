//! The layouts themselves, one method of [`Layout`] each.

use super::{
    AuthTab, Layout, LayoutUser, Page,
    parts::{NavItem, breadcrumbs, footer, icon_link, nav_item, sidebar_resize_handle, user_menu},
};
use crate::{
    assets,
    html::{Attrs, Html, class_names, escape, link_to},
    i18n::t,
    icons::Icon,
};

const SKIP_LINK_CLASS: &str = "sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:px-3 focus:py-2 focus:rounded-lg focus:bg-container focus:text-primary focus:shadow-border-xs";
const EXPANDED_SIDEBAR_CLASS: &str = "w-full";
const COLLAPSED_SIDEBAR_CLASS: &str = "w-0 overflow-hidden";

fn image(logical: &str, class: &str) -> String {
    let src = assets::asset_path(logical).unwrap_or_else(|| format!("/assets/{logical}"));
    format!(
        "<img class=\"{}\" src=\"{}\" />",
        escape(class),
        escape(&src)
    )
}

fn skip_link() -> String {
    link_to(
        "#main",
        &Attrs::new().set("class", SKIP_LINK_CLASS),
        &Html::text(t("layouts.application.skip_to_main")),
    )
    .0
}

fn privacy_toggle() -> String {
    let label = escape(&t("layouts.application.privacy_mode"));
    format!(
        "<button type=\"button\" class=\"inline-flex items-center justify-center w-9 h-9 pointer-coarse:w-11 pointer-coarse:h-11 rounded-lg text-secondary hover:text-primary hover:bg-container-inset-hover transition-colors focus-ring\" data-action=\"click-&gt;privacy-mode#toggle\" data-privacy-mode-target=\"toggle\" title=\"{label}\" aria-label=\"{label}\" aria-pressed=\"false\">{}{}</button>",
        Icon::new("eye-off")
            .size("sm")
            .attrs(Attrs::new().data("privacy_mode_target", "iconOff"))
            .render(),
        Icon::new("eye")
            .size("sm")
            .class("hidden")
            .attrs(Attrs::new().data("privacy_mode_target", "iconOn"))
            .render(),
    )
}

fn data_action_button(icon: &str, action: &str) -> String {
    Icon::new(icon)
        .as_button(true)
        .attrs(Attrs::new().data("action", action))
        .render()
        .0
}

impl Layout {
    /// The nav entries of the v1 sections, in Sure's order. The Accounts list is the sidebar slot
    /// and Settings is in the user menu.
    pub fn nav_items(&self) -> Vec<NavItem> {
        let item = |key: &str, path: &str, icon: &str| {
            NavItem::new(
                &t(&format!("layouts.application.nav.{key}")),
                path,
                icon,
                self.page_active(path),
            )
        };
        vec![
            item("home", "/", "pie-chart"),
            item("transactions", "/transactions", "credit-card"),
            item("bills", "/bills", "receipt"),
            item("reports", "/reports", "chart-bar"),
            item("budgets", "/budgets", "map"),
        ]
    }

    fn breadcrumb_block(&self, page: &Page) -> Html {
        page.breadcrumbs_html
            .clone()
            .unwrap_or_else(|| breadcrumbs(&page.breadcrumbs))
    }

    fn user_or_default(&self) -> LayoutUser {
        self.user.clone().unwrap_or_default()
    }

    /// `layouts/application`: the signed-in app shell.
    pub fn application(&self, page: &Page) -> Html {
        let user = self.user_or_default();
        let nav = self.nav_items();
        let logo = |class: &str| {
            link_to(
                "/",
                &Attrs::new().set("class", class),
                &Html(image("logomark-color.svg", "w-9 h-9 mx-auto")),
            )
            .0
        };

        let mobile_sidebar = format!(
            "<div class=\"hidden fixed inset-0 bg-surface z-20 h-full w-full pt-[calc(env(safe-area-inset-top)+0.75rem)] pr-3 pb-[calc(env(safe-area-inset-bottom)+0.75rem)] pl-3 overflow-y-auto transition-all duration-300\" data-app-layout-target=\"mobileSidebar\"><div class=\"mb-2\">{}</div>{}</div>",
            data_action_button("x", "app-layout#closeMobileSidebar"),
            self.slots.sidebar_accounts_mobile
        );

        let mobile_top = format!(
            "<nav class=\"lg:hidden relative flex justify-between items-center p-3 pt-[calc(env(safe-area-inset-top)+0.75rem)]\"><div class=\"flex items-center gap-1\">{}</div>{}<div class=\"flex items-center gap-1\">{}{}</div></nav>",
            data_action_button("panel-left", "app-layout#openMobileSidebar"),
            logo("absolute left-1/2 -translate-x-1/2"),
            privacy_toggle(),
            user_menu(&user.menu, &self.current_path, "bottom-end", 12),
        );

        let desktop_items: String = nav
            .iter()
            .map(|i| format!("<li>{}</li>", nav_item(i)))
            .collect();
        let help = icon_link(
            "message-circle-question",
            "https://discord.gg/36ZGBsxYEK",
            true,
        );
        let desktop_nav = format!(
            "<div class=\"hidden lg:block border-r border-divider\"><nav class=\"h-full flex flex-col shrink-0 w-[84px] py-4\"><div class=\"pl-2 mb-3\">{}</div><ul class=\"space-y-0.5\">{desktop_items}</ul><div class=\"pl-2 mt-auto mx-auto flex flex-col gap-2\">{help}{}</div></nav></div>",
            logo("block"),
            user_menu(&user.menu, &self.current_path, "right-start", 16),
        );

        let sidebar_class = class_names([
            "hidden lg:block relative py-4 shrink-0 transition-[width] duration-300 border-divider",
            if user.show_sidebar {
                "w-full border-r"
            } else {
                "w-0 overflow-hidden border-r-0"
            },
        ]);
        debug_assert!(
            sidebar_class.contains(EXPANDED_SIDEBAR_CLASS)
                || sidebar_class.contains(COLLAPSED_SIDEBAR_CLASS)
        );
        let sidebar_inner = match &page.sidebar {
            Some(custom) => custom.0.clone(),
            None => format!("<div class=\"grow\">{}</div>", self.slots.sidebar_accounts),
        };
        let inert = if user.show_sidebar { "" } else { " inert" };
        let left_sidebar = format!(
            "<div class=\"{sidebar_class}\" style=\"max-width: var(--left-sidebar-width, 320px)\"{inert} data-app-layout-target=\"leftSidebar\" data-sidebar-resize-target=\"leftSidebar\">{}<div id=\"sidebar-scroll\" data-controller=\"preserve-scroll\" class=\"px-4 h-full flex flex-col overflow-y-auto [scrollbar-gutter:stable]\">{sidebar_inner}</div></div>",
            sidebar_resize_handle("left"),
        );

        let header_bar = format!(
            "<div class=\"hidden lg:flex gap-2 items-center justify-between mb-6 sticky top-0 z-10 -mx-3 lg:-mx-10 px-3 lg:px-10 py-4 bg-surface border-b border-tertiary\"><div class=\"flex items-center gap-2\">{}{}</div><div class=\"flex items-center gap-2\">{}</div></div>",
            data_action_button("panel-left", "app-layout#toggleLeftSidebar"),
            self.breadcrumb_block(page),
            privacy_toggle(),
        );
        let page_header_block = page
            .page_header
            .as_ref()
            .map(|h| h.0.clone())
            .unwrap_or_default();
        let main = format!(
            "<main id=\"main\" class=\"{}\" data-app-layout-target=\"content\" data-viewport-target=\"content\" data-notification-tray-target=\"main\">{header_bar}{}{page_header_block}{}</main>",
            class_names([
                "grow overflow-y-auto px-3 lg:px-10 w-full mx-auto pb-[calc(5rem+env(safe-area-inset-bottom))] lg:pb-0 after:block after:content-[''] after:h-[calc(5rem+env(safe-area-inset-bottom))] after:-mb-[calc(5rem+env(safe-area-inset-bottom))] lg:after:hidden"
            ]),
            page.system_alerts,
            page.body,
        );

        let bottom_items: String = nav.iter().map(|i| nav_item(i).0).collect();
        let bottom_nav = format!(
            "<nav class=\"lg:hidden fixed bottom-0 left-0 right-0 bg-surface z-10 border-t border-tertiary flex justify-around pb-[env(safe-area-inset-bottom)]\" data-viewport-target=\"bottomNav\">{bottom_items}</nav>"
        );

        let shell = format!(
            "<div class=\"flex flex-col lg:flex-row h-full bg-surface\" data-controller=\"app-layout privacy-mode sidebar-resize\" data-app-layout-expanded-sidebar-class=\"{EXPANDED_SIDEBAR_CLASS}\" data-app-layout-collapsed-sidebar-class=\"{COLLAPSED_SIDEBAR_CLASS}\" data-app-layout-user-id-value=\"{}\">{}{mobile_sidebar}{mobile_top}{desktop_nav}{left_sidebar}{main}{bottom_nav}{}</div>",
            escape(&user.id),
            skip_link(),
            self.sidebar_preserve_script(),
        );
        self.htmldoc(page, true, &Html(shell))
    }

    /// `layouts/auth`: the sign-in and sign-up shell.
    pub fn auth(&self, page: &Page) -> Html {
        let tabs = match page.auth_tab {
            Some(tab) => {
                let on_sign_in = tab == AuthTab::SignIn;
                let tab_link = |href: &str, key: &str, active: bool| {
                    link_to(
                        href,
                        &Attrs::new().set(
                            "class",
                            format!(
                                "w-1/2 px-2 py-1 rounded-md text-sm text-center font-medium {}",
                                if active {
                                    "bg-surface shadow-sm text-primary"
                                } else {
                                    "text-secondary"
                                }
                            ),
                        ),
                        &Html::text(t(key)),
                    )
                    .0
                };
                format!(
                    "<div class=\"space-y-3 w-full my-4\"><div class=\"bg-surface-inset rounded-lg p-1 flex\">{}{}</div></div>",
                    tab_link("/session/new", "layouts.auth.sign_in", on_sign_in),
                    tab_link("/registration/new", "layouts.auth.sign_up", !on_sign_in),
                )
            }
            None => String::new(),
        };
        let content = format!(
            "<div class=\"flex flex-col h-full overflow-y-auto\"><div class=\"flex flex-col min-h-full px-6 py-12 bg-surface\"><div class=\"grow flex flex-col justify-center\"><div class=\"sm:mx-auto sm:w-full sm:max-w-md\"><div class=\"flex justify-center mt-2 md:mb-6\">{}</div><div class=\"space-y-2\">{tabs}</div></div><div class=\"mt-0 md:mt-8 sm:mx-auto sm:w-full sm:max-w-lg\">{}</div></div>{}</div></div>",
            image("logomark.svg", "w-16 mb-6"),
            page.body,
            self.footer(),
        );
        self.htmldoc(page, false, &Html(content))
    }

    pub(crate) fn footer(&self) -> Html {
        footer(self.year, &self.brand_name, &self.product_name, &self.legal)
    }

    /// `layouts/blank`.
    pub fn blank(&self, page: &Page) -> Html {
        let footer = match &page.footer {
            Some(custom) => custom.clone(),
            None => self.footer(),
        };
        let content = format!(
            "<div class=\"min-h-screen bg-surface text-primary font-medium flex flex-col\"><div class=\"flex-1\">{}</div>{footer}</div>",
            page.body
        );
        self.htmldoc(page, false, &Html(content))
    }

    /// `layouts/onboardings`: the bare document shell.
    pub fn onboardings(&self, page: &Page) -> Html {
        self.htmldoc(page, false, &page.body)
    }

    /// `layouts/wizard`.
    pub fn wizard(&self, page: &Page) -> Html {
        let prev = match &page.prev_nav {
            Some(custom) => custom.clone(),
            None => icon_link(
                "arrow-left",
                page.previous_path.as_deref().unwrap_or("/"),
                false,
            ),
        };
        let cancel = match &page.cancel_action {
            Some(custom) => custom.clone(),
            None => icon_link("x", page.cancel_path.as_deref().unwrap_or("/"), false),
        };
        let footer = page
            .footer
            .as_ref()
            .map(|f| f.0.clone())
            .unwrap_or_default();
        let content = format!(
            "<div class=\"bg-surface flex flex-col h-full pt-[env(safe-area-inset-top)]\"><header class=\"flex items-center justify-between p-8\">{prev}<nav>{}</nav>{cancel}</header><main class=\"grow px-8 pt-12 pb-32 overflow-y-auto\">{}</main>{footer}</div>",
            page.header_nav, page.body
        );
        self.htmldoc(page, false, &Html(content))
    }

    /// `layouts/settings`: the settings nav beside a page with a sticky title bar.
    pub fn settings(&self, page: &Page) -> Html {
        let title = match &page.page_title {
            Some(title) => format!(
                "<h1 class=\"text-primary text-xl font-medium min-w-0 break-words\">{}</h1>",
                escape(title)
            ),
            None => "<div></div>".to_string(),
        };
        let actions = match &page.page_actions {
            Some(actions) => format!(
                "<div class=\"ml-auto flex flex-wrap items-center justify-end gap-2\">{actions}</div>"
            ),
            None => String::new(),
        };
        let content = format!(
            "<div class=\"flex flex-col md:flex-row h-full bg-surface pt-[env(safe-area-inset-top)]\">{}<div id=\"settings-nav-container\" data-controller=\"preserve-scroll\" class=\"w-full md:w-auto md:min-w-64 shrink-0 md:h-full md:overflow-y-auto border-divider md:border-r\"><div class=\"p-4\">{}</div></div><main id=\"main\" class=\"grow flex h-full\" data-notification-tray-target=\"main\"><div class=\"relative max-w-4xl mx-auto flex flex-col w-full h-full\"><div data-controller=\"settings-scroll\" class=\"grow flex flex-col overflow-y-auto overflow-x-hidden overscroll-contain [-webkit-overflow-scrolling:touch]\"><div class=\"sticky top-0 z-10 px-3 md:px-10 pt-1.5 md:pt-3 pb-3 bg-surface border-b border-tertiary shrink-0\">{}<div class=\"flex flex-wrap items-center justify-between gap-x-4 gap-y-2 mt-1.5 min-h-9\">{title}{actions}</div></div><div class=\"grow space-y-4 px-3 md:px-10 pb-20 pt-4\">{}{}{}<div class=\"my-4\">{}</div></div></div></div></main></div>",
            skip_link(),
            page.settings_nav,
            self.breadcrumb_block(page),
            page.system_alerts,
            page.body,
            page.settings_footer_mobile,
            page.settings_footer,
        );
        self.htmldoc(page, true, &Html(content))
    }

    /// `layouts/print`: a standalone document that opens the print dialog.
    pub fn print(&self, page: &Page) -> Html {
        let title = page.title.clone().unwrap_or_else(|| {
            crate::i18n::t_or("reports.print.document_title", "Financial Report")
        });
        let csrf = self
            .csrf_token
            .as_ref()
            .map(|token| {
                format!(
                    "<meta name=\"csrf-param\" content=\"authenticity_token\" /><meta name=\"csrf-token\" content=\"{}\" />",
                    escape(token)
                )
            })
            .unwrap_or_default();
        let stylesheet = assets::asset_path("tailwind.css")
            .map(|url| {
                format!("<link rel=\"stylesheet\" href=\"{url}\" data-turbo-track=\"reload\" />")
            })
            .unwrap_or_default();
        Html(format!(
            "<!DOCTYPE html>\n<html lang=\"{}\" class=\"font-sans\"><head><title>{}</title>{csrf}{stylesheet}<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex, nofollow\"></head><body class=\"bg-container text-primary antialiased print-body\"><div class=\"print-container\">{}</div><script{nonce}>\n      // Auto-trigger print dialog when page loads\n      window.onload = function() {{\n        // Small delay to ensure styles are loaded\n        setTimeout(function() {{\n          window.print();\n        }}, 500);\n      }};\n    </script></body></html>",
            escape(&self.locale),
            escape(&title),
            page.body,
            nonce = self.nonce_attr(),
        ))
    }
}
