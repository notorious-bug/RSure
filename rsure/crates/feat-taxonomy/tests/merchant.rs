//! Port of Sure's `test/models/merchant_test.rb`.

mod common;

use common::*;
use feat_taxonomy::models::merchant::{self, MerchantForm};
use kernel::models::Merchant;
use kernel::models::NO_MERCHANT_FILTER_VALUE;

#[tokio::test]
async fn rejects_the_reserved_no_merchant_filter_sentinel_as_a_name() {
    let db = fixture_db().await;

    let error = merchant::create(
        &db,
        dylan_family(),
        MerchantForm {
            name: NO_MERCHANT_FILTER_VALUE,
            color: None,
            website_url: None,
        },
    )
    .await
    .expect_err("the sentinel is reserved");

    assert!(
        error
            .full_messages()
            .contains(&"Name is reserved".to_string())
    );
}

#[tokio::test]
async fn filter_value_returns_the_sentinel_for_the_synthetic_no_merchant_merchant_and_the_name_for_real_merchants()
 {
    let db = fixture_db().await;
    let netflix = Merchant::find_family_merchant(&db, dylan_family(), label("netflix"))
        .await
        .expect("query")
        .expect("merchant exists");

    assert_eq!(merchant::no_merchant_filter_value(), "__no_merchant__");
    assert_eq!(merchant::filter_value(&netflix), "Netflix");
}
