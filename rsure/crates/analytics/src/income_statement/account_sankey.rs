//! Port of Sure's `IncomeStatement::AccountSankey`: income categories flow through each account
//! to expense categories. An account in surplus feeds Surplus; one in deficit is fed by Deficit.
//! Transfers between accounts are drawn between the two accounts, capped by the surplus and the
//! shortfall they can move (see `transfer_funding`).

use std::collections::HashMap;

use chrono::NaiveDate;
use kernel::money::{ExchangeError, Money, UnknownCurrencyError};
use kernel::period::Period;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::IncomeStatement;
use super::category_netting::{CategoryNetting, NettedGroup, Side, side_amount, side_total};
use super::sankey::{
    Graph, INVESTED_COLOR, Node, NodeKind, Sankey, Totals, percentage, side_kind, side_node_id,
    subcategory_node_id,
};
use crate::category::Category;
use crate::sql::uuid_list;

/// The colour of an account node.
const ACCOUNT_COLOR: &str = "#737373";

#[derive(Debug, thiserror::Error)]
pub enum AccountSankeyError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    UnknownCurrency(#[from] UnknownCurrencyError),
}

/// One account's netted categories and totals for the period.
struct AccountFlow {
    account: Uuid,
    name: String,
    groups: Vec<NettedGroup>,
    income: Decimal,
    spending: Decimal,
    invested: Decimal,
}

/// How much of a deficit account's shortfall one surplus account paid, `(from, to, amount)`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Funding {
    from: Uuid,
    to: Uuid,
    value: Decimal,
}

/// A subcategory's flow summed across accounts, hanging off its parent node.
struct SubcategoryFlow {
    side: Side,
    root_id: String,
    category: Category,
    value: Decimal,
}

/// `IncomeStatement::AccountSankey.new(statement, period:).as_json`.
pub async fn build(
    statement: &IncomeStatement,
    period: &Period,
) -> Result<Sankey, AccountSankeyError> {
    let flows = account_flows(statement, period).await?;
    let income: Decimal = flows.iter().map(|flow| flow.income).sum();
    let spending: Decimal = flows.iter().map(|flow| flow.spending).sum();
    let invested: Decimal = flows.iter().map(|flow| flow.invested).sum();
    let capacity = income.max(spending + invested);
    let totals = Totals {
        income,
        spending,
        invested,
    };
    let mut graph = Graph::default();
    if !capacity.is_zero() {
        let mut subcategory_flows = Vec::new();
        let funding = transfer_funding(statement, period, &flows).await?;
        for flow in &flows {
            add_account(
                &mut graph,
                flow,
                totals,
                capacity,
                &mut subcategory_flows,
                &funding,
            );
        }
        add_transfers(&mut graph, &funding, capacity);
        add_subcategories(&mut graph, &subcategory_flows);
    }
    Ok(graph.into_sankey("net_by_account", totals))
}

/// The accounts the statement reports on, by name, each netted on its own so the netting matches
/// the category view. Accounts with no income, spending or investing are left out.
async fn account_flows(
    statement: &IncomeStatement,
    period: &Period,
) -> Result<Vec<AccountFlow>, AccountSankeyError> {
    let mut flows = Vec::new();
    for (account, name) in eligible_accounts_by_name(statement).await? {
        let scoped = IncomeStatement::new(
            statement.db().clone(),
            statement.family().clone(),
            Some(vec![account]),
        );
        let groups = CategoryNetting::new(&scoped, period).groups().await?;
        let income: Decimal = groups
            .iter()
            .map(|group| side_total(group, Side::Income))
            .sum();
        let spending: Decimal = groups
            .iter()
            .map(|group| side_total(group, Side::Expense))
            .sum();
        let invested = scoped.invested_total(period).await?.amount();
        if income.is_zero() && spending.is_zero() && invested.is_zero() {
            continue;
        }
        flows.push(AccountFlow {
            account,
            name,
            groups,
            income,
            spending,
            invested,
        });
    }
    Ok(flows)
}

