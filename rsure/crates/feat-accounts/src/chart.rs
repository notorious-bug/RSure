//! The account page's balance chart card (Sure's `UI::Account::Chart`, the non-loan branch). The
//! card shows the figure above the chart (its title, the balance, the converted balance for a
//! foreign-currency account, the scheduled balance tooltip), the chart-view select on investment
//! accounts, the period picker, and the trend and the drag-selectable series below.
//!
//! The series comes from the balance engine (`engine_balances::chartable`). Period links and the
//! chart-view select keep the activity feed's `q[...]` filters, as Sure's card does.

use chrono::NaiveDate;
use engine_balances::chartable;
use engine_balances::normalizer::View;
use kernel::db::Db;
use kernel::hooks::AccountChartBody;
use kernel::money::{FormatOptions, Money};
use kernel::period::{Period, Series};
use rust_decimal::{Decimal, RoundingStrategy};
use ui::ds::controls::Tooltip;
use ui::html::{Html, escape};
use ui::i18n::t;
use ui::partials::trend_change_money;
use ui::period_picker::{PeriodPicker, Selected};
use uuid::Uuid;

use crate::accounts::AccountDetail;
use crate::cards::{ScheduledBalance, scheduled_balance_tooltip};

/// The activity feed's `q` params the chart's links carry, as Sure's `activity_search_params`
/// permits them.
const PERMITTED_SCALARS: [&str; 6] = [
    "search",
    "start_date",
    "end_date",
    "amount",
    "amount_operator",
    "balance_updates",
];
const PERMITTED_ARRAYS: [&str; 6] = [
    "categories[]",
    "tags[]",
    "merchants[]",
    "types[]",
    "status[]",
    "reconcile_status[]",
];

/// The activity feed's filters, as (name, value) pairs in request order. A name ends in `[]` for
/// an array parameter (`categories[]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityFilters(Vec<(String, String)>);

impl ActivityFilters {
    /// The permitted `q[...]` params of a request's query.
    pub fn from_query(params: &[(String, String)]) -> Self {
        let pairs = params
            .iter()
            .filter_map(|(key, value)| {
                let rest = key.strip_prefix("q[")?;
                let (name, tail) = rest.split_once(']')?;
                let name = format!("{name}{tail}");
                let permitted = PERMITTED_SCALARS.contains(&name.as_str())
                    || PERMITTED_ARRAYS.contains(&name.as_str());
                permitted.then(|| (name, value.clone()))
            })
            .collect();
        Self(pairs)
    }

    /// The filters as the URL params they travel as: `q[search]`, `q[categories][]`.
    fn params(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|(name, value)| match name.strip_suffix("[]") {
                Some(bare) => (format!("q[{bare}][]"), value.clone()),
                None => (format!("q[{name}]"), value.clone()),
            })
            .collect()
    }

    /// The filters without the date filters equal to `period`'s dates. A preset replaces a dragged
    /// range, so the range's dates go with it; dates set to anything else were set by hand and stay.
    fn outliving(&self, period: &Period) -> Self {
        let start = period.start_date().to_string();
        let end = period.end_date().to_string();
        Self(
            self.0
                .iter()
                .filter(|(name, value)| {
                    !((name == "start_date" && *value == start)
                        || (name == "end_date" && *value == end))
                })
                .cloned()
                .collect(),
        )
    }
}

/// The facts the card is built from.
pub struct Request<'a> {
    pub account: &'a AccountDetail,
    /// The period the page asked for, before an all-time range is clamped to the account's history.
    pub requested_period: Period,
    /// The chart's view (`chart_view`): balance, holdings_balance, cash_balance or gains.
    pub view: &'a str,
    pub filters: ActivityFilters,
    /// Sure's `scheduled_entries_total_money` in the account's currency.
    pub scheduled: Decimal,
    /// The family's date, for the period picker and for converting the balance.
    pub today: NaiveDate,
    /// The family's currency, when it has one.
    pub family_currency: Option<&'a str>,
}

/// The card's data, read once; [`Chart::render`] writes it out.
pub struct Chart {
    account_id: Uuid,
    accountable_type: String,
    currency: String,
    supports_trades: bool,
    balance: Decimal,
    cash_balance: Decimal,
    scheduled: Decimal,
    period: Period,
    view: String,
    series: Series<Money>,
    comparison: String,
    converted: Option<Money>,
    filters: ActivityFilters,
    today: NaiveDate,
    /// A feature crate's own chart (the loan balance chart): its title and body replace the
    /// time-series chart and its title.
    body: Option<AccountChartBody>,
}

