use analytics::{investment_statement::InvestmentStatement, scope::FamilyScope};
use chrono::Utc;
use engine_balances::{
    balance_sheet::{self, BalanceSheet},
    net_worth::group_name,
};
use kernel::{
    AppState,
    auth::CurrentUser,
    error::AppError,
    money::{FormatOptions, Money},
    period::Period,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use ui::i18n::{t, t_with};

#[derive(Default)]
pub(crate) struct FinancialSectionPayloads {
    pub balance_sheet: Value,
    pub net_worth_chart: Value,
    pub investment_summary: Value,
}

pub(crate) async fn build(
    state: &AppState,
    current: &CurrentUser,
    period: &Period,
    visible: &[&str],
) -> Result<FinancialSectionPayloads, AppError> {
    let mut payloads = FinancialSectionPayloads::default();
    let now = Utc::now();
    let family_id = current.family.id;
    let today = current.family.local_date(now);
    let wants_sheet = visible.contains(&"balance_sheet");
    let wants_chart = visible.contains(&"net_worth_chart");
    let mut syncing = false;

    if wants_sheet {
        let mut sheet =
            balance_sheet::balance_sheet(&state.db, family_id, None, today.and_time(now.time()))
                .await?;
        if today != now.date_naive() {
            // FX uses the family date. Sync timestamps are stored in UTC.
            let active =
                balance_sheet::syncing_account_ids(&state.db, family_id, now.naive_utc()).await?;
            for account in sheet
                .assets
                .accounts
                .iter_mut()
                .chain(&mut sheet.liabilities.accounts)
            {
                account.syncing = active.contains(&account.id);
            }
        }
        syncing = sheet.syncing();
        payloads.balance_sheet = sheet_payload(&sheet, current);
    }

    if wants_chart {
        if !wants_sheet {
            syncing = !balance_sheet::syncing_account_ids(&state.db, family_id, now.naive_utc())
                .await?
                .is_empty();
        }
        let series = balance_sheet::net_worth_series(&state.db, family_id, None, period, None)
            .await
            .map_err(anyhow::Error::from)?;
        payloads.net_worth_chart = json!({
            "series": series.as_json(),
            "syncing": syncing,
            "comparison_label": period.comparison_label(),
        });
    }

    if visible.contains(&"investment_summary") {
        let family = FamilyScope::load(&state.db, family_id, today).await?;
        let statement = InvestmentStatement::new(state.db.clone(), family);
        if !statement.investment_accounts().await?.is_empty() {
            payloads.investment_summary = investments_payload(&statement, period).await?;
        }
    }

    Ok(payloads)
}

fn sheet_payload(sheet: &BalanceSheet, current: &CurrentUser) -> Value {
    let whole_amount = FormatOptions {
        precision: Some(0),
        ..FormatOptions::default()
    };
    let expanded = current.user.preferences().always_expanded_account_groups();
    let classifications = sheet.classification_groups().map(|classification| {
        let classification_total = classification.total();
        let groups: Vec<_> = classification.account_groups().into_iter().map(|group| {
            let key = group.key();
            let accounts: Vec<_> = group.accounts.iter().map(|account| {
                let currency = if account.currency.is_empty() { &group.currency } else { &account.currency };
                let weight = if classification_total.is_zero() { Decimal::ZERO }
                    else { account.converted_balance / classification_total * Decimal::ONE_HUNDRED };
                json!({
                    "id": account.id,
                    "name": account.name,
                    "balance": Money::new(account.balance, currency).format_with(&whole_amount),
                    "weight": weight.normalize().to_string(),
                    "weight_label": percentage(weight, 0),
                    "filled_bars": filled_bars(weight),
                })
            }).collect();
            let weight = group.weight();
            json!({
                "key": key,
                "name": group_name(&group.accountable_type),
                "color": group.color,
                "total": group.money_total().format_with(&whole_amount),
                "weight": weight.normalize().to_string(),
                "weight_label": percentage(weight, 0),
                "filled_bars": filled_bars(weight),
                "expanded": expanded.contains(&key),
                "accounts": accounts,
            })
        }).collect();
        json!({
            "classification": classification.classification,
            "name": t(&format!("pages.dashboard.balance_sheet.classifications.{}", classification.classification)),
            "icon": classification.icon(),
            "syncing": classification.syncing(),
            "total": classification.money_total().format_with(&whole_amount),
            "groups": groups,
        })
    });
    let picked: Option<Vec<uuid::Uuid>> = current
        .user
        .preferences()
        .net_cash_account_ids()
        .map(|ids| ids.iter().filter_map(|id| id.parse().ok()).collect());
    let net_cash_accounts = sheet.net_cash_accounts(picked.as_deref());
    let selected: Vec<uuid::Uuid> = net_cash_accounts.iter().map(|row| row.id).collect();
    let choices: Vec<_> = sheet
        .net_cash_account_choices()
        .into_iter()
        .map(|row| json!({"id": row.id, "name": row.name, "checked": selected.contains(&row.id)}))
        .collect();
    let net_cash = json!({
        "total": sheet.net_cash(&net_cash_accounts).format_with(&whole_amount),
        "count": net_cash_accounts.len(),
        "choices": choices,
    });
    json!({"always_expanded": expanded, "classifications": classifications, "net_cash": net_cash})
}

async fn investments_payload(
    statement: &InvestmentStatement,
    period: &Period,
) -> sqlx::Result<Value> {
    let portfolio_value = statement.portfolio_value_money().await?.format();
    let unrealized_gain = statement.unrealized_gains_trend().await?.map(|trend| {
        json!({
            "value": trend.value().format(),
            "percent": trend.percent_formatted(),
            "color": trend.color(),
        })
    });
    let holdings: Vec<_> = statement.top_holdings(5).await?.iter().map(|holding| {
        let ticker = holding.ticker();
        let name = holding.name();
        let name = if name.chars().count() > 20 {
            format!("{}...", name.chars().take(17).collect::<String>())
        } else {
            name
        };
        json!({
            "ticker": ticker,
            "name": name,
            "initials": if ticker.is_empty() { "—".to_owned() } else { ticker.chars().take(2).collect::<String>() },
            "value": ui::holding_value::render(holding.amount.as_ref(), holding.unvalued_positions, ui::holding_value::NOTE_CLASS).0,
            "weight": ui::holding_value::weight_text(holding.weight, |weight| percentage(weight, 1)),
            "return_percent": holding.trend.map(|trend| trend.percent_formatted()),
            "return_color": holding.trend.map(|trend| trend.color()),
        })
    }).collect();
    let totals = statement.totals(period).await?;
    let activity = (totals.trades_count > 0 || totals.contributions.amount() > Decimal::ZERO || totals.withdrawals.amount() > Decimal::ZERO).then(|| {
        json!({
            "label": t_with("pages.dashboard.investment_summary.period_activity", &[("period", &period.label())]),
            "contributions": totals.contributions.format(),
            "withdrawals": totals.withdrawals.format(),
            "trades_count": totals.trades_count,
        })
    });
    Ok(json!({
        "portfolio_value": portfolio_value,
        "unrealized_gain": unrealized_gain,
        "holdings": holdings,
        "activity": activity,
    }))
}

fn percentage(value: Decimal, precision: u32) -> String {
    kernel::i18n::number_to_percentage(value, precision, false)
}

fn filled_bars(weight: Decimal) -> usize {
    (0..5).filter(|i| weight > Decimal::from(i * 20)).count()
}
