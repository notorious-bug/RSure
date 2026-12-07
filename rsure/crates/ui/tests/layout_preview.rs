//! Writes the layouts as static files under `target/layout-preview/` for looking at in a browser:
//! `application.html` and the others, with the built `assets/` next to them. The files link to
//! `assets/...` relatively, so they open from disk. JavaScript modules do not run from `file://`,
//! so this shows the markup and CSS only, not the Stimulus behaviour.

use std::path::PathBuf;

use ui::{
    assets,
    html::Html,
    layouts::{AuthTab, Layout, LayoutUser, MenuUser, Page, Slots},
};

fn out_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/layout-preview")
}

fn relative(html: &str) -> String {
    html.replace("\"/assets/", "\"assets/")
        .replace("'/assets/", "'assets/")
        .replace("(/assets/", "(assets/")
        .replace("\"/logo-pwa.png", "\"logo-pwa.png")
}

const ACCOUNTS: &str = r#"<div class="space-y-3 py-1">
  <div class="flex items-center justify-between"><h3 class="text-sm font-medium text-secondary">Accounts</h3></div>
  <ul class="space-y-1 text-sm">
    <li class="flex justify-between rounded-lg bg-container px-3 py-2 shadow-border-xs"><span class="text-primary font-medium">Checking</span><span class="text-secondary">$4,210.55</span></li>
    <li class="flex justify-between px-3 py-2"><span class="text-primary">Savings</span><span class="text-secondary">$12,000.00</span></li>
    <li class="flex justify-between px-3 py-2"><span class="text-primary">Visa</span><span class="text-secondary">-$832.10</span></li>
  </ul>
  <p class="text-xs text-secondary">Sample content standing in for the sidebar-accounts slot.</p>
</div>"#;

fn signed_in(theme: &str) -> Layout {
    kernel::i18n::ensure_loaded();
    Layout {
        user: Some(LayoutUser {
            id: "00000000-0000-4000-8000-000000000001".into(),
            theme: Some(theme.into()),
            show_sidebar: true,
            menu: MenuUser {
                display_name: "Ada Lovelace".into(),
                email: Some("ada@example.com".into()),
                initials: "AL".into(),
                session_path: "/sessions/1".into(),
                settings_path: "/accounts".into(),
            },
        }),
        current_path: "/transactions".into(),
        slots: Slots {
            sidebar_accounts: Html::raw(ACCOUNTS),
            sidebar_accounts_mobile: Html::raw(ACCOUNTS),
            ..Slots::default()
        },
        ..Layout::default()
    }
}

#[test]
fn writes_the_layout_preview() {
    let dir = out_dir();
    for (url, bytes) in assets::all() {
        let path = dir.join(url.trim_start_matches('/'));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    let body = Html::raw(
        "<div class=\"space-y-4\"><h1 class=\"text-2xl font-medium text-primary\">Transactions</h1><p class=\"text-secondary\">An empty page in the application layout.</p></div>",
    );
    let page = Page::new(body.clone())
        .title("Preview")
        .breadcrumbs(&[("Home", Some("/")), ("Transactions", None)]);
    let mut auth = Page::new(Html::raw(
        "<p class=\"text-center text-secondary\">Form goes here</p>",
    ));
    auth.auth_tab = Some(AuthTab::SignIn);

    let files = [
        ("application.html", signed_in("light").application(&page)),
        (
            "application-dark.html",
            signed_in("dark").application(&page),
        ),
        ("auth.html", Layout::default().auth(&auth)),
        (
            "blank.html",
            Layout::default().blank(&Page::new(body.clone())),
        ),
        ("settings.html", signed_in("light").settings(&page)),
        ("wizard.html", signed_in("light").wizard(&Page::new(body))),
    ];
    let css = assets::asset_path("tailwind.css")
        .and_then(|url| assets::asset_bytes(&url))
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap();
    for (name, html) in files {
        let html = relative(html.as_str());
        std::fs::write(dir.join(name), &html).unwrap();
        // A copy with the stylesheet inlined, for viewers that do not resolve relative links.
        let start = html
            .find("<link rel=\"stylesheet\" href=\"assets/tailwind-")
            .unwrap();
        let end = start + html[start..].find("/>").unwrap() + 2;
        let inlined = format!("{}<style>{css}</style>{}", &html[..start], &html[end..]);
        std::fs::write(dir.join(name.replace(".html", ".standalone.html")), inlined).unwrap();
    }

    assert!(dir.join("application.html").exists());
}
