//! Compare reports rendered in the same locale and currency on two copies of a ledger.
//! For each period, save the index as <period>.html, print view as <period>-print.html
//! and export as <period>.csv. Captures contain financial data and stay outside Git.

use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use scraper::{Html, Selector};

const PERIODS: [&str; 5] = ["monthly", "quarterly", "ytd", "last_6_months", "all_time"];

#[derive(Debug, PartialEq, Eq)]
struct Section {
    name: String,
    values: Vec<String>,
}

fn numbers(element: scraper::ElementRef<'_>) -> Vec<String> {
    element
        .text()
        .map(str::trim)
        .filter(|text| text.chars().any(|c| c.is_ascii_digit()) && !text.contains(['{', '}']))
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

// Sure ranks expenses by converted amount only. Within a run of equal
// amounts, database row order is unspecified. Keep each row's figures
// together and keep the order of every distinct amount.
fn order_ties(section: scraper::ElementRef<'_>, values: &mut [String]) {
    let rows = Selector::parse("tbody tr").expect("table rows");
    let mut groups: Vec<_> = section
        .select(&rows)
        .map(numbers)
        .filter(|r| !r.is_empty())
        .collect();
    let mut start = 0;
    for run in groups.chunk_by_mut(|a, b| a.last() == b.last()) {
        let size = run.iter().map(Vec::len).sum::<usize>();
        let Some(offset) = values[start..]
            .windows(size)
            .position(|w| w.iter().eq(run.iter().flatten()))
        else {
            return;
        };
        start += offset;
        run.sort();
        for (target, source) in values[start..start + size]
            .iter_mut()
            .zip(run.iter_mut().flatten())
        {
            std::mem::swap(target, source);
        }
        start += size;
    }
}

fn figures(source: &str, print: bool) -> Result<Vec<Section>> {
    let html = Html::parse_document(source);
    let selector = Selector::parse(if print {
        "section.tufte-section"
    } else {
        r#"section[class~="@container"], section[data-section-key]"#
    })
    .expect("report section selector");
    let heading = Selector::parse("h2").expect("heading selector");
    let expense_table = Selector::parse("section.tufte-keep-together tbody tr td:nth-child(5)")
        .expect("print expenses have date, name, category, account and amount");
    let mut sections = Vec::new();
    for section in html.select(&selector) {
        let name = if print {
            section
                .select(&heading)
                .next()
                .context("missing print heading")?
                .text()
                .collect::<String>()
                .trim()
                .to_owned()
        } else {
            section
                .attr("data-section-key")
                .unwrap_or("summary")
                .to_owned()
        };
        let mut values = numbers(section);
        if name == "biggest_expenses" || (print && section.select(&expense_table).next().is_some())
        {
            order_ties(section, &mut values);
        }
        sections.push(Section { name, values });
    }
    ensure!(
        sections.iter().any(|s| !s.values.is_empty()),
        "no report figures found"
    );
    Ok(sections)
}

pub fn compare(sure: &Path, rsure: &Path) -> Result<()> {
    let mut differences = Vec::new();
    for period in PERIODS {
        for suffix in [".html", "-print.html", ".csv"] {
            let name = format!("{period}{suffix}");
            let read = |dir: &Path| {
                let file = dir.join(&name);
                fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))
            };
            let left = read(sure)?;
            let right = read(rsure)?;
            if suffix == ".csv" {
                ensure!(!left.trim().is_empty(), "{name}: empty reference CSV");
                if !left.lines().eq(right.lines()) {
                    differences.push(format!("{name}: CSV rows differ"));
                }
                continue;
            }
            let parse = |s: &str| figures(s, suffix == "-print.html").with_context(|| name.clone());
            let expected = parse(&left)?;
            let actual = parse(&right)?;
            if expected
                .iter()
                .map(|s| &s.name)
                .ne(actual.iter().map(|s| &s.name))
            {
                differences.push(format!("{name}: section names or order differ"));
            }
            for section in &expected {
                if let Some(other) = actual.iter().find(|s| s.name == section.name)
                    && other.values != section.values
                {
                    let matched = section
                        .values
                        .iter()
                        .zip(&other.values)
                        .take_while(|(a, b)| a == b)
                        .count();
                    differences.push(format!(
                        "{name}: {} differs at figure {}",
                        section.name,
                        matched + 1
                    ));
                }
            }
        }
    }
    ensure!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_equal_expense_amounts_are_interchangeable() {
        let page = |dates: [&str; 3]| {
            let mut s = String::from("<section data-section-key='biggest_expenses'><table><tbody>");
            for (day, amount) in dates.into_iter().zip([25, 25, 10]) {
                s.push_str(&format!("<tr><td>{day}</td><td>${amount}</td></tr>"));
            }
            s.push_str("</tbody></table></section>");
            figures(&s, false).unwrap()
        };
        assert_eq!(page(["01", "02", "03"]), page(["02", "01", "03"]));
        assert_ne!(page(["01", "02", "03"]), page(["03", "02", "01"]));
    }

    #[test]
    fn compares_numbers_including_monthly_trends_independently_of_markup() {
        let sure = r#"<section class="@container">$12.00</section>
            <section data-section-key="trends_insights">9%</section>
            <section data-section-key="net_worth">-$4.25 <b>10%</b></section>"#;
        let rust = r#"<section class="@container"><span>$12.00</span></section>
            <section data-section-key="trends_insights"><em>9%</em></section>
            <section data-section-key="net_worth"><span>-$4.25</span> 10%</section>"#;
        assert_eq!(figures(sure, false).unwrap(), figures(rust, false).unwrap());
        for changed in [
            rust.replace("9%", "8%"),
            rust.replace("-$", "$"),
            rust.replace("10%", "11%"),
            rust.replace("net_worth", "budget"),
        ] {
            assert_ne!(
                figures(sure, false).unwrap(),
                figures(&changed, false).unwrap()
            );
        }
        assert!(figures("<html>sign in</html>", false).is_err());
    }

    #[test]
    fn checks_print_sections_and_rejects_an_empty_capture() {
        let page = r#"<section class="tufte-section"><h2>Income</h2>€550.20</section>"#;
        assert_eq!(figures(page, true).unwrap()[0].values, ["€550.20"]);
        assert!(figures(page, false).is_err());
        assert!(figures("", true).is_err());
    }
}
