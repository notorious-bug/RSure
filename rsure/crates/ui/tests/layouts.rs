//! The layouts: Sure's `footer_test`, `nav_item_view_test` and `layout_accessibility_test`, the
//! document shell, and the layouts that need no user compared with what Sure renders.

mod common;

use common::*;
use kernel::{auth::flash::Flash, hooks::Hooks};
use ui::{
    html::Html,
    layouts::{
        AuthTab, Layout, LayoutUser, Legal, MenuUser, NavItem, Page, Slots, family_stream,
        layout_slots,
        parts::{footer, nav_item},
    },
};
use uuid::Uuid;

fn legal(privacy: Option<&str>, terms: Option<&str>) -> Legal {
    Legal {
        privacy_url: privacy.map(str::to_string),
        terms_url: terms.map(str::to_string),
    }
}

fn page_footer(legal: Legal) -> Html {
    footer(2026, "FOSS", "Sure", &legal)
}

fn signed_in() -> Layout {
    Layout {
        user: Some(LayoutUser {
            id: "user-1".into(),
            theme: Some("dark".into()),
            show_sidebar: true,
            menu: MenuUser {
                display_name: "Ada Lovelace".into(),
                email: Some("ada@example.com".into()),
                initials: "AL".into(),
                session_path: "/sessions/abc".into(),
                settings_path: "/accounts".into(),
            },
        }),
        csrf_token: Some("tok&en".into()),
        nonce: "n0nce".into(),
        current_path: "/transactions/new".into(),
        ..Layout::default()
    }
}

// ---- footer_test

#[test]
fn leaves_out_both_legal_links_when_neither_url_is_configured() {
    let html = page_footer(legal(None, None));

    assert_no_selector(&html, "footer a");
    assert_selector(&html, "footer");
}

#[test]
fn treats_empty_legal_urls_as_unset() {
    let from_env = Legal::from_values(Some(""), Some(""));

    assert_eq!(None, from_env.privacy_url);
    assert_eq!(None, from_env.terms_url);
    assert_no_selector(&page_footer(from_env), "footer a");
}

#[test]
fn links_both_legal_pages_when_both_urls_are_configured() {
    let html = page_footer(legal(
        Some("https://example.com/privacy"),
        Some("https://example.com/terms"),
    ));

    assert_selector_text(&html, "footer a[href='/privacy']", "Privacy Policy");
    assert_selector_text(&html, "footer a[href='/terms']", "Terms of Service");
    assert_selector_text(&html, "footer span", "•");
}

#[tokio::test]
async fn labels_the_legal_links_in_the_requests_locale() {
    kernel::i18n::ensure_loaded();
    let html = kernel::i18n::scope("nb", async {
        (
            page_footer(legal(
                Some("https://example.com/privacy"),
                Some("https://example.com/terms"),
            )),
            kernel::i18n::t("layouts.shared.footer.privacy_policy"),
            kernel::i18n::t("layouts.shared.footer.terms_of_service"),
        )
    })
    .await;

    assert_selector_text(&html.0, "footer a[href='/privacy']", &html.1);
    assert_selector_text(&html.0, "footer a[href='/terms']", &html.2);
    assert_ne!("Privacy Policy", html.1);
}

#[test]
fn links_only_the_configured_privacy_page_without_a_separator() {
    let html = page_footer(legal(Some("https://example.com/privacy"), None));

    assert_selector_text(&html, "footer a[href='/privacy']", "Privacy Policy");
    assert_eq!(1, count(&html, "footer a"));
    assert_no_selector(&html, "footer span");
}

#[test]
fn links_only_the_configured_terms_page_without_a_separator() {
    let html = page_footer(legal(None, Some("https://example.com/terms")));

    assert_selector_text(&html, "footer a[href='/terms']", "Terms of Service");
    assert_eq!(1, count(&html, "footer a"));
    assert_no_selector(&html, "footer span");
}

// ---- nav_item_view_test

fn transactions(active: bool) -> NavItem {
    NavItem::new("Transactions", "/transactions", "credit-card", active)
}

