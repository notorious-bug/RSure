//! Compare the two independent imports of the bundled Flex statements.
//! ws31.sql orders records by their complete contents and emits fixed-scale NUMERIC as text.
use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

use super::Mismatch;

const ACCOUNTS: [(&str, &str); 3] = [
    ("flex_statement.xml", "U1234567"),
    ("flex_statement.xml", "U7654321"),
    ("flex_statement_funds_bonds.xml", "U0000042"),
];
const SECTIONS: [&str; 4] = ["holdings", "trades", "cash", "historical_balances"];

#[derive(Deserialize)]
struct Export {
    accounts: Vec<Value>,
}

fn index(export: Export) -> Result<BTreeMap<String, Value>> {
    let mut accounts = BTreeMap::new();
    for row in export.accounts {
        let fixture = row["fixture"].as_str().context("missing fixture")?;
        let id = row["account_id"].as_str().context("missing account_id")?;
        ensure!(
            ACCOUNTS.contains(&(fixture, id)),
            "unexpected account {fixture}/{id}"
        );
        for key in ["currency", "balance", "cash_balance"] {
            ensure!(row[key].is_string(), "{id}: missing {key}");
        }
        for key in SECTIONS {
            ensure!(row[key].is_array(), "{id}: missing {key}");
        }
        let key = format!("{fixture}/{id}");
        ensure!(
            accounts.insert(key.clone(), row).is_none(),
            "duplicate {key}"
        );
    }
    ensure!(
        accounts.len() == ACCOUNTS.len(),
        "expected all three accounts across both Flex fixtures"
    );
    Ok(accounts)
}

pub(crate) fn compare(sure: &Path, rsure: &Path) -> Result<Vec<Mismatch>> {
    let read = |path: &Path| -> Result<_> { index(serde_json::from_slice(&std::fs::read(path)?)?) };
    let expected = read(sure).with_context(|| format!("reading {}", sure.display()))?;
    let actual = read(rsure).with_context(|| format!("reading {}", rsure.display()))?;
    differences(expected, actual)
}

fn differences(
    expected: BTreeMap<String, Value>,
    actual: BTreeMap<String, Value>,
) -> Result<Vec<Mismatch>> {
    for section in SECTIONS {
        ensure!(
            expected
                .values()
                .any(|a| a[section].as_array().is_some_and(|rows| !rows.is_empty())),
            "Sure export contains no {section}"
        );
    }
    let mut differences = Vec::new();
    for (id, account) in expected {
        for field in ["currency", "balance", "cash_balance"]
            .into_iter()
            .chain(SECTIONS)
        {
            let left = &account[field];
            let right = &actual[&id][field];
            if left != right {
                differences.push(Mismatch::values(
                    "ibkr",
                    format!("{id} {field}"),
                    left,
                    right,
                ));
            }
        }
    }
    Ok(differences)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Vec<Value> {
        ACCOUNTS.iter().map(|(fixture,id)| json!({
            "fixture":fixture, "account_id":id, "currency":"USD", "balance":"0", "cash_balance":"0",
            "holdings":[{"quantity":"2"}], "cash":[{"amount":"5"}],
            "trades":[{"fee":"1.00"}], "historical_balances":[{"balance":"0"}]
        })).collect()
    }

    #[test]
    fn compares_fees_and_missing_cash_independent_of_account_order() {
        let expected = index(Export { accounts: sample() }).unwrap();
        let mut accounts = sample();
        accounts.reverse();
        assert!(
            differences(
                expected.clone(),
                index(Export {
                    accounts: accounts.clone()
                })
                .unwrap()
            )
            .unwrap()
            .is_empty()
        );
        accounts[0]["trades"][0]["fee"] = json!("1.01");
        accounts[1]["cash"] = json!([]);
        let changes = differences(expected, index(Export { accounts }).unwrap()).unwrap();
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().any(|change| change.key.ends_with(" trades")));
        assert!(changes.iter().any(|change| change.key.ends_with(" cash")));
    }

    #[test]
    fn rejects_incomplete_and_duplicate_exports() {
        let mut accounts = sample();
        accounts.pop();
        assert!(
            index(Export {
                accounts: accounts.clone()
            })
            .is_err()
        );
        accounts.push(accounts[0].clone());
        assert!(index(Export { accounts }).is_err());
    }
}
