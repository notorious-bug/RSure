//! The sync toast slot: visible while a sync of the family is pending or syncing, gone when it
//! has completed, with the completion stream carrying the refresh toast.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::IntoResponse;
use axum_extra::extract::cookie::SignedCookieJar;
use chrono::Utc;
use http_body_util::BodyExt;
use kernel::AppState;
use kernel::auth::{cookie_key, session_cookie};
use kernel::models::{NewSync, Session, SyncRecord, SyncStatus};
use kernel::test_support::{self, TestDb, identify};
use tower::ServiceExt;

struct Page {
    db: TestDb,
    state: AppState,
    router: Router,
    cookie: String,
}

impl Page {
    async fn signed_in() -> Self {
        let db = test_support::test_db().await;
        test_support::fixtures(&db).await.unwrap();
        let mut state = test_support::app_state(&db);
        state.hooks = std::sync::Arc::new(app::registries().1);
        let session = Session::create(
            &db,
            identify("family_admin"),
            None,
            None,
            Utc::now().naive_utc(),
        )
        .await
        .unwrap();
        let jar = SignedCookieJar::new(cookie_key(&state.config.secret_key_base))
            .add(session_cookie(session.id));
        let response = jar.into_response();
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        Self {
            router: app::app(state.clone()),
            db,
            state,
            cookie,
        }
    }

    async fn accounts_page(&self) -> String {
        let request = Request::builder()
            .uri(format!("/accounts/{}", identify("depository")))
            .header(header::COOKIE, &self.cookie)
            .body(Body::empty())
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn family(&self) -> uuid::Uuid {
        sqlx::query_scalar("SELECT family_id FROM users WHERE id = $1")
            .bind(identify("family_admin"))
            .fetch_one(&*self.db)
            .await
            .unwrap()
    }
}

const TOAST: &str = "data-controller=\"sync-toast element-removal\"";

#[tokio::test]
async fn the_toast_is_absent_when_nothing_is_syncing() {
    let page = Page::signed_in().await;

    assert!(!page.accounts_page().await.contains(TOAST));
}

#[tokio::test]
async fn the_toast_shows_while_an_account_sync_is_pending_and_goes_when_it_completes() {
    let page = Page::signed_in().await;
    let mut new = NewSync::new("Account", identify("depository"), Utc::now().naive_utc());
    new.status = SyncStatus::Syncing;
    let sync = SyncRecord::insert(&page.db, new).await.unwrap().id;
    assert!(page.accounts_page().await.contains(TOAST));

    sqlx::query("UPDATE syncs SET status = 'completed' WHERE id = $1")
        .bind(sync)
        .execute(&*page.db)
        .await
        .unwrap();

    assert!(!page.accounts_page().await.contains(TOAST));
}

#[tokio::test]
async fn the_toast_shows_while_a_family_sync_is_pending() {
    let page = Page::signed_in().await;
    let family = page.family().await;
    SyncRecord::insert(
        &page.db,
        NewSync::new("Family", family, Utc::now().naive_utc()),
    )
    .await
    .unwrap();

    assert!(page.accounts_page().await.contains(TOAST));
}

#[tokio::test]
async fn completion_renders_the_toast_replacing_the_sync_toast_element() {
    let page = Page::signed_in().await;
    let family = page.family().await;

    let streams = page
        .state
        .hooks
        .render_sync_complete_streams(
            &page.state,
            kernel::hooks::FamilyContext { family_id: family },
        )
        .await;

    let html: String = streams.into_iter().map(Result::unwrap).collect();
    assert!(html.contains("<turbo-stream action=\"replace\" target=\"sync-toast\">"));
    assert!(html.contains(TOAST));
}