#[test]
fn active_nav_item_carries_aria_current_page() {
    assert!(
        nav_item(&transactions(true))
            .as_str()
            .contains("aria-current=\"page\"")
    );
}

#[test]
fn inactive_nav_item_omits_aria_current() {
    assert!(
        !nav_item(&transactions(false))
            .as_str()
            .contains("aria-current")
    );
}

#[test]
fn nav_item_marks_the_active_entry_with_the_indicator() {
    let active = nav_item(&transactions(true));
    let inactive = nav_item(&transactions(false));

    assert_selector(&active, ".bg-nav-indicator");
    assert_no_selector(&inactive, ".bg-nav-indicator");
    assert_selector_text(&active, "p.text-primary", "Transactions");
}

// ---- layout_accessibility_test

#[test]
fn application_layout_renders_skip_link_pointing_at_main_and_a_main_with_id_main() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().application(&Page::new(Html::raw("<p>Body</p>")));

    assert_selector_text(&html, "a[href=\"#main\"]", "Skip to main content");
    assert_selector(&html, "main#main");
}

#[test]
fn settings_layout_renders_skip_link_pointing_at_main_and_a_main_with_id_main() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().settings(&Page::new(Html::raw("<p>Body</p>")));

    assert_selector_text(&html, "a[href=\"#main\"]", "Skip to main content");
    assert_selector(&html, "main#main");
}

// ---- the shell

#[test]
fn the_head_carries_the_csrf_and_csp_meta_tags_and_nonced_inline_scripts() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().blank(&Page::new(Html::default()).title("Hello"));

    assert_eq!(
        Some("tok&en".to_string()),
        attr(&html, "meta[name='csrf-token']", "content")
    );
    assert_eq!(
        Some("authenticity_token".to_string()),
        attr(&html, "meta[name='csrf-param']", "content")
    );
    assert_eq!(
        Some("n0nce".to_string()),
        attr(&html, "meta[name='csp-nonce']", "content")
    );
    assert_selector_text(&html, "title", "Hello");
    assert_selector(&html, "link[rel=stylesheet][href^='/assets/tailwind-']");
    assert_selector(&html, "script[type=importmap][nonce='n0nce']");
    assert_selector(&html, "script[type=module][nonce='n0nce']");
    // Every inline script carries the nonce, so the CSP lets it run.
    assert_eq!(
        count(&html, "script:not([src])"),
        count(&html, "script:not([src])[nonce='n0nce']")
    );
    assert!(html.as_str().contains("localStorage.theme === 'dark'"));
    assert!(
        html.as_str()
            .contains("localStorage.getItem('privacyMode') === 'true'")
    );
}

#[test]
fn the_head_leaves_out_the_csrf_meta_tags_without_a_token() {
    kernel::i18n::ensure_loaded();
    let html = Layout::default().blank(&Page::new(Html::default()));

    assert_no_selector(&html, "meta[name='csrf-token']");
    assert_selector_text(&html, "title", "Sure");
}

#[test]
fn the_document_applies_the_users_theme() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().blank(&Page::new(Html::default()));
    let anon = Layout::default().blank(&Page::new(Html::default()));

    assert_eq!(Some("dark".into()), attr(&html, "html", "data-theme"));
    assert_eq!(
        Some("dark".into()),
        attr(&html, "html", "data-theme-user-preference-value")
    );
    assert_eq!(Some("system".into()), attr(&anon, "html", "data-theme"));
    assert_eq!(
        Some("theme viewport".into()),
        attr(&html, "html", "data-controller")
    );
}

#[test]
fn flash_messages_render_in_the_notification_tray() {
    kernel::i18n::ensure_loaded();
    let layout = Layout::default().flash(&Flash::notice("Saved <it>"));
    let html = layout.blank(&Page::new(Html::default()));

    assert_selector_text(&html, "#notification-tray p.text-primary", "Saved <it>");
    assert_selector(&html, "#notification-tray #sync-toast");
    assert_selector(&html, "#notification-tray #aria-announcer[role=status]");

    let alert = Layout::default()
        .flash(&Flash::alert("Nope"))
        .blank(&Page::new(Html::default()));
    assert_selector(&alert, "#notification-tray .bg-destructive");
}

