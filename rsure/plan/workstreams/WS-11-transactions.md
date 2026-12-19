# WS-11: Transactions, valuations and the activity feed

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00, WS-01 |
| Owns | `crates/feat-entries/`, `static/js/controllers/entries/`, `locales/transactions/`, `locales/valuations/`, `locales/entries/` |

## Goal

Everything about entering and browsing money movements by hand: the transactions page, the transaction drawer and form, balance updates (valuations), and the per-account activity feed.

## In scope

- **Transactions index:**
  - search box, filter popover (account, date range, type, amount, category, tag, merchant), filter badges and `clear_filter`
  - pagination, the selection bar and the per-currency totals summary
  - upcoming transactions block, if it renders from tables you own
- **Transaction create and edit.**
  - `new`/`create`/`show` (drawer)/`update`/`destroy`.
  - The form uses the expense/income type tabs; the transfer tab links to WS-14.
  - Fields: amount with currency, date, account, category, merchant, tags, notes, excluded flag.
  - Name suggestions come from your own history (`Transaction::NameSuggestion`).
- **Inline edits:** `PATCH /transactions/:id/category` (`transaction_categories`), `PATCH /transactions/:id/tags`, notes.
- **Bulk actions:** `transactions/bulk_update` (category, tags, merchant, notes, excluded) and `transactions/bulk_deletion`.
- **Merchant filter view:** `transactions/merchant_filter`.
- **Valuations ("update balance"):**
  - `new`/`create`/`show`/`update`/`destroy`, with the `confirm_create` and `confirm_update` preview screens.
  - Use `Account::ReconciliationManager` and `Reconcileable`, which decide between a reconciliation valuation and an anchor.
- **Activity feed:**
  - `UI::Account::ActivityFeed`, `ActivityDate`, `Account::ActivityFeedData`, `Account::Search` and the `entries/*` partials (entry row, entry group by date, selection bar, empty and loading states).
  - Register it as the "Activity" tab for every account type through `kernel::hooks::AccountTabs`.
  - Also `GET /accounts/:id/activity_filters` and `PATCH /accounts/:id/reconcile_all`.
- **Domain rules:**
  - Entry and Transaction validations and scopes.
  - Transaction kinds: standard, funds_movement, cc_payment, loan_payment, one_time, investment_contribution, … (check `Transaction.kinds`).
  - The excluded flag and the entry date ordering rules.
  - Every create, update or delete goes through one service function, which writes the rows, calls `kernel::sync::request(account, earliest_affected_date)` and fires `hooks::EntryChanged`.

## Out of scope

- Splits, attachments, `pending_duplicate_merges`, `merge_duplicate`/`dismiss_duplicate`, `unlock`, the statement-reconcile badge and menu (they belong to provider entries and statements)
- `transactions/categorize` (the bulk categorise wizard), AI name suggestions, AI filters
- `convert_to_trade`/`create_trade_from_transaction` (WS-24), `mark_as_recurring` (WS-23), `transfer_match` (WS-14)

Where Sure's markup shows these buttons, leave them out but keep the layout.

## Routes (same as Sure)

```
GET/POST           /transactions               index, create
GET                /transactions/new
GET/PATCH/DELETE   /transactions/:id           show (drawer), update, destroy
PATCH              /transactions/:id/category
PATCH              /transactions/:id/tags
DELETE             /transactions/clear_filter
GET                /transactions/name_suggestions
GET                /transactions/filters        (transactions/filters#show)
POST               /transactions/bulk_deletion
GET/POST           /transactions/bulk_update/new, /transactions/bulk_update
GET                /transactions/merchant_filter
/valuations        new, create, show, update, destroy + POST confirm_create, POST :id/confirm_update
GET                /accounts/:id/activity_filters
PATCH              /accounts/:id/reconcile_all
```

Sure's `direct :entry` helper picks the right show URL per entry type. Port it as a function in your crate's public API.

## Contracts

- **Provides:**
  - entry service functions (`create_transaction`, `update_entry`, `delete_entry`, …) that WS-14, WS-23 and WS-24 call
  - public transaction-row and entry partials for WS-23 and WS-24
  - the Activity account tab
- **Uses:**
  - WS-13's CategorySelect, TagSelect and MerchantSelect. Until they merge, use a plain `<select>` behind a feature switch.

## Watch out for

- **Amount sign:** positive = outflow. The form shows a positive amount and a type; the stored sign comes from the type.
- **Multi-currency totals:** convert with `kernel::fx` at the entry date. Port `transaction_currency_totals_test` and `currency_totals_test`.
- **Filter state:** Sure keeps the filter in the session (`clear_filter` endpoints). Keep the same behaviour so links work.

## Done when

- [ ] You can create, edit and delete transactions and valuations from the UI, and the account balance updates after the sync job runs (once WS-12 is in; until then the sync row is created).
- [ ] Search and every filter give the same results as Sure on the copy of your data.
- [ ] The listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 8,708 lines of Ruby/ERB to port (80 files), 6 JS/CSS/asset files to copy (13 KB), 31 test files to port (about 9,723 lines).

