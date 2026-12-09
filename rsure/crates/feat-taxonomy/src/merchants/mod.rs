//! Merchants (Sure's `FamilyMerchantsController` and `MerchantsController`): the family's merchant
//! list and its dialogs, the merge, and a merchant's page with its transactions. Provider
//! merchants, merchant logos and the AI enhancement are out of scope.

mod family;
mod family_views;
mod show;

use axum::Router;
use axum::routing::{delete, get, patch, post};
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/merchants/{id}", get(show::show))
        .route("/merchants/{id}/clear_filter", delete(show::clear_filter))
        .route("/family_merchants", get(family::index).post(family::create))
        .route("/family_merchants.json", post(family::create_json))
        .route("/family_merchants/new", get(family::new))
        .route("/family_merchants/merge", get(family::merge))
        .route(
            "/family_merchants/perform_merge",
            post(family::perform_merge),
        )
        .route("/family_merchants/{id}/edit", get(family::edit))
        .route(
            "/family_merchants/{id}",
            patch(family::update)
                .put(family::update)
                .delete(family::destroy),
        )
}