#[test]
fn the_shell_has_the_modal_and_drawer_frames_and_the_confirm_dialog() {
    kernel::i18n::ensure_loaded();
    let html = Layout::default().blank(&Page::new(Html::default()));

    assert_selector(&html, "turbo-frame#modal");
    assert_selector(&html, "turbo-frame#drawer:not([src])");
    assert_selector(&html, "dialog[data-controller*='confirm-dialog']");
    assert_eq!(
        3,
        count(&html, "[data-confirm-dialog-target=confirmButton]")
    );
    assert_selector_text(&html, "[data-confirm-dialog-target=title]", "Are you sure?");

    let mut page = Page::new(Html::default());
    page.drawer_src = Some("/bills/1".into());
    let drawer = Layout::default().blank(&page);
    assert_eq!(
        Some("/bills/1".into()),
        attr(&drawer, "turbo-frame#drawer", "src")
    );
}

// ---- application

#[test]
fn application_lists_the_v1_sections_in_the_desktop_and_mobile_nav() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().application(&Page::new(Html::raw("<p>Body</p>")));

    for path in ["/", "/transactions", "/bills", "/reports", "/budgets"] {
        assert_eq!(
            2,
            count(&html, &format!("nav a[href='{path}'].group")),
            "{path}"
        );
    }
    // /transactions/new is under /transactions, so that entry is current in both bars.
    assert_eq!(2, count(&html, "a[aria-current=page]"));
    assert_selector(&html, "a[href='/transactions'][aria-current=page]");
    assert_no_selector(&html, "a[href='/'][aria-current=page]");
}

#[test]
fn application_wires_the_layout_controllers_and_the_sidebar() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().application(&Page::new(Html::raw("<p>Body</p>")));

    assert_selector(
        &html,
        "[data-controller='app-layout privacy-mode sidebar-resize'][data-app-layout-user-id-value='user-1']",
    );
    assert_selector(
        &html,
        "[data-app-layout-target=leftSidebar][data-sidebar-resize-target=leftSidebar]",
    );
    assert_selector(&html, "#sidebar-scroll[data-controller=preserve-scroll]");
    assert_selector(
        &html,
        "[role=separator][aria-label='Resize the accounts sidebar']",
    );
    assert_selector(&html, "[data-app-layout-target=mobileSidebar]");
    assert_selector(
        &html,
        "main#main[data-app-layout-target=content][data-viewport-target=content]",
    );
    assert_selector(&html, "[data-testid=user-menu]");
    assert_selector(&html, "button[data-privacy-mode-target=toggle]");
    assert_selector(&html, "body[data-controller=notification-tray]");
    assert_selector(&html, "[data-notification-tray-target=tray]");
    assert_selector(&html, "p");
    assert_selector_text(&html, "main p", "Body");
    // The right (assistant) sidebar is not part of RSure.
    assert_no_selector(&html, "[data-app-layout-target=rightSidebar]");
}

#[test]
fn application_collapses_the_sidebar_for_a_user_who_closed_it() {
    kernel::i18n::ensure_loaded();
    let mut layout = signed_in();
    layout.user.as_mut().unwrap().show_sidebar = false;
    let html = layout.application(&Page::new(Html::default()));

    assert_selector(
        &html,
        "[data-app-layout-target=leftSidebar][inert].w-0.border-r-0",
    );
    assert!(html.as_str().contains("left: false"));
}