/// Sure's `Account#history_start_date` for an account that is not linked to a provider: the
/// earliest of its opening anchor, its entries (pending ones excluded) and its balances.
pub async fn history_start_date(db: &Db, account_id: Uuid) -> sqlx::Result<Option<NaiveDate>> {
    let sql = format!(
        "SELECT LEAST(\
           (SELECT MIN(e.date) FROM entries e \
              JOIN valuations v ON v.id = e.entryable_id AND e.entryable_type = 'Valuation' \
             WHERE e.account_id = $1 AND v.kind = 'opening_anchor'), \
           (SELECT MIN(e.date) FROM entries e WHERE e.account_id = $1 AND {pending}), \
           (SELECT MIN(b.date) FROM balances b WHERE b.account_id = $1))",
        pending = engine_balances::sql::excluding_pending("e"),
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(account_id)
        .fetch_one(db)
        .await
}

/// Sure's `UI::Account::Chart#period`: an all-time range starts where the account's history does,
/// when that is later than the range's start. Other periods are not clamped.
pub fn effective_period(period: &Period, history_start: Option<NaiveDate>) -> Period {
    if period.key() != Some("all_time") {
        return period.clone();
    }
    match history_start {
        Some(start) if start > period.start_date() => period.starting_at(start),
        _ => period.clone(),
    }
}

/// Sure's `UI::Account::Chart#comparison_label`: a series that starts after the period does is
/// compared with the history it has.
pub fn comparison_label(period: &Period, series_start: NaiveDate) -> String {
    if series_start > period.start_date() {
        t("UI.account.chart.vs_available_history")
    } else {
        period.comparison_label()
    }
}

/// Sure's `view_balance_display` and `converted_balance_display`: a gain reads with an explicit
/// "+"; the other views keep plain money formatting.
pub fn signed_display(view: &str, money: &Money) -> String {
    if view == "gains" && money.amount() > Decimal::ZERO {
        format!("+{}", money.format())
    } else {
        money.format()
    }
}

/// Sure's `UI::Account::Chart#title`: the label of the figure above the chart. None for an
/// investment view Sure has no title for.
pub fn title_key(accountable_type: &str, view: &str) -> Option<&'static str> {
    Some(match accountable_type {
        "Investment" | "Crypto" => match view {
            "balance" => "UI.account.chart.title.total_account_value",
            "holdings_balance" => "UI.account.chart.title.holdings_value",
            "cash_balance" => "UI.account.chart.title.cash_value",
            "gains" => "UI.account.chart.title.total_gains",
            _ => return None,
        },
        "Property" => "UI.account.chart.title.estimated_property_value",
        "Vehicle" => "UI.account.chart.title.estimated_vehicle_value",
        "CreditCard" | "OtherLiability" => "UI.account.chart.title.debt_balance",
        "Loan" => "UI.account.chart.title.remaining_principal_balance",
        _ => "UI.account.chart.title.balance",
    })
}

/// The balance engine's view for a chart view name; an unknown name draws the balance.
fn engine_view(view: &str) -> View {
    match view {
        "cash_balance" => View::CashBalance,
        "holdings_balance" => View::HoldingsBalance,
        "gains" => View::Gains,
        _ => View::Balance,
    }
}

/// Sure's `Account#supports_trades?` for the account types this crate serves.
fn supports_trades(accountable_type: &str) -> bool {
    accountable_type == "Investment"
}

