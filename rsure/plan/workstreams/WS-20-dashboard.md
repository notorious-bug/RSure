# WS-20: Dashboard

| | |
|---|---|
| Wave | 2 (templates can start on fixtures in Wave 1; merge after WS-12 and WS-15) |
| Hard deps | WS-12 (balance sheet, net worth series), WS-15 (cash flow, Sankey, spending) |
| Owns | `crates/feat-dashboard/`, `static/js/controllers/dashboard/`, `locales/pages/` |

## Goal

The home page (`/`), with the same sections, charts and layout controls as Sure, minus the AI insights feed.

## In scope

- **`pages#dashboard` sections,** using the layouts in Sure's `PagesController::DASHBOARD_SECTION_LAYOUTS`:
  - balance sheet (with group weights)
  - net worth chart
  - cash-flow Sankey
  - cash-flow donut
  - outflows donut
  - money flow
  - spending trend
  - investment summary
  - The cash-flow preview sections (`_cashflow_preview*`) only if they're visible in your Sure today: they're behind a preview flag.
- **Layout preferences:**
  - section order, hidden sections and widget width (`dashboard_masonry`, `dashboard_section`, `dashboard_widget_size` controllers)
  - saved through `PATCH /dashboard/preferences` and `PATCH /dashboard/sections/:section_key/hidden`
  - period filter popover
- **`GET /dashboard/cash_flow`** (`cash_flows#show`): the cash-flow data endpoint the Sankey and donut charts load.
- **Chart JS copied as-is:**
  - `net_worth_chart`, `sankey_chart`, `cash_flow`, `cashflow_expand`, `spending_chart`, `spending_treemap`, `preview_sankey_chart` and `sankey_preview` controllers
  - the `utils/sankey_*.mjs` and `utils/cash_flow_chart_data.mjs` helpers
  - Your HTML and JSON must give them the same data attributes and JSON shape as Sure.
- **Empty state** when there are no accounts (`_no_accounts_graph_placeholder`).

## Out of scope

The insights feed and badge, the release-highlight popup, the changelog, the feedback, intro, privacy and terms pages, the Redis error page.

## Routes (same as Sure)

```
GET   /                                       pages#dashboard
GET   /dashboard/cash_flow                    cash_flows#show
PATCH /dashboard/preferences
PATCH /dashboard/sections/:section_key/hidden
```

## Done when

- [ ] On the copy of your data, every section shows the same numbers and charts as Sure for the same period, side by side at desktop and mobile widths.
- [x] Reordering, hiding and resizing sections persists across reloads.
- [ ] The listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 2,995 lines of Ruby/ERB to port (19 files), 18 JS/CSS/asset files to copy (107 KB), 3 test files to port (about 2,228 lines).

### Port (Ruby / ERB)
- `app/controllers/`: cash_flows_controller.rb, pages_controller.rb
- `app/views/pages/`: dashboard.html.erb
- `app/views/pages/dashboard/`: _balance_sheet.html.erb, _cashflow_donut.html.erb, _cashflow_preview.html.erb, _cashflow_preview_chart.html.erb, _cashflow_preview_opt_in.html.erb, _cashflow_sankey.html.erb, _cashflow_sankey_chart.html.erb, _filter_popover.html.erb, _filter_popover_option.html.erb, _group_weight.html.erb, _investment_summary.html.erb, _money_flow.html.erb, _net_worth_chart.html.erb, _no_accounts_graph_placeholder.html.erb, _outflows_donut.html.erb, _spending_trend.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: cash_flow_controller.js, cashflow_expand_controller.js, dashboard_masonry_controller.js, dashboard_section_controller.js, dashboard_widget_size_controller.js, net_worth_chart_controller.js, preview_sankey_chart_controller.js, sankey_chart_controller.js, sankey_preview_controller.js, spending_chart_controller.js, spending_treemap_controller.js
- `app/javascript/utils/`: cash_flow_chart_data.mjs, sankey_align.mjs, sankey_comparison.mjs, sankey_labels.mjs, sankey_preview_analytics.mjs, sankey_subcategories.mjs, sankey_zoom.mjs

### Tests to port (behaviour oracle)
- `test/controllers/`: cash_flow_preview_test.rb, cash_flows_controller_test.rb, pages_controller_test.rb

### Translations
- `config/locales/views/pages/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Item 1 needs the Rails app and a browser.
- Item 3: 13 integration tests and 3 unit tests pass, but Sure has about 115 tests for these pages (`pages_controller_test` alone has 101). Coverage is much thinner.
- Reorder, hide and resize persistence is tested server-side only.