#[test]
fn application_renders_what_the_slots_and_page_provide() {
    kernel::i18n::ensure_loaded();
    let layout = signed_in().slots(Slots {
        sidebar_accounts: Html::raw("<ul id='accounts-slot'></ul>"),
        sidebar_accounts_mobile: Html::raw("<ul id='accounts-mobile-slot'></ul>"),
        sync_toast: Html::raw("<i id='toast-slot'></i>"),
        stream_source: Html::raw("<turbo-stream-source id='stream'></turbo-stream-source>"),
    });
    let page = Page::new(Html::default()).breadcrumbs(&[("Home", Some("/")), ("Accounts", None)]);
    let html = layout.application(&page);

    assert_selector(&html, "#sidebar-scroll #accounts-slot");
    assert_selector(
        &html,
        "[data-app-layout-target=mobileSidebar] #accounts-mobile-slot",
    );
    assert_selector(&html, "#sync-toast #toast-slot");
    assert_selector(&html, "body > turbo-stream-source#stream");
    assert_selector_text(&html, "[data-breadcrumbs] a[href='/']", "Home");
    assert_selector_text(&html, "[data-breadcrumbs] span.text-primary", "Accounts");
}

const SECRET: &str = "test-secret-key-base";

async fn state_with(hooks: Hooks) -> (kernel::AppState, kernel::test_support::TestDb) {
    let db = kernel::test_support::test_db().await;
    let mut state = kernel::test_support::app_state(&db);
    state.hooks = std::sync::Arc::new(hooks);
    (state, db)
}

#[tokio::test]
async fn slots_come_from_the_registered_hooks_and_the_family_stream() {
    let mut hooks = Hooks::default();
    hooks.set_sidebar_accounts(|_state, context| async move {
        let suffix = if context.mobile { "-mobile" } else { "" };
        Ok(format!(
            "<ul id='accounts-{}{suffix}'></ul>",
            context.user_id
        ))
    });
    hooks.set_sync_toast(|_state, _context| async move { Ok("<i id='toast'></i>".to_string()) });
    let (state, _db) = state_with(hooks).await;
    let (family, user) = (Uuid::from_u128(1), Uuid::from_u128(2));

    let slots = layout_slots(&state, family, user).await;

    assert_eq!(
        format!("<ul id='accounts-{user}'></ul>"),
        slots.sidebar_accounts.0
    );
    assert_eq!(
        format!("<ul id='accounts-{user}-mobile'></ul>"),
        slots.sidebar_accounts_mobile.0
    );
    assert_eq!("<i id='toast'></i>", slots.sync_toast.0);
    assert_eq!(
        kernel::events::turbo_stream_source(SECRET, &family_stream(family)),
        slots.stream_source.0
    );
}

#[tokio::test]
async fn empty_hooks_leave_the_slots_empty_and_a_failing_hook_does_not_break_the_page() {
    let (state, _db) = state_with(Hooks::default()).await;
    let slots = layout_slots(&state, Uuid::nil(), Uuid::nil()).await;
    assert!(slots.sidebar_accounts.is_empty() && slots.sync_toast.is_empty());
    assert!(!slots.stream_source.is_empty());

    let mut hooks = Hooks::default();
    hooks.set_sidebar_accounts(|_s, _c| async { anyhow::bail!("boom") });
    let (state, _db) = state_with(hooks).await;
    let slots = layout_slots(&state, Uuid::nil(), Uuid::nil()).await;
    assert!(slots.sidebar_accounts.is_empty());
}

#[test]
fn application_keeps_the_sidebar_scroll_script_nonced() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().application(&Page::new(Html::default()));

    assert!(html.as_str().contains("window.__sidebarScrollPreserve"));
    assert!(html.as_str().contains("\"credit_card\""));
    assert!(!html.as_str().contains("__GROUP_KEYS__"));
}

// ---- the other layouts

#[test]
fn auth_switches_between_sign_in_and_sign_up() {
    kernel::i18n::ensure_loaded();
    let mut page = Page::new(Html::raw("<p>Form</p>"));
    page.auth_tab = Some(AuthTab::SignIn);
    let html = Layout::default().auth(&page);

    assert_selector_text(&html, "a[href='/session/new'].bg-surface", "Sign in");
    assert_selector_text(
        &html,
        "a[href='/registration/new'].text-secondary",
        "Create account",
    );
    assert_selector(&html, "footer");
    assert_selector_text(&html, "p", "Form");

    page.auth_tab = None;
    assert_no_selector(&Layout::default().auth(&page), "a[href='/session/new']");
}