/// Reads the card's data: the clamped period, the series and the converted balance.
pub async fn build(db: &Db, request: Request<'_>) -> Result<Chart, kernel::AppError> {
    let account = request.account;
    let id = account.id;
    let history_start = if request.requested_period.key() == Some("all_time") {
        history_start_date(db, id).await?
    } else {
        None
    };
    let period = effective_period(&request.requested_period, history_start);
    let cash_balance: Option<Option<Decimal>> =
        sqlx::query_scalar("SELECT cash_balance FROM accounts WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await?;
    let series =
        chartable::balance_series(db, id, &period, engine_view(request.view), None).await?;
    let comparison = if series.values().is_empty() {
        period.comparison_label()
    } else {
        comparison_label(&period, series.start_date())
    };

    let base = match request.view {
        "gains" => series
            .values()
            .last()
            .map_or(Decimal::ZERO, |point| point.value.amount()),
        _ => account.balance,
    };
    let converted = match (
        request.family_currency,
        Money::try_new(base, &account.currency),
    ) {
        (Some(family), Ok(money)) if family != account.currency => money
            .exchange_to(db, family, request.today, None)
            .await
            .ok(),
        _ => None,
    };

    Ok(Chart {
        account_id: id,
        accountable_type: account.accountable_type.clone(),
        currency: account.currency.clone(),
        supports_trades: supports_trades(&account.accountable_type),
        balance: account.balance,
        cash_balance: cash_balance.flatten().unwrap_or(Decimal::ZERO),
        scheduled: request.scheduled,
        period,
        view: request.view.to_string(),
        series,
        comparison,
        converted,
        filters: request.filters,
        today: request.today,
        body: None,
    })
}

/// `money` in `currency` at no decimal places, as Sure's scheduled balance tooltip formats it.
fn money_no_decimals(amount: Decimal, currency: &str) -> String {
    Money::try_new(amount, currency)
        .map(|money| {
            money.format_with(&FormatOptions {
                precision: Some(0),
                ..Default::default()
            })
        })
        .unwrap_or_default()
}

impl Chart {
    /// The main indicator's money for the chart's view.
    fn view_money(&self) -> Option<Money> {
        let amount = match self.view.as_str() {
            "holdings_balance" => self.balance - self.cash_balance,
            "cash_balance" => self.cash_balance,
            "gains" => self
                .series
                .values()
                .last()
                .map_or(Decimal::ZERO, |point| point.value.amount()),
            _ => self.balance,
        };
        Money::try_new(amount, &self.currency).ok()
    }

    /// Sure's `scheduled_entries_total_money.amount.abs.round.nonzero?` (round half away from zero,
    /// as Ruby rounds): the tooltip shows once the scheduled amount is a whole number other than zero.
    fn has_scheduled(&self) -> bool {
        self.scheduled
            .abs()
            .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
            != Decimal::ZERO
    }

    /// Sure's `accounts/_scheduled_balance_tooltip`, at no decimal places.
    fn scheduled_tooltip(&self) -> Html {
        let scheduled = if self.scheduled > Decimal::ZERO {
            format!("+{}", money_no_decimals(self.scheduled, &self.currency))
        } else {
            money_no_decimals(self.scheduled, &self.currency)
        };
        scheduled_balance_tooltip(&ScheduledBalance {
            current: &money_no_decimals(self.balance, &self.currency),
            scheduled: &scheduled,
            projected: &money_no_decimals(self.balance + self.scheduled, &self.currency),
        })
    }

    /// Sure's `investments/_value_tooltip` for an investment account: the cash and holdings that make
    /// up the balance, then the scheduled entries and the projected balance once they have posted.
    fn investment_tooltip(&self) -> Html {
        let holdings = self.balance - self.cash_balance;
        let mut body = format!(
            "<div class=\"text-inverse\">{description}</div>\
             <div class=\"flex pt-3\">\
             <div class=\"text-inverse opacity-70\">{cash_label}</div>\
             <div class=\"text-inverse ml-auto\"><p>{cash}</p></div>\
             </div>\
             <div class=\"flex\">\
             <div class=\"text-inverse opacity-70\">{holdings_label}</div>\
             <div class=\"text-inverse ml-auto\"><p>{holdings}</p></div>\
             </div>\
             <hr class=\"my-2 border-inverse\">\
             <div class=\"flex\">\
             <div class=\"text-inverse opacity-70\">{total_label}</div>\
             <div class=\"text-inverse font-bold ml-auto\"><p>{total}</p></div>\
             </div>",
            description = escape(&t("investments.value_tooltip.total_value_tooltip")),
            cash_label = escape(&t("investments.value_tooltip.cash")),
            cash = escape(&money_no_decimals(self.cash_balance, &self.currency)),
            holdings_label = escape(&t("investments.value_tooltip.holdings")),
            holdings = escape(&money_no_decimals(holdings, &self.currency)),
            total_label = escape(&t("investments.value_tooltip.total")),
            total = escape(&money_no_decimals(self.balance, &self.currency)),
        );
        if self.has_scheduled() {
            let scheduled = if self.scheduled > Decimal::ZERO {
                format!("+{}", money_no_decimals(self.scheduled, &self.currency))
            } else {
                money_no_decimals(self.scheduled, &self.currency)
            };
            let projected = money_no_decimals(self.balance + self.scheduled, &self.currency);
            body.push_str(&format!(
                "<div class=\"flex\">\
                 <div class=\"text-inverse opacity-70\">{scheduled_label}</div>\
                 <div class=\"text-inverse ml-auto privacy-sensitive\"><p>{scheduled}</p></div>\
                 </div>\
                 <hr class=\"my-2 border-inverse\">\
                 <div class=\"flex\">\
                 <div class=\"text-inverse font-bold opacity-70\">{projected_label}</div>\
                 <div class=\"text-inverse font-bold ml-auto privacy-sensitive\"><p>{projected}</p></div>\
                 </div>",
                scheduled_label = escape(&t("investments.value_tooltip.scheduled")),
                scheduled = escape(&scheduled),
                projected_label = escape(&t("investments.value_tooltip.projected")),
                projected = escape(&projected),
            ));
        }
        Tooltip::new()
            .placement("right")
            .offset(10)
            .cross_axis(50)
            .content(Html(body))
            .render()
    }

    fn chart_params(&self) -> Vec<(String, String)> {
        if self.supports_trades {
            vec![("chart_view".to_string(), self.view.clone())]
        } else {
            self.body
                .as_ref()
                .map(|body| body.link_params.clone())
                .unwrap_or_default()
        }
    }

    /// A preset's link: the chart view and the activity filters, less a dragged range's dates.
    fn preset_params(&self) -> Vec<(String, String)> {
        let filters = if self.period.key().is_some() {
            self.filters.clone()
        } else {
            self.filters.outliving(&self.period)
        };
        let mut params = self.chart_params();
        params.extend(filters.params());
        params
    }

    /// The custom row re-applies the range already shown, so it keeps every activity filter.
    fn custom_params(&self) -> Vec<(String, String)> {
        let mut params = self.chart_params();
        params.extend(self.filters.params());
        params
    }

    /// The chart-view select's hidden fields: a dragged range (a custom period) and the activity
    /// filters, so switching views keeps both.
    fn chart_view_hidden_fields(&self) -> Vec<(String, String)> {
        let mut fields = Vec::new();
        if self.period.key().is_none() {
            fields.push((
                "start_date".to_string(),
                self.period.start_date().to_string(),
            ));
            fields.push(("end_date".to_string(), self.period.end_date().to_string()));
        }
        fields.extend(self.filters.params());
        fields
    }

    fn chart_view_select(&self) -> Html {
        let options = [
            ("UI.account.chart.views.total_value", "balance"),
            ("UI.account.chart.views.holdings", "holdings_balance"),
            ("UI.account.chart.views.cash", "cash_balance"),
            ("UI.account.chart.views.gains", "gains"),
        ];
        let inputs: String = self
            .chart_view_hidden_fields()
            .iter()
            .map(|(name, value)| {
                format!(
                    "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                    escape(name),
                    escape(value)
                )
            })
            .collect();
        let choices: String = options
            .iter()
            .map(|(key, value)| {
                let selected = if *value == self.view { " selected" } else { "" };
                format!(
                    "<option value=\"{value}\"{selected}>{}</option>",
                    escape(&t(key))
                )
            })
            .collect();
        Html(format!(
            "<form action=\"/accounts/{id}\" method=\"get\" data-controller=\"auto-submit-form\">\
             {inputs}\
             <select name=\"chart_view\" id=\"chart_view\" \
             class=\"bg-container border border-secondary rounded-lg text-sm pr-7 cursor-pointer text-primary focus:outline-hidden focus:ring-0\" \
             autocomplete=\"off\" data-auto-submit-form-target=\"auto\">{choices}</select>\
             </form>",
            id = self.account_id,
        ))
    }

    fn period_picker(&self) -> Html {
        let url = format!("/accounts/{}", self.account_id);
        let selected = match self
            .body
            .as_ref()
            .and_then(|body| body.selected_period_key.clone())
        {
            Some(key) => Selected::Key(key),
            None => Selected::Period(self.period.clone()),
        };
        let mut picker = PeriodPicker::new(selected, &url, self.today)
            .extra_params_owned(self.preset_params())
            .custom_extra_params_owned(self.custom_params());
        if let Some(periods) = self.body.as_ref().and_then(|body| body.periods.as_ref()) {
            let options: Vec<(&str, &str)> = periods
                .iter()
                .map(|(key, label)| (key.as_str(), label.as_str()))
                .collect();
            picker = picker.options(&options);
        }
        picker.render()
    }

    /// Replaces the time-series chart (and its title) with a feature crate's own chart body.
    pub fn with_body(mut self, body: Option<AccountChartBody>) -> Self {
        self.body = body;
        self
    }

    /// The card: its figures and controls, then the Turbo frame with the trend and the chart.
    pub fn render(&self) -> Html {
        let id = self.account_id;
        let title = match &self.body {
            Some(body) => body.title.clone(),
            None => title_key(&self.accountable_type, &self.view)
                .map(t)
                .unwrap_or_default(),
        };
        let tooltip = if self.supports_trades {
            self.investment_tooltip().0
        } else if self.has_scheduled() {
            self.scheduled_tooltip().0
        } else {
            String::new()
        };
        let figure = self
            .view_money()
            .map(|money| signed_display(&self.view, &money))
            .unwrap_or_default();
        let converted = self
            .converted
            .as_ref()
            .map(|money| {
                format!(
                    "<p class=\"text-sm font-medium text-secondary privacy-sensitive\">{}</p>",
                    escape(&signed_display(&self.view, money))
                )
            })
            .unwrap_or_default();
        let select = if self.supports_trades {
            self.chart_view_select().0
        } else {
            String::new()
        };
        let change = match self.body.as_ref().and_then(|body| body.change.clone()) {
            Some(change) => Some(change),
            None => self
                .series
                .trend()
                .map(|trend| (trend, self.comparison.clone())),
        };
        let trend = change
            .map(|(trend, comparison)| {
                format!(
                    "<div class=\"px-4\">{}</div>",
                    trend_change_money(&trend, Some(comparison.as_str())).0
                )
            })
            .unwrap_or_default();
        let chart = if self.series.values().is_empty() {
            format!(
                "<div class=\"w-full h-full flex items-center justify-center\">\
                 <p class=\"text-secondary text-sm\">{}</p></div>",
                escape(&t("UI.account.chart.no_data_available"))
            )
        } else {
            format!(
                "<div id=\"lineChart\" class=\"w-full h-full privacy-sensitive\" \
                 data-controller=\"time-series-chart\" \
                 data-time-series-chart-selectable-value=\"true\" \
                 data-time-series-chart-linked-range-params-value=\"{}\" \
                 data-time-series-chart-reset-params-value=\"{}\" \
                 data-time-series-chart-data-value=\"{}\"></div>",
                escape(r#"[["q[start_date]","q[end_date]"]]"#),
                escape(r#"["page"]"#),
                escape(&self.series.as_json().to_string()),
            )
        };
        let frame_chart = match &self.body {
            Some(body) => body.html.clone(),
            None => format!("<div class=\"h-64 pb-4\">{chart}</div>"),
        };
        Html(format!(
            "<div id=\"chart_account_{id}\" class=\"bg-container shadow-border-xs rounded-xl space-y-2\">\
             <div class=\"flex justify-between flex-col-reverse lg:flex-row gap-2 px-4 pt-4 mb-2\">\
             <div class=\"space-y-2 w-full\">\
             <div class=\"flex items-center gap-1\">\
             <p class=\"text-sm font-medium text-secondary\">{title}</p>{tooltip}\
             </div>\
             <div class=\"flex flex-row gap-2 items-baseline\">\
             <p class=\"text-primary text-3xl font-medium truncate privacy-sensitive\">{figure}</p>{converted}\
             </div>\
             </div>\
             <div class=\"flex items-center gap-2\">{select}{picker}</div>\
             </div>\
             <turbo-frame id=\"chart_details_account_{id}\">\
             {trend}\
             {frame_chart}\
             </turbo-frame>\
             </div>",
            title = escape(&title),
            figure = escape(&figure),
            picker = self.period_picker().0,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 9).expect("a date")
    }

    fn years_ago(years: u32) -> NaiveDate {
        today()
            .checked_sub_months(chrono::Months::new(12 * years))
            .expect("a date")
    }

    /// Sure's `all_time` period whose family's oldest entry is `oldest`.
    fn all_time_since(oldest: NaiveDate) -> Period {
        Period::all_time(today(), Some(oldest + chrono::Months::new(1)), None)
    }

    #[test]
    fn renders_positive_gains_with_explicit_plus_sign() {
        let gain = Money::new(Decimal::from(100), "USD");

        assert_eq!(signed_display("gains", &gain), "+$100.00");
    }

    #[test]
    fn does_not_sign_non_gains_views() {
        let balance = Money::new(Decimal::from(100), "USD");

        assert_eq!(signed_display("balance", &balance), balance.format());
        assert!(!signed_display("balance", &balance).starts_with('+'));
    }

    #[test]
    fn negative_gains_keep_plain_money_formatting() {
        let loss = Money::new(Decimal::from(-100), "USD");

        assert_eq!(signed_display("gains", &loss), "-$100.00");
    }

    #[test]
    fn converted_amount_is_signed_like_the_main_indicator_for_foreign_currency_accounts() {
        let main = Money::new(Decimal::from(100), "EUR");
        let converted = Money::new(Decimal::from(110), "USD");

        assert_eq!(signed_display("gains", &main), "+€100.00");
        assert_eq!(signed_display("gains", &converted), "+$110.00");
    }

    #[test]
    fn scopes_all_time_period_to_account_history_start_date_when_history_postdates_family_oldest_entry_date()
     {
        kernel::i18n::ensure_loaded();
        let account_opening = today() - chrono::Days::new(60);
        let period = all_time_since(years_ago(5));

        let effective = effective_period(&period, Some(account_opening));

        assert_eq!(effective.key(), Some("all_time"));
        assert_eq!(effective.start_date(), account_opening);
        assert_eq!(effective.end_date(), today());
        assert_eq!(effective.interval(), "1 day");
    }

    #[test]
    fn does_not_clamp_non_all_time_periods_even_if_account_opening_postdates_period_start() {
        let account_opening = today() - chrono::Days::new(10);
        let last_30 = Period::from_key("last_30_days", today()).expect("a preset");

        let effective = effective_period(&last_30, Some(account_opening));

        assert_eq!(effective.key(), Some("last_30_days"));
        assert_eq!(effective.start_date(), today() - chrono::Days::new(30));
    }

    #[test]
    fn unlinked_account_with_trade_2_years_ago_clamps_all_time_to_2_years_with_1_week_interval() {
        let two_years_ago = years_ago(2);
        let period = all_time_since(years_ago(10));

        let effective = effective_period(&period, Some(two_years_ago));

        assert_eq!(effective.key(), Some("all_time"));
        assert_eq!(effective.start_date(), two_years_ago);
        assert_eq!(effective.interval(), "1 week");
    }

    #[test]
    fn unlinked_account_with_trade_10_years_ago_clamps_all_time_to_10_years_with_1_month_interval()
    {
        let ten_years_ago = years_ago(10);
        let period = all_time_since(years_ago(15));

        let effective = effective_period(&period, Some(ten_years_ago));

        assert_eq!(effective.key(), Some("all_time"));
        assert_eq!(effective.start_date(), ten_years_ago);
        assert_eq!(effective.interval(), "1 month");
    }

    #[test]
    fn unlinked_account_on_5y_period_does_not_clamp_period_and_shows_full_timeframe_comparison() {
        kernel::i18n::ensure_loaded();
        let two_years_ago = years_ago(2);
        let last_5 = Period::from_key("last_5_years", today()).expect("a preset");

        let effective = effective_period(&last_5, Some(two_years_ago));

        assert_eq!(effective.key(), Some("last_5_years"));
        assert_eq!(effective.start_date(), years_ago(5));
        assert_eq!(effective.interval(), "1 week");

        let last_10 = Period::from_key("last_10_years", today()).expect("a preset");
        let ten = effective_period(&last_10, Some(two_years_ago));
        assert_eq!(ten.key(), Some("last_10_years"));
        assert_eq!(ten.start_date(), years_ago(10));
        assert_eq!(ten.interval(), "1 month");

        assert_eq!(
            comparison_label(&effective, years_ago(5)),
            "vs. 5 years ago"
        );
    }

    #[test]
    fn empty_account_with_nil_history_start_date_leaves_all_time_period_unchanged() {
        let period = all_time_since(years_ago(5));

        let effective = effective_period(&period, None);

        assert_eq!(effective, period);
    }
}
