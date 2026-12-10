//! The drawer's history tab (`bills/history.html.erb`), ported with the calendar and paycheck views
//! (P2b). Until that lands the tab renders nothing.

use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use kernel::models::RecurringTransaction;
use ui::html::Html;

use crate::engine::occurrence_generator::Clock;

/// `GET /bills/:id?display=history`: the bill's settled cycles and totals. Seam for the P2b port.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    series: &RecurringTransaction,
    clock: Clock,
) -> Result<Html, AppError> {
    let _ = (db, current, series, clock);
    Ok(Html(String::new()))
}
