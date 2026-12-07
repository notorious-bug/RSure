//! The pieces the layouts share: `layouts/shared/*` and the toast partials.

use crate::{
    ds::{
        button::Button,
        link::Link,
        overlays::{Dialog, MenuItem, Popover},
        pill::Pill,
    },
    html::{Attrs, Html, class_names, content_tag, escape, link_to},
    i18n::t,
    icons::{Icon, icon_sized},
};

/// One entry of the navigation bars.
#[derive(Clone, Debug)]
pub struct NavItem {
    pub name: String,
    pub path: String,
    pub icon: String,
    pub icon_custom: bool,
    pub active: bool,
    pub preview: bool,
}

impl NavItem {
    pub fn new(name: &str, path: &str, icon: &str, active: bool) -> Self {
        NavItem {
            name: name.into(),
            path: path.into(),
            icon: icon.into(),
            icon_custom: false,
            active,
            preview: false,
        }
    }
}

/// `layouts/shared/_nav_item`.
pub fn nav_item(item: &NavItem) -> Html {
    let indicator = content_tag(
        "div",
        &Attrs::new().set(
            "class",
            class_names([
                "w-4 h-1 lg:w-1 lg:h-4 rounded-bl-sm rounded-br-sm lg:rounded-tr-sm lg:rounded-br-sm lg:rounded-bl-none",
                if item.active { "bg-nav-indicator" } else { "" },
            ]),
        ),
        &Html::default(),
    );
    let glyph = Icon::new(&item.icon)
        .color(if item.active { "current" } else { "default" })
        .custom(item.icon_custom)
        .render();
    let preview = if item.preview {
        format!(
            "<span class=\"absolute -top-0.5 -right-0.5\">{}</span>",
            Pill::new()
                .tone("violet")
                .dot_only()
                .title(&t("shared.preview"))
                .render()
        )
    } else {
        String::new()
    };
    let tile = content_tag(
        "div",
        &Attrs::new().set(
            "class",
            class_names([
                "w-8 h-8 flex items-center justify-center mx-auto rounded-lg relative",
                if item.active {
                    "bg-container shadow-xs text-primary"
                } else {
                    "group-hover:bg-surface-hover text-secondary"
                },
            ]),
        ),
        &Html(format!("{glyph}{preview}")),
    );
    let label = content_tag(
        "p",
        &Attrs::new().set(
            "class",
            class_names([
                "font-medium text-[11px]",
                if item.active {
                    "text-primary"
                } else {
                    "text-secondary"
                },
            ]),
        ),
        &Html::text(&item.name),
    );
    let attrs = Attrs::new()
        .set(
            "class",
            "space-y-1 group block relative pb-1 focus-ring rounded-lg",
        )
        .aria_opt("current", item.active.then_some("page"));
    link_to(
        &item.path,
        &attrs,
        &Html(format!(
            "<div class=\"grow flex flex-col lg:flex-row gap-1 items-center\">{indicator}{tile}</div><div class=\"grow flex justify-center lg:pl-2\">{label}</div>"
        )),
    )
}

/// `layouts/shared/_breadcrumbs`: `(name, path)` pairs; the last one is the current page.
pub fn breadcrumbs(crumbs: &[(String, Option<String>)]) -> Html {
    let mut out = String::from("<div data-breadcrumbs class=\"py-2 flex items-center gap-2\">");
    for (index, (name, path)) in crumbs.iter().enumerate() {
        if index > 0 {
            out.push_str(
                &Icon::new("chevron-right")
                    .color("gray")
                    .size("sm")
                    .render()
                    .0,
            );
        }
        let last = index == crumbs.len() - 1;
        match path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) if !last => out.push_str(
                &link_to(
                    path,
                    &Attrs::new().set(
                        "class",
                        "text-sm text-secondary font-medium focus-ring rounded-sm",
                    ),
                    &Html::text(name),
                )
                .0,
            ),
            _ if last => out.push_str(&format!(
                "<span class=\"text-primary font-medium text-sm\">{}</span>",
                escape(name)
            )),
            _ => out.push_str(&format!(
                "<span class=\"text-sm text-secondary font-medium\">{}</span>",
                escape(name)
            )),
        }
    }
    out.push_str("</div>");
    Html(out)
}

