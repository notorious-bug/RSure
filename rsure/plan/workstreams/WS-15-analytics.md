# WS-15: Analytics queries (income statement, cash flow, investment statement)

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00 |
| Owns | `crates/analytics/` (no UI), `tools/parity/src/checks/ws15.rs` |

## Goal

One tested library that answers "how much came in, went out, and where" for any period. The dashboard, reports and budgets all read from it, so they never disagree.

## In scope

- **`IncomeStatement`** and everything under `income_statement/`:
  - totals, category stats, family stats, net by category, category netting, expense category filter, scoped transactions query, daily expense totals
  - cash flow and the cash-flow graph
  - Sankey and account Sankey data
  - spending comparison ("spending vs normal")
- **`InvestmentStatement`, `InvestmentFlowStatement`, `Portfolio::FlowClassifier`, `Portfolio::Xirr`:** contributions, withdrawals, gains and return figures.
- **Family settings that change the numbers:**
  - `investment_contributions_as_spending`
  - `month_start_day`
  - excluded entries and accounts (`exclude_from_reports`)
  - transfers excluded by kind
  - one-time transactions
  - FX conversion to the family currency per entry date
- **The test helpers Sure uses to compare against legacy implementations** (`test/support/legacy_income_statement_*`). Port them; they are an extra oracle.

## Out of scope

Insights generators, AI summaries, report caching (`warm_reports_cache_job`), Google Sheets export.

## Routes

None. `GET /dashboard/cash_flow` is WS-20.

## Contracts

- **Provides** a read API taking `(family, period, filters)` and returning plain structs:
  - `income_statement`, `cash_flow`, `sankey`, `spending_comparison`
  - `investment_statement`, `investment_flows`, `xirr`
- **Uses:** `kernel::fx`, `kernel::period`, the categories tree from the tables. Read tables directly; don't depend on WS-13's crate.

## Watch out for

- These are SQL-heavy in Sure: aggregates with FX joins and category roll-ups. Port the SQL as it is (see "SQL from Sure" in CONVENTIONS.md) rather than rewriting it.
- **Money arithmetic:** amounts are `NUMERIC`, so `SUM` and FX multiplication in SQL are exact. Round where Sure rounds, with the rule in CONVENTIONS.md.
- **Parent categories** include their subcategories' totals ("category netting"). Port those tests first.

## Done when

- [ ] Every listed test passes, including the legacy-comparison helpers.
- [ ] Parity check `ws15`: for each of the last 24 months, income, expense and per-category totals in the family currency match Sure within 0.01.
- [ ] No query takes more than 50 ms on the copy of your data, measured in a test with `tracing` timings.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 4,176 lines of Ruby/ERB to port (19 files), 0 JS/CSS/asset files to copy (0 KB), 16 test files to port (about 8,007 lines).

### Port (Ruby / ERB)
- `app/models/`: income_statement.rb, investment_flow_statement.rb, investment_statement.rb
- `app/models/income_statement/`: account_sankey.rb, cash_flow.rb, cash_flow_graph.rb, category_netting.rb, category_stats.rb, daily_expense_totals.rb, expense_category_filter.rb, family_stats.rb, net_by_category.rb, sankey.rb, scoped_transactions_query.rb, spending_comparison.rb, totals.rb
- `app/models/investment_statement/`: totals.rb
- `app/models/portfolio/`: flow_classifier.rb, xirr.rb

### Copy as-is (Stimulus, CSS, assets)
- (none)

### Tests to port (behaviour oracle)
- `test/models/`: income_statement_test.rb, investment_flow_statement_test.rb, investment_statement_test.rb
- `test/models/income_statement/`: account_sankey_test.rb, cash_flow_test.rb, daily_expense_totals_test.rb, expense_category_filter_test.rb, sankey_test.rb, scoped_transactions_query_equivalence_test.rb, spending_comparison_test.rb
- `test/models/portfolio/`: xirr_test.rb
- `test/support/`: legacy_income_statement_category_stats.rb, legacy_income_statement_daily_expense_totals.rb, legacy_income_statement_family_stats.rb, legacy_income_statement_totals.rb, portfolio_flow_test_helper.rb

### Translations
- (none)
<!-- SOURCE-MAP:END -->
