//! Compare rendered dashboard chart data from Sure and RSure on the same ledger.

use std::{fs, path::Path};

use anyhow::{Context, ensure};
use rust_decimal::Decimal;
use scraper::{Html, Selector};
use serde_json::{Value, json};

const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

const CHARTS: &[(&str, &str)] = &[
    ("cashflow_sankey", "data-sankey-chart-data-value"),
    ("cashflow_donut", "data-donut-chart-rings-value"),
    ("outflows_donut", "data-donut-chart-segments-value"),
    ("net_worth_chart", "data-time-series-chart-data-value"),
    ("money_flow", "data-bar-chart-data-value"),
    ("spending_trend", "data-spending-chart-data-value"),
];

pub fn compare(sure: &Path, rsure: &Path) -> anyhow::Result<()> {
    let sure = read(sure)?;
    let rsure = read(rsure)?;
    let mut differences = Vec::new();
    compare_values("dashboard", &sure, &rsure, &mut differences);
    ensure!(
        differences.is_empty(),
        "{} dashboard differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
    Ok(())
}

fn read(path: &Path) -> anyhow::Result<Value> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let document = Html::parse_document(&text);
    let frame = document
        .select(&Selector::parse("#dashboard_sections").expect("valid dashboard frame selector"))
        .next()
        .with_context(|| format!("missing dashboard frame in {}", path.display()))?;
    let sections = frame
        .select(&Selector::parse("section[data-section-key]").expect("valid section selector"))
        .filter_map(|element| element.attr("data-section-key"))
        .collect::<Vec<_>>();
    let mut data = serde_json::Map::new();
    for &(chart, attribute) in CHARTS {
        let selector = Selector::parse(&format!("[{attribute}]")).expect("valid chart selector");
        if let Some(payload) = frame
            .select(&selector)
            .find_map(|element| element.attr(attribute))
        {
            let value = serde_json::from_str(payload)
                .with_context(|| format!("invalid {chart} data in {}", path.display()))?;
            data.insert(chart.to_owned(), value);
        }
    }
    Ok(json!({ "sections": sections, "charts": data }))
}

fn compare_values(path: &str, sure: &Value, rsure: &Value, differences: &mut Vec<String>) {
    if sure == rsure {
        return;
    }
    match (sure, rsure) {
        (Value::Object(sure), Value::Object(rsure)) => {
            for (key, value) in sure {
                let path = format!("{path}.{key}");
                match rsure.get(key) {
                    Some(actual) => compare_values(&path, value, actual, differences),
                    None => differences.push(format!("{path}: missing in RSure")),
                }
            }
            for key in rsure.keys().filter(|key| !sure.contains_key(*key)) {
                differences.push(format!("{path}.{key}: missing in Sure"));
            }
        }
        (Value::Array(sure), Value::Array(rsure)) => {
            if sure.len() != rsure.len() {
                differences.push(format!(
                    "{path}: Sure length {}, RSure length {}",
                    sure.len(),
                    rsure.len()
                ));
            }
            for (index, (sure, rsure)) in sure.iter().zip(rsure).enumerate() {
                compare_values(&format!("{path}[{index}]"), sure, rsure, differences);
            }
        }
        _ if decimal(sure)
            .zip(decimal(rsure))
            .is_some_and(|(sure, rsure)| (sure - rsure).abs() <= TOLERANCE) => {}
        _ => differences.push(format!("{path}: Sure {sure}, RSure {rsure}")),
    }
}

fn decimal(value: &Value) -> Option<Decimal> {
    match value {
        Value::String(value) => value.parse().ok(),
        Value::Number(value) => value.to_string().parse().ok(),
        _ => None,
    }
}