/// The instance's own legal-page URLs. Unset or empty ones leave their link out.
#[derive(Clone, Debug, Default)]
pub struct Legal {
    pub privacy_url: Option<String>,
    pub terms_url: Option<String>,
}

impl Legal {
    /// Blank values count as unset, like `legal_page_url`'s `.presence`.
    pub fn from_values(privacy: Option<&str>, terms: Option<&str>) -> Self {
        let keep = |v: Option<&str>| v.filter(|v| !v.trim().is_empty()).map(str::to_string);
        Legal {
            privacy_url: keep(privacy),
            terms_url: keep(terms),
        }
    }

    pub fn from_env() -> Self {
        Self::from_values(
            std::env::var("LEGAL_PRIVACY_URL").ok().as_deref(),
            std::env::var("LEGAL_TERMS_URL").ok().as_deref(),
        )
    }
}

/// `layouts/shared/_footer`.
pub fn footer(year: i32, brand: &str, product: &str, legal: &Legal) -> Html {
    let link = |href: &str, key: &str| {
        link_to(
            href,
            &Attrs::new()
                .set("class", "text-secondary")
                .set("target", "_blank"),
            &Html::text(t(key)),
        )
        .0
    };
    let privacy = legal.privacy_url.is_some();
    let terms = legal.terms_url.is_some();
    let mut links = String::new();
    if privacy || terms {
        links.push_str("<div class=\"flex justify-center items-center gap-2\">");
        if privacy {
            links.push_str(&link("/privacy", "layouts.shared.footer.privacy_policy"));
        }
        if privacy && terms {
            links.push_str("<span>&bull;</span>");
        }
        if terms {
            links.push_str(&link("/terms", "layouts.shared.footer.terms_of_service"));
        }
        links.push_str("</div>");
    }
    Html(format!(
        "<footer class=\"p-6\"><div class=\"space-y-2 text-center text-xs text-secondary\"><p>&copy; {year}, {} {} (community fork of Maybe Finance)</p>{links}</div></footer>",
        escape(brand),
        escape(product)
    ))
}

/// `layouts/shared/_confirm_dialog`: the replacement for the browser's `confirm`.
pub fn confirm_dialog() -> Html {
    let buttons: String = ["primary", "outline-destructive", "destructive"]
        .iter()
        .map(|variant| {
            Button::new()
                .text(&t("layouts.shared.confirm_dialog.confirm"))
                .variant(variant)
                .attr("type", "submit")
                .flag("autofocus")
                .full_width()
                .attr("value", "confirm")
                .data("variant", variant)
                .data("confirm_dialog_target", "confirmButton")
                .flag("hidden")
                .render()
                .0
        })
        .collect();
    let close = Icon::new("x")
        .as_button(true)
        .attrs(Attrs::new().set("type", "submit").set("value", "cancel"))
        .render();
    let body = Html(format!(
        "<form method=\"dialog\" class=\"space-y-4\"><div class=\"space-y-2\"><div class=\"flex items-center justify-between gap-2\"><h3 class=\"font-medium text-primary\" data-confirm-dialog-target=\"title\">{}</h3>{close}</div><p class=\"text-sm text-secondary\" data-confirm-dialog-target=\"subtitle\">{}</p></div><div>{buttons}</div></form>",
        escape(&t("layouts.shared.confirm_dialog.are_you_sure")),
        escape(&t("layouts.shared.confirm_dialog.cannot_be_undone")),
    ));
    Dialog::new()
        .attr("id", "confirm-dialog")
        .auto_open(false)
        .data("controller", "confirm-dialog")
        .width("sm")
        .disable_frame()
        .body(body)
        .render()
}