/// `eligible_accounts.order(:name)`: the statement's eligible accounts, ordered by name.
async fn eligible_accounts_by_name(
    statement: &IncomeStatement,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let ids = statement.eligible_accounts().await?;
    let sql = format!(
        "SELECT id, name FROM accounts WHERE id IN ({}) ORDER BY name, id",
        uuid_list(&ids)
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(statement.db())
        .await
}

fn add_account(
    graph: &mut Graph,
    flow: &AccountFlow,
    totals: Totals,
    capacity: Decimal,
    subcategory_flows: &mut Vec<SubcategoryFlow>,
    funding: &[Funding],
) {
    let size = flow.income.max(flow.spending + flow.invested);
    let account_id = format!("account_{}", flow.account);
    let center = graph.node_or_insert(&account_id, || {
        Node::new(
            account_id.clone(),
            flow.name.clone(),
            NodeKind::Account,
            None,
        )
        .with_color(ACCOUNT_COLOR)
    });
    graph.nodes[center].value = size;
    graph.nodes[center].percentage = percentage(size, capacity);

    for group in &flow.groups {
        for (side, side_grand_total) in [
            (Side::Income, totals.income),
            (Side::Expense, totals.spending),
        ] {
            let amount = side_total(group, side);
            if amount.is_zero() {
                continue;
            }
            let root_id = side_node_id(side, &group.category);
            let root = graph.node_or_insert(&root_id, || {
                Node::new(
                    root_id.clone(),
                    group.category.name.clone(),
                    side_kind(side),
                    Some(&group.category),
                )
            });
            graph.nodes[root].value += amount;
            graph.nodes[root].percentage = percentage(graph.nodes[root].value, side_grand_total);
            let pct = percentage(amount, side_grand_total);
            if side == Side::Income {
                graph.link(root, center, amount, pct);
            } else {
                graph.link(center, root, amount, pct);
            }
            for child in &group.children {
                let value = side_amount(child.net, side);
                if !value.is_zero() {
                    add_subcategory_flow(subcategory_flows, side, &root_id, &child.category, value);
                }
            }
        }
    }

    if flow.invested > Decimal::ZERO {
        let invested = graph.node_or_insert("invested_node", || {
            Node::new(
                "invested_node".to_string(),
                "Invested".to_string(),
                NodeKind::Invested,
                None,
            )
            .with_color(INVESTED_COLOR)
        });
        graph.nodes[invested].value += flow.invested;
        graph.nodes[invested].percentage = percentage(graph.nodes[invested].value, capacity);
        graph.link(
            center,
            invested,
            flow.invested,
            percentage(flow.invested, capacity),
        );
    }

    let received: Decimal = funding
        .iter()
        .filter(|funding| funding.to == flow.account)
        .map(|funding| funding.value)
        .sum();
    let sent: Decimal = funding
        .iter()
        .filter(|funding| funding.from == flow.account)
        .map(|funding| funding.value)
        .sum();
    let net = flow.income - flow.spending - flow.invested + received - sent;
    if net.is_zero() {
        return;
    }
    let amount = net.abs();
    let (kind, id, name) = if net > Decimal::ZERO {
        (NodeKind::Surplus, "surplus_node", "Surplus")
    } else {
        (NodeKind::Deficit, "deficit_node", "Deficit")
    };
    let balance = graph.node_or_insert(id, || {
        Node::new(id.to_string(), name.to_string(), kind, None)
    });
    graph.nodes[balance].value += amount;
    graph.nodes[balance].percentage = percentage(graph.nodes[balance].value, capacity);
    let pct = percentage(amount, capacity);
    if net > Decimal::ZERO {
        graph.link(center, balance, amount, pct);
    } else {
        graph.link(balance, center, amount, pct);
    }
}

fn add_subcategory_flow(
    flows: &mut Vec<SubcategoryFlow>,
    side: Side,
    root_id: &str,
    category: &Category,
    value: Decimal,
) {
    match flows.iter_mut().find(|flow| {
        flow.side == side && flow.root_id == root_id && flow.category.id == category.id
    }) {
        Some(flow) => flow.value += value,
        None => flows.push(SubcategoryFlow {
            side,
            root_id: root_id.to_string(),
            category: category.clone(),
            value,
        }),
    }
}

/// How much of each deficit account's shortfall a surplus account paid for. Uses the period's
/// confirmed transfers between the accounts in the graph, netted per pair and largest first. Each
/// amount is capped by what the payer has left over and what the payee still needs, so every
/// pound drawn takes the same off Surplus and Deficit, and links only run from surplus to deficit
/// accounts, which keeps the graph acyclic.
async fn transfer_funding(
    statement: &IncomeStatement,
    period: &Period,
    flows: &[AccountFlow],
) -> Result<Vec<Funding>, AccountSankeyError> {
    let balances: Vec<(Uuid, Decimal)> = flows
        .iter()
        .map(|flow| (flow.account, flow.income - flow.spending - flow.invested))
        .collect();
    let mut surplus: HashMap<Uuid, Decimal> = balances
        .iter()
        .filter(|(_, net)| *net > Decimal::ZERO)
        .copied()
        .collect();
    let mut deficit: HashMap<Uuid, Decimal> = balances
        .iter()
        .filter(|(_, net)| *net < Decimal::ZERO)
        .map(|(account, net)| (*account, net.abs()))
        .collect();
    if surplus.is_empty() || deficit.is_empty() {
        return Ok(Vec::new());
    }

    let accounts: Vec<Uuid> = balances.iter().map(|(account, _)| *account).collect();
    let mut moved: Vec<((Uuid, Uuid), Decimal)> = Vec::new();
    for (from, to, amount) in transfers_between(statement, period, &accounts).await? {
        add_moved(&mut moved, (from, to), amount);
        add_moved(&mut moved, (to, from), -amount);
    }

    let mut candidates: Vec<((Uuid, Uuid), Decimal)> = moved
        .into_iter()
        .filter(|((from, to), amount)| {
            *amount > Decimal::ZERO && surplus.contains_key(from) && deficit.contains_key(to)
        })
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));

    let mut funding = Vec::new();
    for ((from, to), amount) in candidates {
        let available = surplus.get(&from).copied().unwrap_or_default();
        let needed = deficit.get(&to).copied().unwrap_or_default();
        let value = amount.min(available).min(needed);
        if value <= Decimal::ZERO {
            continue;
        }
        funding.push(Funding { from, to, value });
        surplus.insert(from, available - value);
        deficit.insert(to, needed - value);
    }
    Ok(funding)
}

