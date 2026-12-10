//! Sure's `properties_controller_test` for the overview update: the name, the subtype, the
//! institution and the notes of a property.

mod common;

use axum::http::Method;
use common::SignedIn;
use kernel::test_support::identify;
use sqlx::Row;
use uuid::Uuid;

#[tokio::test]
async fn updating_the_property_overview_stores_its_name_subtype_institution_and_notes() {
    let app = SignedIn::new().await;
    let id: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM accounts a JOIN properties p ON p.id = a.accountable_id \
          WHERE a.family_id = $1 AND a.accountable_type = 'Property' LIMIT 1",
    )
    .bind(identify("dylan_family"))
    .fetch_one(&*app.db)
    .await
    .unwrap();
    let property: Uuid = sqlx::query_scalar("SELECT accountable_id FROM accounts WHERE id = $1")
        .bind(id)
        .fetch_one(&*app.db)
        .await
        .unwrap();

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}"),
            &format!(
                "account[name]=Updated+Property&account[balance]=550000&account[currency]=USD\
                 &account[institution_name]=Updated+Lender&account[institution_domain]=updatedlender.example\
                 &account[notes]=Updated+property+notes\
                 &account[accountable_attributes][id]={property}\
                 &account[accountable_attributes][subtype]=condominium"
            ),
        )
        .await;

    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let account = sqlx::query(
        "SELECT name, institution_name, institution_domain, notes FROM accounts WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(account.get::<String, _>("name"), "Updated Property");
    assert_eq!(
        account
            .get::<Option<String>, _>("institution_name")
            .as_deref(),
        Some("Updated Lender")
    );
    assert_eq!(
        account
            .get::<Option<String>, _>("institution_domain")
            .as_deref(),
        Some("updatedlender.example")
    );
    assert_eq!(
        account.get::<Option<String>, _>("notes").as_deref(),
        Some("Updated property notes")
    );
    let subtype: Option<String> =
        sqlx::query_scalar("SELECT subtype FROM properties WHERE id = $1")
            .bind(property)
            .fetch_one(&*app.db)
            .await
            .unwrap();
    assert_eq!(subtype.as_deref(), Some("condominium"));
}