#[test]
fn wizard_defaults_the_back_and_cancel_links_to_the_root() {
    kernel::i18n::ensure_loaded();
    let html = Layout::default().wizard(&Page::new(Html::raw("<p>Step</p>")));

    assert_selector(&html, "header a[href='/']");
    assert_eq!(2, count(&html, "header a[href='/']"));

    let mut page = Page::new(Html::default());
    page.previous_path = Some("/back".into());
    page.cancel_path = Some("/cancel".into());
    let html = Layout::default().wizard(&page);
    assert_selector(&html, "header a[href='/back']");
    assert_selector(&html, "header a[href='/cancel']");
}

#[test]
fn settings_shows_the_title_actions_and_nav() {
    kernel::i18n::ensure_loaded();
    let mut page = Page::new(Html::raw("<p>Body</p>"));
    page.page_title = Some("Profile".into());
    page.page_actions = Some(Html::raw("<button id='act'>Go</button>"));
    page.settings_nav = Html::raw("<nav id='settings-nav'></nav>");
    let html = signed_in().settings(&page);

    assert_selector_text(&html, "h1", "Profile");
    assert_selector(&html, ".ml-auto #act");
    assert_selector(&html, "#settings-nav-container #settings-nav");
}

#[test]
fn print_opens_the_print_dialog_with_a_nonced_script() {
    kernel::i18n::ensure_loaded();
    let html = signed_in().print(&Page::new(Html::raw("<p>Report</p>")));

    assert_selector(&html, "meta[name=robots][content='noindex, nofollow']");
    assert_selector(&html, ".print-container p");
    assert_selector(&html, "script[nonce='n0nce']");
    assert!(html.as_str().contains("window.print()"));
}

// ---- compared with Sure's output

#[test]
fn the_layouts_without_a_user_match_what_sure_renders() {
    kernel::i18n::ensure_loaded();
    let page = || Page::new(Html::raw("<p>Body</p>"));
    let layout = Layout::default();

    assert_golden_body("layout_blank", &layout.blank(&page()));
    assert_golden_body("layout_onboardings", &layout.onboardings(&page()));
    assert_golden_body("layout_auth", &layout.auth(&page()));
    assert_golden_body("layout_wizard", &layout.wizard(&page()));
    assert_golden_body("layout_print", &layout.print(&page()));
}

#[test]
fn the_application_layout_matches_what_sure_renders_around_the_account_sidebar() {
    kernel::i18n::ensure_loaded();
    let mut layout = signed_in();
    let user = layout.user.as_mut().unwrap();
    user.id = "11111111-1111-4111-8111-111111111111".into();
    user.menu.session_path = "/sessions/22222222-2222-4222-8222-222222222222".into();
    layout.csrf_token = None;
    layout.current_path = "/".into();
    layout.slots.stream_source = Html::raw(
        "<turbo-cable-stream-source channel=\"Turbo::StreamsChannel\" signed-stream-name=\"x\"></turbo-cable-stream-source>",
    );
    // Ruby rendered without a request: its path is "/" but its full path is empty.
    let page = Page::new(Html::raw("<p>Body</p>"))
        .breadcrumbs(&[("Home", Some("/")), ("Application", None)]);
    let rendered = layout.application(&page);
    let rendered = Html::raw(
        rendered
            .as_str()
            .replace("?return_to=%2F\"", "?return_to=\""),
    );

    assert_golden_body_without(
        "layout_application",
        &rendered,
        &[
            "id=\"account-sidebar-tabs\"",
            // Menu entries for features RSure does not ship.
            "href=\"/changelog\"",
            "a:href=\"/bills\"",
            "button:toggleRightSidebar",
            "data-app-layout-target=\"rightSidebar\"",
            "a:href=\"/chats\"",
            "data-controller=\"release-highlight\"",
            "script:Expand/Collapse all for the account sidebar",
        ],
    );
}
