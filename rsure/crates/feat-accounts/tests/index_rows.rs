//! The accounts index rows: the family total, whole-row clicks, the excluded-from-reports
//! indicator, and the toggles that the index's menu will send.

mod common;

use axum::http::{Method, StatusCode};
use common::{SignedIn, body, location};
use kernel::test_support::identify;
use scraper::{ElementRef, Html, Selector};
use ui::icons::icon;

fn select<'a>(doc: &'a Html, css: &str) -> Vec<ElementRef<'a>> {
    doc.select(&Selector::parse(css).unwrap()).collect()
}

/// The `d` attributes of the paths of `html`'s SVG icon.
fn icon_paths(html: &str) -> Vec<String> {
    let doc = Html::parse_fragment(html);
    select(&doc, "path")
        .into_iter()
        .map(|path| path.value().attr("d").unwrap_or_default().to_string())
        .collect()
}

const INDICATOR: &str = "Excluded from reports";

#[tokio::test]
async fn should_get_index() {
    let app = SignedIn::new().await;

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    let doc = Html::parse_document(&body(response).await);
    assert!(!select(&doc, "p.ml-auto.privacy-sensitive").is_empty());
}

#[tokio::test]
async fn index_delegates_whole_row_account_clicks_to_the_account_link() {
    let app = SignedIn::new().await;
    let id = identify("depository");

    let response = app.get("/accounts").await;

    let doc = Html::parse_document(&body(response).await);
    let rows = select(
        &doc,
        &format!("turbo-frame#account_{id} [data-controller='clickable-row']"),
    );
    assert_eq!(rows.len(), 1);
    let row = rows[0];
    assert_eq!(
        row.value().attr("data-action"),
        Some("click->clickable-row#open")
    );
    let link = row
        .select(&Selector::parse("a[data-clickable-row-target='link']").unwrap())
        .next()
        .expect("the row has its account link");
    assert_eq!(
        link.value().attr("href"),
        Some(format!("/accounts/{id}").as_str())
    );
}

#[tokio::test]
async fn index_shows_the_excluded_from_reports_indicator_with_its_explanation() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    sqlx::query("UPDATE accounts SET exclude_from_reports = true WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    let doc = Html::parse_document(&body(response).await);
    let frame = format!("turbo-frame#account_{id}");
    let panels: Vec<ElementRef> = select(&doc, &format!("{frame} [role='tooltip']"))
        .into_iter()
        .filter(|node| node.text().collect::<String>().trim() == INDICATOR)
        .collect();
    assert_eq!(
        panels.len(),
        1,
        "expected a tooltip panel with the indicator text"
    );
    let panel = panels[0];
    assert!(
        panel
            .select(&Selector::parse("svg").unwrap())
            .next()
            .is_none(),
        "the tooltip panel should show text, not the icon"
    );

    let panel_id = panel.value().attr("id").unwrap();
    let trigger = select(&doc, &format!("{frame} [aria-describedby='{panel_id}']"));
    assert_eq!(trigger.len(), 1);
    assert_eq!(trigger[0].value().name(), "button");
    let trigger_html = trigger[0].html();
    assert_eq!(
        icon_paths(&trigger_html),
        icon_paths(&icon("eye-off").0),
        "the trigger should be the eye-off icon"
    );
}

#[tokio::test]
async fn index_omits_the_excluded_from_reports_indicator_for_included_accounts() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    sqlx::query("UPDATE accounts SET exclude_from_reports = false WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();

    let response = app.get("/accounts").await;

    let doc = Html::parse_document(&body(response).await);
    let frame = format!("turbo-frame#account_{id}");
    assert!(
        select(&doc, &format!("{frame} [role='tooltip']"))
            .into_iter()
            .all(|node| node.text().collect::<String>().trim() != INDICATOR)
    );
    let frame_text: String = select(&doc, &frame)
        .into_iter()
        .flat_map(|node| node.text())
        .collect();
    assert!(!frame_text.contains(INDICATOR));
}

#[tokio::test]
async fn disabling_an_account_keeps_it_visible_on_index() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = $1")
        .bind(id)
        .execute(&*app.db)
        .await
        .unwrap();
    let name: String = sqlx::query_scalar("SELECT name FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app.get("/accounts").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(body(response).await.contains(&name));
}

#[tokio::test]
async fn toggle_active_disables_and_re_enables_an_account() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let status = || async {
        sqlx::query_scalar::<_, String>("SELECT status FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .unwrap()
    };
    let path = format!("/accounts/{id}/toggle_active");

    let response = app.send(Method::PATCH, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(status().await, "disabled");

    let response = app.send(Method::PATCH, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert_eq!(status().await, "active");
}

#[tokio::test]
async fn toggle_exclude_from_reports_toggles_the_flag_on_an_account() {
    let app = SignedIn::new().await;
    let id = identify("depository");
    let excluded = || async {
        sqlx::query_scalar::<_, bool>("SELECT exclude_from_reports FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_one(&*app.db)
            .await
            .unwrap()
    };
    let path = format!("/accounts/{id}/toggle_exclude_from_reports");
    assert!(!excluded().await);

    let response = app.send(Method::PATCH, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/accounts");
    assert!(excluded().await);

    let response = app.send(Method::PATCH, &path, "").await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(!excluded().await);
}