/// `shared/notifications/_notice`.
pub fn notice(message: &str, description: Option<&str>) -> Html {
    let msg = escape(message);
    let description = description
        .map(|d| {
            format!(
                "<p class=\"text-secondary text-sm line-clamp-3\" title=\"{0}\">{0}</p>",
                escape(d)
            )
        })
        .unwrap_or_default();
    let check = icon_sized("check", "xs", "white");
    let close = Icon::new("x")
        .class("p-0.5 hidden group-hover:inline-block rounded-lg bg-container shadow-xs text-subdued hover:text-primary cursor-pointer")
        .attrs(Attrs::new().data("action", "click->element-removal#remove"))
        .render();
    Html(format!(
        "<div class=\"relative flex gap-3 rounded-lg bg-container p-4 group w-full md:max-w-80 shadow-border-xs\" data-controller=\"element-removal\" data-action=\"animationend-&gt;element-removal#remove\"><div class=\"h-5 w-5 shrink-0 p-px text-primary\"><div class=\"flex h-full items-center justify-center rounded-full bg-success\">{check}</div></div><div class=\"space-y-4\"><div class=\"space-y-1\"><p class=\"text-primary text-sm font-medium line-clamp-3 min-w-0\" title=\"{msg}\">{msg}</p>{description}</div></div><div class=\"ml-auto\"><div class=\"h-5 shrink-0\"><svg width=\"20\" height=\"20\" viewBox=\"0 0 20 20\" fill=\"none\" xmlns=\"http://www.w3.org/2000/svg\" class=\"shrink-0\"><path d=\"M18 10C18 14.4183 14.4183 18 10 18C5.58172 18 2 14.4183 2 10C2 5.58172 5.58172 2 10 2C14.4183 2 18 5.58172 18 10ZM3.6 10C3.6 13.5346 6.46538 16.4 10 16.4C13.5346 16.4 16.4 13.5346 16.4 10C16.4 6.46538 13.5346 3.6 10 3.6C6.46538 3.6 3.6 6.46538 3.6 10Z\" fill=\"#E5E5E5\" /><circle class=\"origin-center -rotate-90 animate-stroke-fill\" stroke=\"#141414\" stroke-opacity=\"0.4\" r=\"7.2\" cx=\"10\" cy=\"10\" stroke-dasharray=\"43.9822971503\" stroke-dashoffset=\"43.9822971503\" /></svg></div></div><div class=\"absolute -top-2 -right-2\">{close}</div></div>"
    ))
}

/// `shared/notifications/_alert`.
pub fn alert(message: &str) -> Html {
    let msg = escape(message);
    let x_white = icon_sized("x", "xs", "white");
    let close = Icon::new("x")
        .class("cursor-pointer")
        .attrs(Attrs::new().data("action", "click->element-removal#remove"))
        .render();
    Html(format!(
        "<div class=\"flex gap-3 rounded-lg bg-container p-4 group w-full md:max-w-80 shadow-border-lg\" data-controller=\"element-removal\"><div class=\"h-5 w-5 shrink-0 p-px text-primary\"><div class=\"flex h-full items-center justify-center rounded-full bg-destructive\">{x_white}</div></div><p class=\"text-primary text-sm font-medium line-clamp-3 min-w-0\" title=\"{msg}\">{msg}</p><div class=\"ml-auto\">{close}</div></div>"
    ))
}

/// `shared/notifications/_cta`; `actions` is the block Sure yields (the buttons).
pub fn cta(message: &str, description: &str, close_label: Option<&str>, actions: &Html) -> Html {
    let close = close_label
        .map(|label| {
            Icon::new("x")
                .as_button(true)
                .size("sm")
                .class("absolute top-2 right-2")
                .attrs(
                    Attrs::new()
                        .set("title", label)
                        .aria("label", label)
                        .data("action", "element-removal#remove"),
                )
                .render()
                .0
        })
        .unwrap_or_default();
    let check = icon_sized("check", "xs", "current");
    Html(format!(
        "<div id=\"cta\"><div class=\"relative flex flex-col gap-4 rounded-lg bg-container p-4 group w-full md:max-w-80 shadow-border-xs\" data-controller=\"element-removal\">{close}<div class=\"{}\"><div class=\"h-5 w-5 shrink-0 p-px text-primary\"><div class=\"flex h-full items-center justify-center rounded-full bg-success text-inverse\">{check}</div></div><div class=\"space-y-1 min-w-0\"><p class=\"text-primary text-sm font-medium\">{}</p><p class=\"text-secondary text-sm\">{}</p></div></div>{actions}</div></div>",
        class_names([
            "flex gap-3",
            if close_label.is_some() { "pr-6" } else { "" }
        ]),
        escape(message),
        escape(description)
    ))
}

