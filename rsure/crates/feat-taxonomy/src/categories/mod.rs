//! The categories pages (Sure's `CategoriesController`, `Category::DeletionsController` and
//! `Category::DropdownsController`) and the transaction category assignment they submit.

mod controller;
mod deletions;
mod dropdowns;
mod json;
mod request;
mod views;

use axum::Router;
use axum::routing::{delete, get, patch, post};
use kernel::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/categories",
            get(controller::index).post(controller::create),
        )
        .route("/categories.json", post(controller::create_json))
        .route("/categories/new", get(controller::new))
        .route("/categories/merge", get(controller::merge))
        .route("/categories/perform_merge", post(controller::perform_merge))
        .route("/categories/destroy_all", delete(controller::destroy_all))
        .route("/categories/bootstrap", post(controller::bootstrap))
        .route("/categories/toggle_lock", patch(controller::toggle_lock))
        .route(
            "/categories/{id}",
            patch(controller::update).delete(controller::destroy),
        )
        .route("/categories/{id}/edit", get(controller::edit))
        .route("/categories/{id}/deletions/new", get(deletions::new))
        .route("/categories/{id}/deletions", post(deletions::create))
        .route("/category/dropdown", get(dropdowns::show))
        .route(
            "/transactions/{entry_id}/category",
            patch(dropdowns::assign),
        )
}
