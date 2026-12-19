# WS-21: Reports

| | |
|---|---|
| Wave | 2 |
| Hard deps | WS-12, WS-15. The budget performance section reads budget tables directly; it doesn't need WS-22's crate. |
| Owns | `crates/feat-reports/`, `static/js/controllers/reports/`, `locales/reports/` |

## Goal

The reports page with every non-AI section Sure shows, the print view and the transactions CSV download.

## In scope

- **`reports#index` sections:**
  - summary dashboard
  - net worth and net-worth groups
  - breakdown table and transactions breakdown (sort and filter by category, account, amount, date)
  - biggest expenses (with its limit control)
  - budget performance
  - investment performance and investment flows
  - spending vs normal
  - The empty state.
- **Period picker** (`reports#picker`), saved preferences (`PATCH /reports/update_preferences`) and section collapse state (`reports_section_controller`).
- **Print view** (`/reports/print`) with Sure's print CSS.
- **Transactions export:** `/reports/export_transactions` produces a CSV of the filtered transactions. This is the one export kept in v1, because it's part of the reports page.

`ReportsController` is 1,664 lines in Sure; much of it is parameter handling and section assembly. Keep the section structs separate so each can be tested alone.

## Out of scope

- Trends insights (AI)
- Google Sheets instructions
- Report body caching (`REPORT_BODY_CACHE_VERSION`, `warm_reports_cache_job`). Add a small in-memory cache only if a section is measurably slow.

## Routes (same as Sure)

```
GET   /reports
PATCH /reports/update_preferences
GET   /reports/export_transactions
GET   /reports/print
GET   /reports/picker
```

## Done when

- [ ] For monthly, quarterly, year-to-date, last 6 months and all time, every section matches Sure on the copy of your data.
- [ ] The CSV export has the same columns and values as Sure's.
- [x] The listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 3,904 lines of Ruby/ERB to port (21 files), 1 JS/CSS/asset files to copy (2 KB), 4 test files to port (about 2,995 lines).

### Port (Ruby / ERB)
- `app/controllers/`: reports_controller.rb
- `app/helpers/`: reports_helper.rb
- `app/models/reports/`: category_selection.rb, category_trend.rb
- `app/views/reports/`: _biggest_expenses.html.erb, _biggest_expenses_limit.html.erb, _body.html.erb, _breakdown_table.html.erb, _budget_performance.html.erb, _category_name.html.erb, _empty_state.html.erb, _investment_flows.html.erb, _investment_performance.html.erb, _net_worth.html.erb, _net_worth_groups.html.erb, _period_picker.html.erb, _spending_vs_normal.html.erb, _summary_dashboard.html.erb, _transactions_breakdown.html.erb, index.html.erb, print.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: reports_section_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: reports_controller_test.rb
- `test/helpers/`: reports_helper_spending_test.rb
- `test/models/reports/`: category_selection_test.rb, category_trend_test.rb

### Translations
- `config/locales/views/reports/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Items 1 and 2 need real Sure data and Sure's CSV.
- `PORTING.md` maps all 175 Sure tests; caching and sharing cases are excluded on purpose.
