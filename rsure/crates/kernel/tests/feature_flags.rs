//! Ported from Sure's `test/lib/feature_flags_test.rb`, plus `FeatureGuardable`.

use axum::body::to_bytes;
use axum::http::{StatusCode, header};
use kernel::feature_flags::{db_sso_providers, guard_feature, intro_ui};

#[test]
fn db_sso_providers_is_true_when_auth_providers_source_is_db_in_production() {
    assert!(db_sso_providers(Some("db"), true, false));
    assert!(db_sso_providers(Some("DB"), true, false));
}

#[test]
fn db_sso_providers_defaults_to_yaml_in_production_when_auth_providers_source_is_unset() {
    assert!(!db_sso_providers(None, true, true));
    assert!(!db_sso_providers(Some(""), true, true));
}

#[test]
fn db_sso_providers_defaults_to_db_for_self_hosted_mode_outside_production() {
    assert!(db_sso_providers(None, false, true));
    assert!(!db_sso_providers(None, false, false));
    assert!(!db_sso_providers(Some("yaml"), false, true));
}

#[test]
fn intro_ui_is_on_for_the_intro_and_dashboard_layouts() {
    assert!(intro_ui("intro"));
    assert!(intro_ui("dashboard"));
    assert!(!intro_ui("classic"));
}

#[tokio::test]
async fn a_disabled_feature_answers_403_in_plain_text_naming_the_action() {
    assert!(guard_feature(true, "messages", "create").is_ok());

    let response = guard_feature(false, "messages", "create").unwrap_err();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], b"Feature disabled: messages#create");
}