/// `shared/notifications/_sync_toast`.
pub fn sync_toast() -> Html {
    let refresh = Button::new()
        .text(&t("shared.sync_toast.refresh"))
        .variant("secondary")
        .size("sm")
        .icon("refresh-cw")
        .attr("type", "button")
        .data("action", "sync-toast#refresh")
        .render();
    let dismiss = Button::new()
        .variant("icon")
        .size("sm")
        .icon("x")
        .attr("type", "button")
        .aria("label", t("defaults.common.close"))
        .data("action", "click->element-removal#remove")
        .render();
    Html(format!(
        "<div id=\"sync-toast\" role=\"status\" aria-live=\"polite\" data-controller=\"sync-toast element-removal\" class=\"relative flex gap-3 rounded-lg bg-container p-4 w-full md:max-w-80 shadow-border-xs\"><div class=\"h-5 w-5 shrink-0 p-px text-primary\"><div class=\"flex h-full items-center justify-center rounded-full bg-info\">{}</div></div><div class=\"space-y-2 flex-1 min-w-0\"><p class=\"text-primary text-sm font-medium\">{}</p>{refresh}</div><div class=\"absolute top-1 right-1\">{dismiss}</div></div>",
        icon_sized("refresh-cw", "xs", "white"),
        escape(&t("shared.sync_toast.message")),
    ))
}

/// `layouts/shared/_notification_tray`. `notice` and `alert` are the request's flash; `sync_toast`
/// is the sync-toast slot's content.
pub fn notification_tray(
    notice_text: Option<&str>,
    alert_text: Option<&str>,
    sync_toast_slot: &Html,
) -> Html {
    let flash = [
        notice_text
            .filter(|m| !m.is_empty())
            .map(|m| notice(m, None)),
        alert_text.filter(|m| !m.is_empty()).map(alert),
    ]
    .into_iter()
    .flatten()
    .map(|h| h.0)
    .collect::<String>();
    let download_complete = t("layouts.shared.notification_tray.download_complete");
    let download_failed = t("layouts.shared.notification_tray.download_failed");
    let download_location = t("layouts.shared.notification_tray.download_location");
    let order_save_failed = t("layouts.shared.notification_tray.order_save_failed");
    Html(format!(
        "<div id=\"notification-tray\" class=\"space-y-1 w-full\">{flash}<div id=\"sync-toast\">{sync_toast_slot}</div><div id=\"cta\"></div><div id=\"aria-announcer\" class=\"sr-only\" role=\"status\" aria-live=\"polite\" aria-atomic=\"true\"></div></div><template id=\"desktop-download-complete\" data-message=\"{}\" data-description=\"{}\">{}</template><template id=\"desktop-download-failed\" data-message=\"{}\">{}</template><template id=\"sortable-list-save-failed\" data-message=\"{}\">{}</template>",
        escape(&download_complete),
        escape(&download_location),
        notice(&download_complete, Some(&download_location)),
        escape(&download_failed),
        alert(&download_failed),
        escape(&order_save_failed),
        alert(&order_save_failed),
    ))
}

/// `layouts/shared/_page_header`.
pub fn page_header(title: Option<&str>, subtitle: Option<&str>) -> Html {
    let mut inner = String::new();
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        inner.push_str(&format!(
            "<div class=\"space-y-1\"><h1 class=\"text-3xl font-medium text-primary\">{}</h1>",
            escape(title)
        ));
        if let Some(subtitle) = subtitle.filter(|s| !s.is_empty()) {
            inner.push_str(&format!(
                "<p class=\"text-secondary\">{}</p>",
                escape(subtitle)
            ));
        }
        inner.push_str("</div>");
    }
    Html(format!("<header class=\"space-y-6\">{inner}</header>"))
}

