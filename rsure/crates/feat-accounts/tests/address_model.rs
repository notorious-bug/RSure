//! Sure's `test/models/address_test.rb`: how an address prints on one line, and the postal code it
//! stores.

mod common;

use axum::http::{Method, StatusCode};
use common::SignedIn;
use feat_accounts::{AddressParts, format_address};

const ACTIVE: &str = "account[name]=Cabin&account[balance]=250000.00&account[currency]=USD    &account[opening_balance_date]=2025-01-15&account[accountable_attributes][year_built]=1990    &account[accountable_attributes][area_value]=1500&account[accountable_attributes][area_unit]=sqft";

#[test]
fn can_print_a_formatted_address() {
    let address = AddressParts {
        line1: "123 Main St",
        locality: "San Francisco",
        region: "CA",
        country: "US",
        postal_code: "94101",
        ..Default::default()
    };

    assert_eq!(
        format_address(&address),
        "123 Main St, San Francisco, CA 94101 US"
    );
}

#[test]
fn can_print_a_formatted_address_with_line2() {
    let address = AddressParts {
        line1: "123 Main St",
        line2: "Apt 1",
        locality: "San Francisco",
        region: "CA",
        country: "US",
        postal_code: "94101",
    };

    assert_eq!(
        format_address(&address),
        "123 Main St Apt 1, San Francisco, CA 94101 US"
    );
}

#[test]
fn can_print_empty_when_address_is_empty() {
    assert_eq!(format_address(&AddressParts::default()), "");
}

#[test]
fn can_strip_extras_commas_and_spaces() {
    let address = AddressParts {
        line1: "123 Main St ,",
        locality: " San Francisco, ",
        ..Default::default()
    };

    assert_eq!(format_address(&address), "123 Main St, San Francisco");
}

#[tokio::test]
async fn accepts_alphanumeric_postal_codes() {
    let app = SignedIn::new().await;
    let id = common::active_property(&app, ACTIVE).await;

    let response = app
        .send(
            Method::PATCH,
            &format!("/properties/{id}/address"),
            "address[postal_code]=SW1A+2AA",
        )
        .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    let stored: String = sqlx::query_scalar(
        "SELECT postal_code FROM addresses WHERE addressable_type = 'Property'            AND addressable_id = (SELECT accountable_id FROM accounts WHERE id = $1)",
    )
    .bind(id)
    .fetch_one(&*app.db)
    .await
    .unwrap();
    assert_eq!(stored, "SW1A 2AA");
}
