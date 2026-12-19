# WS-22: Budgets

| | |
|---|---|
| Wave | 2 |
| Hard deps | WS-13 (category tree and pickers), WS-15 (actual spending per category) |
| Owns | `crates/feat-budgets/`, `static/js/controllers/budgets/`, `locales/budgets/`, `locales/budget_categories/`, `tools/parity/src/checks/ws22.rs` |

## Goal

Monthly household budgets per category, with rollover, available cash and the same screens as Sure.

## In scope

- **Budget pages:**
  - `budgets#index` (goes to the current month), `show` (by `month_year`), `edit`/`update` (budgeted spending, expected income)
  - `copy_previous`, with the copy-previous prompt
  - month picker
  - budget navigation and tabs, actuals and budgeted summaries, budget donut
  - available cash, over-allocation warning
- **Budget categories:**
  - `index`, `show`, `update` (amount per category, rollover on or off)
  - `move` (move budgeted money between categories), with the move dialog
  - category groups and sections, the uncategorised budget category, allocation progress, per-category donut
- **`Budget::RolloverCalculator`:** unspent or overspent amounts carry into next month when enabled (`budget_categories.rollover_enabled`, `rolled_over_amount`).
- **Month boundaries** follow `families.month_start_day`.

## Out of scope

- Personal per-user budgets (`families.personal_budgets`) and the owner switcher: one user
- Budget shares
- The "Plan" hub that combines budgets with goals
- Budget insights

Keep the household-budget path only.

## Routes (same as Sure)

```
GET   /budgets                            index
GET   /budgets/picker
GET   /budgets/:month_year                show
GET   /budgets/:month_year/edit
PATCH /budgets/:month_year                update
POST  /budgets/:month_year/copy_previous
GET   /budgets/:month_year/budget_categories          index
GET   /budgets/:month_year/budget_categories/:id      show
PATCH /budgets/:month_year/budget_categories/:id      update
POST  /budgets/:month_year/budget_categories/move
```

## Done when

- [ ] Parity check `ws22`: for every month in your data, budgeted, actual, rollover and available amounts per category match Sure.
- [x] Rollover, copy-previous and move behave like Sure; the ported tests (`budget_available_cash`, rollover, `budget_categories` controllers) pass.
- [ ] Every page matches Sure at desktop and mobile widths.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 3,151 lines of Ruby/ERB to port (37 files), 3 JS/CSS/asset files to copy (5 KB), 11 test files to port (about 3,279 lines).

### Port (Ruby / ERB)
- `app/controllers/`: budget_categories_controller.rb, budgets_controller.rb
- `app/controllers/concerns/`: budget_ownership.rb
- `app/helpers/`: budgets_helper.rb
- `app/models/`: budget.rb, budget_category.rb
- `app/models/budget/`: rollover_calculator.rb, search.rb
- `app/models/budget_category/`: search.rb
- `app/views/budget_categories/`: _allocation_progress.erb, _budget_category.html.erb, _budget_category_donut.html.erb, _budget_category_form.html.erb, _confirm_button.html.erb, _move_dialog.html.erb, _no_categories.html.erb, _uncategorized_budget_category_form.html.erb, index.html.erb, move.turbo_stream.erb, show.html.erb, update.turbo_stream.erb
- `app/views/budgets/`: _actuals_summary.html.erb, _available_cash.html.erb, _budget_categories.html.erb, _budget_donut.html.erb, _budget_header.html.erb, _budget_nav.html.erb, _budget_tabs.html.erb, _budgeted_summary.html.erb, _category_group.html.erb, _category_section.html.erb, _copy_previous_prompt.html.erb, _over_allocation_warning.html.erb, _owner_switcher.html.erb, _picker.html.erb, edit.html.erb, show.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: budget_filter_controller.js, budget_form_controller.js, budget_move_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: budget_categories_controller_test.rb, budget_rollover_localization_test.rb, budgets_controller_test.rb
- `test/helpers/`: budgets_helper_test.rb
- `test/models/`: budget_available_cash_test.rb, budget_category_test.rb, budget_test.rb, personal_budget_test.rb
- `test/models/budget/`: search_test.rb
- `test/models/budget_category/`: search_test.rb
- `test/views/budgets/`: budget_donut_view_test.rb

### Translations
- `config/locales/views/budgets/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Parity `ws22` only recomputes the rollover chain; it does not compare budgeted, actual or available amounts, and it has not run on Sure data.
- No HTTP test for copy-previous (model-level tests only).
- Only 5 snapshot tests, none at mobile width; `personal_budget_test` not ported (out of scope).
- `locales/budget_categories/` does not exist.
