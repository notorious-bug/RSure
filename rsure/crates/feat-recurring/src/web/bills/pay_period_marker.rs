//! The pay-period marker drawn between a month's rows (`bills/_pay_period_marker.html.erb`), ported with
//! the paycheck views (P2b). The overview calls [`render`]; until P2b lands it draws nothing.

use kernel::models::RecurringTransaction;
use rust_decimal::Decimal;

/// The marker for a paycheck period: the income date, the amount due before the next payday.
/// Seam: P2b replaces the empty body with the partial's markup.
pub fn render(
    _period: &crate::engine::paycheck_planner::Period,
    _due_total: Decimal,
    _currency: &str,
) -> String {
    String::new()
}

/// Keeps the series type in the module's public surface for the paycheck port.
pub type Series = RecurringTransaction;
