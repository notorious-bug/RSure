//! The All bills view (`bills/all.html.erb`): the management table with its filters.

use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use ui::html::Html;

use crate::engine::occurrence_generator::Clock;
use crate::web::bills::partials;

/// `GET /bills?view=all`. Work in progress.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    query: &[(String, String)],
    clock: Clock,
) -> Result<Html, AppError> {
    let _ = (db, current, query, clock);
    Ok(Html(partials::view_switcher("all")))
}