/// `layouts/shared/_sidebar_resize_handle`; `side` is `left` or `right`.
pub fn sidebar_resize_handle(side: &str) -> Html {
    assert!(
        ["left", "right"].contains(&side),
        "side must be left or right"
    );
    let suffix = if side == "left" { "Left" } else { "Right" };
    let edge = if side == "left" {
        "right-0 translate-x-1/2"
    } else {
        "left-0 -translate-x-1/2"
    };
    let class = class_names([
        "group absolute inset-y-0 z-20 hidden w-2 cursor-col-resize lg:block",
        edge,
    ]);
    let attrs = Attrs::new()
        .set("class", class)
        .set("role", "separator")
        .set("tabindex", "0")
        .aria("orientation", "vertical")
        .aria("label", t(&format!("layouts.application.resize_{side}_sidebar")))
        .data(
            "action",
            format!(
                "pointerdown->sidebar-resize#start{suffix} keydown->sidebar-resize#key{suffix} dblclick->sidebar-resize#reset{suffix}"
            ),
        );
    content_tag(
        "div",
        &attrs,
        &Html::raw(
            "<span class=\"absolute inset-y-0 left-1/2 w-0.5 -translate-x-1/2 rounded-full bg-transparent transition-colors group-hover:bg-loader group-focus-visible:bg-loader\"></span>",
        ),
    )
}

/// What the user menu shows about the signed-in user.
#[derive(Clone, Debug, Default)]
pub struct MenuUser {
    pub display_name: String,
    pub email: Option<String>,
    pub initials: String,
    pub session_path: String,
    pub settings_path: String,
}

/// A query-string value the way Rails' `to_query` writes it.
fn query_escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `users/_user_menu` as the layouts use it (without the self-hosted version line, the
/// changelog and the feedback entries, which belong to features RSure does not ship). The
/// settings link remembers the page it was opened from in `return_to`.
pub fn user_menu(user: &MenuUser, return_to: &str, placement: &str, offset: i32) -> Html {
    let settings = format!(
        "{}?return_to={}",
        user.settings_path,
        query_escape(return_to)
    );
    let email = match user.email.as_deref() {
        Some(email) if email != user.display_name => {
            format!("<p class=\"text-secondary\">{}</p>", escape(email))
        }
        _ => String::new(),
    };
    let header = Html(format!(
        "<div class=\"px-4 py-3 flex items-center gap-3\"><div class=\"w-9 h-9 shrink-0\">{}</div><div class=\"overflow-hidden text-ellipsis text-sm\"><p class=\"font-medium\">{}</p>{email}</div></div>",
        avatar_html(&user.initials),
        escape(&user.display_name)
    ));
    let content = [
        MenuItem::new("link")
            .roving(false)
            .text(&t("users.user_menu.settings"))
            .icon("settings")
            .href(&settings)
            .render()
            .0,
        MenuItem::new("link")
            .roving(false)
            .text(&t("users.user_menu.contact"))
            .icon("message-square-more")
            .href("https://discord.gg/36ZGBsxYEK")
            .attr("target", "_blank")
            .attr("rel", "noopener noreferrer")
            .render()
            .0,
        MenuItem::new("divider").render().0,
        MenuItem::new("button")
            .roving(false)
            .text(&t("users.user_menu.log_out"))
            .icon("log-out")
            .href(&user.session_path)
            .method("delete")
            .render()
            .0,
    ]
    .concat();
    let popover = Popover::new()
        .variant("avatar")
        .avatar(avatar_html(&user.initials))
        .placement(placement)
        .offset(offset)
        .icon("settings")
        .aria_label(&crate::i18n::t_or(
            "users.user_menu.aria_label",
            "Open account menu",
        ))
        .header(header)
        .custom_content(Html(content))
        .render();
    Html(format!("<div data-testid=\"user-menu\">{popover}</div>"))
}

fn avatar_html(initials: &str) -> Html {
    Html(format!(
        "<div class=\"w-full h-full bg-surface-inset hover:bg-surface-inset-hover text-secondary rounded-full flex items-center justify-center text-lg uppercase relative\">{}</div>",
        escape(initials)
    ))
}

/// A `DS::Link` icon, as the wizard header and the desktop nav use it.
pub fn icon_link(icon: &str, href: &str, new_tab: bool) -> Html {
    let mut link = Link::new().variant("icon").icon(icon).href(href);
    if new_tab {
        link = link.attr("target", "_blank");
    }
    link.render()
}
