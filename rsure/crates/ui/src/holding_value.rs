//! `shared/_holding_value.html.erb`: a rolled-up holding's family-currency value, unavailable when
//! none of its positions converts, and a count of those left out when only some do.

use kernel::money::Money;
use rust_decimal::Decimal;

use crate::{
    html::{Html, escape},
    i18n::{t, t_with},
};

/// The class of the small note under the value.
pub const NOTE_CLASS: &str = "block text-xs text-secondary";

/// The value, with the note that says why it is partial or missing.
pub fn render(amount: Option<&Money>, unvalued_positions: usize, note_class: &str) -> Html {
    let note = |text: String| {
        format!(
            "<span class=\"{}\" data-holding-value-note=\"true\">{}</span>",
            escape(note_class),
            escape(&text)
        )
    };
    match amount {
        Some(amount) if unvalued_positions > 0 => Html::raw(format!(
            "{} {}",
            escape(&amount.format()),
            note(t_with(
                "shared.holding_value.unvalued_positions",
                &[("count", &unvalued_positions)],
            ))
        )),
        Some(amount) => Html::text(amount.format()),
        None => Html::raw(format!(
            "{} {}",
            escape(&t("shared.holding_value.unavailable")),
            note(t("shared.holding_value.no_exchange_rate"))
        )),
    }
}

/// A weight formatted by `format`, or the unavailable mark for no weight.
pub fn weight_text(weight: Option<Decimal>, format: impl FnOnce(Decimal) -> String) -> String {
    weight.map_or_else(|| t("shared.holding_value.unavailable"), format)
}
