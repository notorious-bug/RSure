//! The bill drawer (`bills/drawer.html.erb`): one bill's current cycle, what it costs and the verb.

use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::models::RecurringTransaction;
use ui::html::Html;
use uuid::Uuid;

use crate::engine::occurrence_generator::Clock;

/// The drawer's frame source for a bill, as `bill_path(series, display: "drawer", occurrence:)`.
pub fn drawer_src(series: Uuid, occurrence: Option<Uuid>) -> String {
    super::partials::bill_drawer_path(series, occurrence)
}

/// The drawer body. Work in progress.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    series: &RecurringTransaction,
    occurrence: Option<Uuid>,
    clock: Clock,
) -> Result<Html, AppError> {
    let _ = (db, current, series, occurrence, clock);
    Ok(Html(String::new()))
}
