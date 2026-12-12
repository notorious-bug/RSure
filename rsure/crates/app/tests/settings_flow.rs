use app::app;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use kernel::test_support;
use tower::ServiceExt;

async fn request(app: &Router, method: &str, path: &str, cookie: &str, fields: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(fields.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn cookie(response: &Response, name: &str) -> String {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().split(';').next().unwrap())
        .find(|value| value.split_once('=').is_some_and(|(key, _)| key == name))
        .unwrap_or_else(|| panic!("missing {name} cookie in {response:?}"))
        .to_owned()
}

async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 2_000_000).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn csrf(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(!html.contains("Translation missing:"), "untranslated form");
    html.split_once("name=\"csrf-token\" content=\"")
        .and_then(|(_, tail)| tail.split_once('"'))
        .unwrap()
        .0
        .to_owned()
}

#[tokio::test]
async fn first_registration_onboarding_logout_and_login_use_the_app_router() {
    let db = test_support::test_db().await;
    let app = app(test_support::app_state(&db));

    let landing = request(&app, "GET", "/", "", "").await;
    assert_eq!(landing.headers()[header::LOCATION], "/registration/new");
    let form = request(&app, "GET", "/registration/new", "", "").await;
    let anonymous = cookie(&form, "csrf_token");
    let token = csrf(form).await;
    let credentials = "user[email]=owner%40example.test&user[password]=Example123%21&user[password_confirmation]=Example123%21";
    let rejected = request(&app, "POST", "/registration", &anonymous, credentials).await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let registration = format!("authenticity_token={token}&{credentials}");
    let (first, second) = tokio::join!(
        request(&app, "POST", "/registration", &anonymous, &registration),
        request(&app, "POST", "/registration", &anonymous, &registration),
    );
    let (registered, rejected) = if first.status().is_redirection() {
        (first, second)
    } else {
        (second, first)
    };
    assert!(
        registered.status().is_redirection(),
        "{:?}",
        registered.status()
    );
    assert_eq!(rejected.status(), StatusCode::NOT_FOUND);
    assert_eq!(registered.headers()[header::LOCATION], "/onboarding");
    let session = cookie(&registered, "session_token");
    let closed = request(&app, "GET", "/registration/new", "", "").await;
    assert_eq!(closed.status(), StatusCode::NOT_FOUND);

    let onboarding = request(&app, "GET", "/onboarding", &session, "").await;
    assert_eq!(onboarding.status(), StatusCode::OK);
    let preferences = request(&app, "GET", "/onboarding/preferences", &session, "").await;
    let token = csrf(preferences).await;
    let (user_id, session_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT user_id, id FROM sessions")
            .fetch_one(&*db)
            .await
            .unwrap();
    let saved = request(
        &app,
        "POST",
        &format!("/users/{user_id}"),
        &session,
        &format!("_method=patch&authenticity_token={token}&user[first_name]=Owner&user[family_attributes][currency]=EUR&user[family_attributes][locale]=it&user[family_attributes][timezone]=Europe%2FRome&user[family_attributes][date_format]=%25d%2F%25m%2F%25Y&user[set_onboarding_preferences_at]=1&user[redirect_to]=tools"),
    )
    .await;
    assert!(saved.status().is_redirection(), "{}", body(saved).await);
    let currencies_saved = request(
        &app,
        "PATCH",
        "/settings/preferences",
        &session,
        &format!("authenticity_token={token}&user[family_attributes][enabled_currencies][]=USD&user[family_attributes][enabled_currencies][]=JPY"),
    )
    .await;
    assert_eq!(
        currencies_saved.headers()[header::LOCATION],
        "/settings/preferences"
    );
    let enabled: Vec<String> = sqlx::query_scalar("SELECT enabled_currencies FROM families")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(enabled, ["EUR", "JPY", "USD"]);
    let home = request(&app, "GET", "/", &session, "").await;
    assert_eq!(home.headers()[header::LOCATION], "/accounts");
    let accounts = request(&app, "GET", "/accounts", &session, "").await;
    assert_eq!(accounts.status(), StatusCode::OK);
    let currencies = request(&app, "GET", "/currencies/jpy", &session, "").await;
    assert_eq!(currencies.status(), StatusCode::OK);
    assert!(body(currencies).await.contains("\"iso_code\":\"JPY\""));

    let family: (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as("SELECT currency, locale, date_format, timezone FROM families")
        .fetch_one(&*db)
        .await
        .unwrap();
    assert_eq!(
        family,
        (
            Some("EUR".into()),
            Some("it".into()),
            Some("%d/%m/%Y".into()),
            Some("Europe/Rome".into())
        )
    );

    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('EUR', 'USD', '2026-03-15', 1.25, NOW(), NOW())",
    )
    .execute(&*db)
    .await
    .unwrap();
    let rate = request(
        &app,
        "GET",
        "/exchange_rate?from=eur&to=Usd&date=2026-03-16",
        &session,
        "",
    )
    .await;
    assert_eq!(rate.status(), StatusCode::OK);
    assert_eq!(body(rate).await, r#"{"rate":1.25}"#);
    let unknown = request(&app, "GET", "/currencies/unknown", &session, "").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let missing = request(
        &app,
        "GET",
        "/exchange_rate?from=EUR&to=JPY&date=2026-03-16",
        &session,
        "",
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    let today = kernel::period::today_in("Europe/Rome");
    let yesterday = today.pred_opt().unwrap();
    sqlx::query(
        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('EUR', 'GBP', $1, 0.85, NOW(), NOW()), ('EUR', 'GBP', $2, 0.92, NOW(), NOW())",
    )
    .bind(yesterday)
    .bind(today)
    .execute(&*db)
    .await
    .unwrap();
    let default_date = request(&app, "GET", "/exchange_rate?from=EUR&to=GBP", &session, "").await;
    assert_eq!(default_date.status(), StatusCode::OK);
    assert_eq!(body(default_date).await, r#"{"rate":0.92}"#);
    let explicit_date = request(
        &app,
        "GET",
        &format!("/exchange_rate?from=EUR&to=GBP&date={yesterday}"),
        &session,
        "",
    )
    .await;
    assert_eq!(explicit_date.status(), StatusCode::OK);
    assert_eq!(body(explicit_date).await, r#"{"rate":0.85}"#);

    let tab = request(
        &app,
        "PUT",
        "/current_session",
        &session,
        &format!("authenticity_token={token}&current_session[tab_key]=account_sidebar_tab&current_session[tab_value]=asset"),
    )
    .await;
    assert_eq!(tab.status(), StatusCode::OK);
    let ignored = request(
        &app,
        "PATCH",
        "/current_session",
        &session,
        &format!("authenticity_token={token}&current_session[tab_key]=untrusted&current_session[tab_value]=asset"),
    )
    .await;
    assert_eq!(ignored.status(), StatusCode::OK);
    let untrusted: Option<String> = sqlx::query_scalar(
        "SELECT data #>> '{tab_preferences,untrusted}' FROM sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(untrusted, None);
    let preferred: String = sqlx::query_scalar(
        "SELECT data #>> '{tab_preferences,account_sidebar_tab}' FROM sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(&*db)
    .await
    .unwrap();
    assert_eq!(preferred, "asset");

    let password_form = request(&app, "GET", "/password/edit", &session, "").await;
    assert_eq!(password_form.status(), StatusCode::OK);
    let changing = format!(
        "authenticity_token={token}&user[password]=Replacement123%21&user[password_confirmation]=Replacement123%21"
    );
    let rejected = request(
        &app,
        "PATCH",
        "/password",
        &session,
        &format!("{changing}&user[password_challenge]=wrong"),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let changed = request(
        &app,
        "PATCH",
        "/password",
        &session,
        &format!("{changing}&user[password_challenge]=Example123%21"),
    )
    .await;
    assert!(changed.status().is_redirection(), "{:?}", changed.status());
    let logout = request(
        &app,
        "POST",
        &format!("/sessions/{session_id}"),
        &session,
        &format!("_method=delete&authenticity_token={token}"),
    )
    .await;
    assert_eq!(logout.headers()[header::LOCATION], "/sessions/new");
    let login = request(&app, "GET", "/sessions/new", "", "").await;
    let anonymous = cookie(&login, "csrf_token");
    let token = csrf(login).await;
    let signed_in = request(
        &app,
        "POST",
        "/sessions",
        &anonymous,
        &format!(
            "authenticity_token={token}&email=owner%40example.test&password=Replacement123%21"
        ),
    )
    .await;
    assert_eq!(signed_in.headers()[header::LOCATION], "/");
    assert_eq!(
        request(
            &app,
            "GET",
            "/accounts",
            &cookie(&signed_in, "session_token"),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn only_admin_can_change_automatic_transaction_names_for_the_family() {
    use axum::response::IntoResponse;
    use axum_extra::extract::cookie::SignedCookieJar;
    use kernel::auth::{SESSION_COOKIE, cookie_key, csrf::token, session_cookie};
    use kernel::models::Session;
    use kernel::test_support::identify;

    let db = test_support::test_db().await;
    test_support::fixtures(&db).await.unwrap();
    let state = test_support::app_state(&db);
    let secret = state.config.secret_key_base.clone();
    let app = app(state);

    let family_id = identify("dylan_family");
    sqlx::query("UPDATE families SET auto_generate_transaction_names = false WHERE id = $1")
        .bind(family_id)
        .execute(&*db)
        .await
        .unwrap();

    for (user, submitted, expected) in [
        ("family_member", "1", false),
        ("family_admin", "1", true),
        ("family_admin", "0", false),
    ] {
        let session = Session::create(
            &db,
            identify(user),
            None,
            None,
            chrono::Utc::now().naive_utc(),
        )
        .await
        .unwrap();
        let session_cookie = SignedCookieJar::new(cookie_key(&secret))
            .add(session_cookie(session.id))
            .into_response();
        let response = request(
            &app,
            "PATCH",
            "/settings/appearance",
            &cookie(&session_cookie, SESSION_COOKIE),
            &format!(
                "authenticity_token={}&family[auto_generate_transaction_names]={submitted}",
                token(&secret, session.id)
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/settings/appearance");
        let automatic_names: bool = sqlx::query_scalar(
            "SELECT auto_generate_transaction_names FROM families WHERE id = $1",
        )
        .bind(family_id)
        .fetch_one(&*db)
        .await
        .unwrap();
        assert_eq!(automatic_names, expected, "{user} submitted {submitted}");
    }
}
