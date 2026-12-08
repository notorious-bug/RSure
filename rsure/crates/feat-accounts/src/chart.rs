//! The account page's balance chart card (Sure's `UI::Account::Chart`).
//!
//! This is the seam the chart workstream fills in. For now the card carries what Sure shows above
//! the chart (its title, the balance and the scheduled balance tooltip) and the no-data body Sure
//! draws until a balance series exists. The period picker, the trend and the series come with the
//! balance engine.

use ui::html::Html;
use ui::i18n::t;
use uuid::Uuid;

/// What the card shows above its chart.
pub struct Frame<'a> {
    pub account_id: Uuid,
    pub accountable_type: &'a str,
    /// The balance already formatted in its currency.
    pub balance: &'a str,
    pub scheduled_tooltip: Option<Html>,
}

/// `render`: the chart card for the account, with the no-data body.
pub fn render(frame: Frame<'_>) -> Html {
    let id = frame.account_id;
    let tooltip = frame.scheduled_tooltip.map(|tip| tip.0).unwrap_or_default();
    Html(format!(
        "<div id=\"chart_account_{id}\" class=\"bg-container shadow-border-xs rounded-xl space-y-2\">\
         <div class=\"flex justify-between flex-col-reverse lg:flex-row gap-2 px-4 pt-4 mb-2\">\
         <div class=\"space-y-2 w-full\">\
         <div class=\"flex items-center gap-1\">\
         <p class=\"text-sm font-medium text-secondary\">{title}</p>{tooltip}\
         </div>\
         <div class=\"flex flex-row gap-2 items-baseline\">\
         <p class=\"text-primary text-3xl font-medium truncate privacy-sensitive\">{balance}</p>\
         </div>\
         </div>\
         </div>\
         <turbo-frame id=\"chart_details_account_{id}\">\
         <div class=\"h-64 pb-4\">\
         <div class=\"w-full h-full flex items-center justify-center\">\
         <p class=\"text-secondary text-sm\">{no_data}</p>\
         </div>\
         </div>\
         </turbo-frame>\
         </div>",
        title = ui::html::escape(&t(title_key(frame.accountable_type))),
        balance = ui::html::escape(frame.balance),
        no_data = ui::html::escape(&t("UI.account.chart.no_data_available")),
    ))
}

/// Sure's `UI::Account::Chart#title` for the balance view: what the figure above the chart is.
pub fn title_key(accountable_type: &str) -> &'static str {
    match accountable_type {
        "Investment" | "Crypto" => "UI.account.chart.title.total_account_value",
        "Property" => "UI.account.chart.title.estimated_property_value",
        "Vehicle" => "UI.account.chart.title.estimated_vehicle_value",
        "CreditCard" | "OtherLiability" => "UI.account.chart.title.debt_balance",
        "Loan" => "UI.account.chart.title.remaining_principal_balance",
        _ => "UI.account.chart.title.balance",
    }
}