### Port (Ruby / ERB)
- `app/components/UI/account/`: activity_date.html.erb, activity_date.rb, activity_feed.html.erb, activity_feed.rb, balance_reconciliation.html.erb, balance_reconciliation.rb
- `app/controllers/`: transaction_categories_controller.rb, transactions_controller.rb, valuations_controller.rb
- `app/controllers/concerns/`: entryable_resource.rb
- `app/controllers/transactions/`: bulk_deletions_controller.rb, bulk_updates_controller.rb, filters_controller.rb, merchant_filters_controller.rb
- `app/helpers/`: entries_helper.rb, transactions_helper.rb
- `app/models/`: entry.rb, entry_search.rb, entryable.rb, transaction.rb, valuation.rb
- `app/models/account/`: activity_feed_data.rb, reconcileable.rb, reconciliation_manager.rb, search.rb
- `app/models/concerns/transactions/`: locale_aware_category_matching.rb, mcc_taxonomy.rb
- `app/models/transaction/`: activity_security_preloader.rb, name_suggestion.rb, search.rb, transferable.rb
- `app/models/valuation/`: name.rb, search.rb
- `app/views/accounts/`: activity_filters.html.erb
- `app/views/accounts/show/`: _activity.html.erb
- `app/views/entries/`: _empty.html.erb, _entry.html.erb, _entry_group.html.erb, _loading.html.erb, _protection_indicator.html.erb, _selection_bar.html.erb
- `app/views/transactions/`: _combobox_name_suggestion.turbo_stream.erb, _form.html.erb, _header.html.erb, _list.html.erb, _notes.html.erb, _selection_bar.html.erb, _summary.html.erb, _transaction.html.erb, _transaction_category.html.erb, _upcoming.html.erb, index.html.erb, name_suggestions.turbo_stream.erb, new.html.erb, show.html.erb
- `app/views/transactions/bulk_updates/`: new.html.erb
- `app/views/transactions/filters/`: show.html.erb
- `app/views/transactions/merchant_filters/`: show.html.erb
- `app/views/transactions/searches/`: _form.html.erb, _menu.html.erb, _menu_loading.html.erb, _search.html.erb
- `app/views/transactions/searches/filters/`: _account_filter.html.erb, _amount_filter.html.erb, _badge.html.erb, _balance_updates_filter.html.erb, _category_filter.html.erb, _date_filter.html.erb, _merchant_filter.html.erb, _status_filter.html.erb, _tag_filter.html.erb, _type_filter.html.erb
- `app/views/valuations/`: _confirmation_contents.html.erb, _header.html.erb, _valuation.html.erb, confirm_create.html.erb, confirm_update.html.erb, index.html.erb, new.html.erb, show.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: activity_label_quick_edit_controller.js, category_filter_controller.js, transaction_form_controller.js, transaction_name_preview_controller.js, transaction_type_tabs_controller.js
- `app/javascript/utils/`: transactions_filter_url.mjs

### Tests to port (behaviour oracle)
- `test/components/UI/account/`: activity_date_test.rb
- `test/controllers/`: transaction_categories_controller_test.rb, transaction_currency_totals_test.rb, transactions_controller_test.rb, valuations_controller_test.rb
- `test/controllers/transactions/`: bulk_deletions_controller_test.rb, bulk_updates_controller_test.rb, filters_controller_test.rb, merchant_filters_controller_test.rb
- `test/helpers/`: currency_totals_test.rb, transactions_helper_test.rb
- `test/interfaces/`: entryable_resource_interface_test.rb
- `test/models/`: entry_search_test.rb, entry_test.rb, transaction_test.rb, valuation_test.rb
- `test/models/account/`: activity_feed_data_test.rb, reconciliation_manager_test.rb, search_test.rb
- `test/models/transaction/`: activity_security_preloader_test.rb, merge_with_duplicate_test.rb, reassign_category_concurrency_test.rb, search_test.rb
- `test/models/valuation/`: name_test.rb, search_test.rb
- `test/support/`: entries_test_helper.rb
- `test/views/transactions/`: merged_badge_view_test.rb, tag_summary_view_test.rb, transaction_category_view_test.rb, transaction_row_cache_test.rb, transfer_counterpart_view_test.rb

### Translations
- `config/locales/views/entries/` (all languages)
- `config/locales/views/transactions/` (all languages)
- `config/locales/views/valuations/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Full test run passes on Postgres 19 (about 140 tests), but several Sure test files have no counterpart: currency totals, reconciliation manager, entry search, valuation, name suggestions, merchant filters, filters controller.
- Missing routes: `PATCH /transactions/:id/category` and `/tags`, `DELETE /transactions/clear_filter`, `name_suggestions`, `filters`, `bulk_update/new`, `merchant_filter`, valuation `confirm_create` and `confirm_update`, `PATCH /accounts/:id/reconcile_all`.
- No `static/js/controllers/entries/`; filters are not remembered between visits.
- Item 2 needs the real Sure data.
