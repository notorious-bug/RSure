//! The paycheck view (`bills/paycheck.html.erb`), ported with the calendar and history views (P2b).
//! Until that lands the view renders nothing but its switcher.

use kernel::AppError;
use kernel::auth::CurrentUser;
use kernel::db::Db;
use ui::html::Html;

use crate::engine::occurrence_generator::Clock;
use crate::web::bills::partials;

/// `GET /bills?view=paycheck`: the pay-period plan. Seam for the P2b port.
pub async fn page(
    db: &Db,
    current: &CurrentUser,
    query: &[(String, String)],
    clock: Clock,
) -> Result<Html, AppError> {
    let _ = (db, current, query, clock);
    Ok(Html(partials::view_switcher("paycheck")))
}