fn add_moved(moved: &mut Vec<((Uuid, Uuid), Decimal)>, pair: (Uuid, Uuid), amount: Decimal) {
    match moved.iter_mut().find(|(existing, _)| *existing == pair) {
        Some((_, total)) => *total += amount,
        None => moved.push((pair, amount)),
    }
}

/// `[from_account_id, to_account_id, amount in the family currency]` for each confirmed transfer
/// between two of the given accounts with either leg in the period (legs can be days apart, so
/// one may fall just outside it). Neither leg may be excluded. The outflow is a funds movement or
/// a card payment.
async fn transfers_between(
    statement: &IncomeStatement,
    period: &Period,
    accounts: &[Uuid],
) -> Result<Vec<(Uuid, Uuid, Decimal)>, AccountSankeyError> {
    let sql = format!(
        "SELECT oe.account_id, ie.account_id, oe.amount, oe.currency, oe.date \
         FROM transfers t \
         JOIN transactions ot ON ot.id = t.outflow_transaction_id \
         JOIN entries oe ON oe.entryable_type = 'Transaction' AND oe.entryable_id = ot.id \
         JOIN transactions it ON it.id = t.inflow_transaction_id \
         JOIN entries ie ON ie.entryable_type = 'Transaction' AND ie.entryable_id = it.id \
         WHERE t.status = 'confirmed' \
           AND oe.account_id IN ({accounts}) AND oe.excluded = false \
           AND ot.kind IN ('funds_movement', 'cc_payment') \
           AND ie.account_id IN ({accounts}) AND ie.excluded = false \
           AND (oe.date BETWEEN $1 AND $2 OR ie.date BETWEEN $1 AND $2) \
         ORDER BY t.id",
        accounts = uuid_list(accounts)
    );
    let rows: Vec<(Uuid, Uuid, Decimal, String, NaiveDate)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(period.start_date())
            .bind(period.end_date())
            .fetch_all(statement.db())
            .await?;

    let currency = statement.family().currency.clone();
    let mut transfers = Vec::new();
    for (from, to, amount, leg_currency, date) in rows {
        let outflow = Money::new(amount, &leg_currency).abs();
        match outflow
            .exchange_to(statement.db(), &currency, date, None)
            .await
        {
            Ok(converted) => transfers.push((from, to, converted.amount())),
            // Sure rescues a conversion with no rate and leaves the transfer out.
            Err(ExchangeError::Conversion(_)) => {}
            Err(ExchangeError::UnknownCurrency(error)) => return Err(error.into()),
            Err(ExchangeError::Database(error)) => return Err(error.into()),
        }
    }
    Ok(transfers)
}

fn add_transfers(graph: &mut Graph, funding: &[Funding], capacity: Decimal) {
    for funding in funding {
        let from = graph.index_of(&format!("account_{}", funding.from));
        let to = graph.index_of(&format!("account_{}", funding.to));
        if let (Some(from), Some(to)) = (from, to) {
            graph.link(from, to, funding.value, percentage(funding.value, capacity));
        }
    }
}

/// Subcategories are summed across accounts, then hang off their parent.
fn add_subcategories(graph: &mut Graph, subcategory_flows: &[SubcategoryFlow]) {
    for flow in subcategory_flows {
        let Some(root) = graph.index_of(&flow.root_id) else {
            continue;
        };
        let child_id = subcategory_node_id(flow.side, &flow.category);
        let child = graph.node_or_insert(&child_id, || {
            Node::new(
                child_id.clone(),
                flow.category.name.clone(),
                side_kind(flow.side),
                Some(&flow.category),
            )
        });
        graph.nodes[child].value += flow.value;
        let root_value = graph.nodes[root].value;
        graph.nodes[child].percentage = percentage(graph.nodes[child].value, root_value);
        let pct = percentage(flow.value, root_value);
        if flow.side == Side::Income {
            graph.link(child, root, flow.value, pct);
        } else {
            graph.link(root, child, flow.value, pct);
        }
    }
}
