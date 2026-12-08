# WS-10: Accounts and simple account types

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00, WS-01 |
| Owns | `crates/feat-accounts/`, `static/js/controllers/accounts/`, `locales/accounts/` (and the per-type locale folders) |

## Goal

Create, list, edit and delete accounts of every v1 type, and own the account page "shell" that other workstreams plug tabs into.

## In scope

- **Accounts index.**
  - Accounts grouped by classification (asset or liability) and by type.
  - The sort mode bar and drag-to-reorder (`account_order`, `users.default_account_order`).
  - Empty state.
- **New-account flow.**
  - The type selector and the method selector (manual only; hide "connect a bank").
  - Then the type form.
- **Type forms** (`new`/`create`/`edit`/`update`):
  - depository
  - credit card (APR, available credit, minimum payment, annual fee)
  - property (overview and address tabs, plus the `balances` and `update_balances` screens)
  - vehicle
  - other asset
  - other liability

  Investments are WS-24; loans are WS-25. Both reuse your shared account form partial.
- **Opening and current balance anchors.**
  - `Account::OpeningBalanceManager`, `CurrentBalanceManager` and `Anchorable`: creating an account with a balance writes the opening-anchor valuation, exactly as Sure does.
  - Call `kernel::sync::request` afterwards.
- **Account page shell** (`accounts#show`, `UI::AccountPage`):
  - header, menu, balance and summary cards, health status (the manual subset)
  - the chart frame, which uses the series JSON from WS-12; render an empty chart until it lands
  - the tab bar
  - Tabs come from `kernel::hooks::AccountTabs` by accountable type: WS-11 registers Activity, WS-24 Holdings, WS-25 the loan tabs.
- **Account actions:**
  - `sync`, which recalculates through `kernel::sync::request`
  - `toggle_active`, `toggle_exclude_from_reports`, `set_default`, `remove_default`, `reorder`, `sync_all`, `destroy`
  - Sure destroys accounts in a background job. A synchronous delete is fine for one household, but keep the confirmation dialog.
- **Sparklines:** `accounts#sparkline` and `accountable_sparklines#show`. They read balances; with fixtures before WS-12.
- **Sidebar account list:** register the `LayoutSlots` sidebar provider with the account sidebar tabs (assets, liabilities, all).
- **Logos:** initials or color avatar only (`color_avatar`). Logo fetching is an integration (backlog).
- **Tax treatment badge** for accounts that have one.

## Out of scope

- Connecting providers, `select_provider`, `confirm_unlink`/`unlink`, account linking, logo fetching and `logo_options`
- Property valuation via AVM (`refresh_valuation`, `link_valuation`, the `_avm_*` partials)
- Account sharing, account statements, crypto accounts

## Routes (same as Sure)

```
GET    /accounts                         index
GET    /accounts/new                     new
GET    /accounts/:id                     show
DELETE /accounts/:id                     destroy
POST   /accounts/:id/sync
GET    /accounts/:id/sparkline
PATCH  /accounts/:id/toggle_active
PATCH  /accounts/:id/toggle_exclude_from_reports
PATCH  /accounts/:id/set_default
PATCH  /accounts/:id/remove_default
DELETE /accounts/:id/clear_filter
POST   /accounts/sync_all
PATCH  /accounts/reorder
GET    /accountable_sparklines/:accountable_type
/depositories, /credit_cards, /vehicles, /other_assets, /other_liabilities   new, create, edit, update
/properties   new, create, edit, update + GET/PATCH :id/balances, GET/PATCH :id/address
```

`GET /accounts/:id/activity_filters` and `PATCH /accounts/:id/reconcile_all` belong to WS-11.

## Contracts

- **Provides:**
  - the `AccountTabs` rendering
  - the account form partial for WS-24 and WS-25
  - the `LayoutSlots` sidebar accounts provider
- **Uses:**
  - `kernel::sync::request`
  - series data from `engine-balances` (falls back to fixtures until WS-12 merges)

## Watch out for

- **`accounts.classification`** is a generated column. Never write it.
- **Liability balances** are stored positive; sign handling for net worth is in WS-12.
- **`accounts.status`** values (`active`, `disabled`, `draft`, `pending_deletion`, …) drive visibility. Check `Account` scopes.

## Done when

- [ ] Every route above works and every page matches Sure on the copy of your data (desktop and mobile).
- [ ] Creating each account type with an opening balance writes the same anchor valuation Sure writes. Checked by the ported `opening_balance_manager` and `current_balance_manager` tests.
- [ ] The account page shows tabs registered by other crates. Use a dummy tab in a test.
- [ ] The listed tests are ported and pass.

## Balance managers, reconciliation and anchors

Ported for manual accounts:

- `opening_balance_manager_test.rb`: all twelve cases, in `crates/feat-accounts/src/balances.rs`.
- `current_balance_manager_test.rb`: the four manual cases ("when one or more reconciliations
  exist...", "all manual non cash accounts...", "when no reconciliations exist on cash accounts...",
  "when no reconciliations exist on credit card accounts..."). Also "a manual account set twice on
  one day keeps one reconciliation" is a guard added with this port.
- `reconciliation_indicator_test.rb`: "is matched when every transaction is reconciled", "needs
  attention when a transaction is unreconciled", "has no indicator without statements or
  transactions", in `crates/feat-accounts/src/reconciliation.rs`. The indicator is not yet shown on
  the account page.

Deferred, provider-linked (the linked current anchor and provider imports):

- `current_balance_manager_test.rb`: "when no existing anchor for linked account, creates new anchor",
  "anchors a linked account balance on the date it is given", "a statement older than the anchor is
  recorded on its own date", "a repeated statement date updates the anchor in place", "moves a stale
  anchor forward when the imported ledger explains the balance change", "preserves a stale anchor as a
  waypoint when the explained-anchor reuse flag is off", "records a partial-import reading without
  reusing an explained anchor", "an anchor already moved forward in place is not double counted on the
  next sync", "a split of a transaction already inside the anchor does not make an unchanged reading
  look unexplained", "current anchor lookup resolves a same-date duplicate to the newest row",
  "preserves a stale anchor when the explaining window mixes currencies", "preserves a stale anchor
  whose own currency no longer matches the account", "preserves a stale-currency anchor even when
  every flow matches the new currency", "does not move a stale anchor forward on an investment
  account", "moves a stale anchor forward when it is off by exactly one BHD minor unit", "preserves a
  stale anchor when it is off by just beyond one BHD minor unit", "moves a stale anchor forward when it
  is off by exactly one JPY minor unit", "preserves a stale anchor when it is off by just beyond one
  JPY minor unit", "does not preserve same-day anchor as reconciliation", "a late-posted same-day
  transaction explains the stale anchor", "a pending row claimed in place keeps the stale anchor as a
  known limitation", "current_balance returns balance from current anchor", "current_balance falls
  back to account balance when no anchor exists".
- `anchor_behavior_scenarios_test.rb`: all five cases ("a mid-day reading is not frozen as that day's
  closing balance", "history stays grounded at the provider's reading when the ledger cannot explain a
  move", "ordinary syncs whose ledger explains every move leave no valuation clutter behind", "a
  liability reading survives a multi-day gap with the right sign math", "repeat syncs on the same day
  neither accumulate rows nor freeze intra-day readings"). Each drives a provider sync.
- `reconciliation_indicator_test.rb`: "is matched when the latest statement reconciles to the account
  balance" and "needs attention for an unreconciled transaction after a matched statement period".
  Both need uploaded `AccountStatement` records, which are not ported.

Also deferred to the provider workstreams: linked-account `set_current_balance` writes, stale-anchor
rotation and ledger explanation (`ledger_explains?`, `Account::LedgerFlows`), and historical statement
recording (`record_historical_balance`).

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 7,886 lines of Ruby/ERB to port (93 files), 3 JS/CSS/asset files to copy (6 KB), 32 test files to port (about 10,593 lines).

### Port (Ruby / ERB)
- `app/components/UI/`: account_page.html.erb, account_page.rb
- `app/components/UI/account/`: chart.html.erb, chart.rb, health_status.html.erb, health_status.rb, hidden_param_fields.rb
- `app/controllers/`: accountable_sparklines_controller.rb, accounts_controller.rb, credit_cards_controller.rb, depositories_controller.rb, other_assets_controller.rb, other_liabilities_controller.rb, properties_controller.rb, vehicles_controller.rb
- `app/controllers/concerns/`: account_authorizable.rb, accountable_resource.rb
- `app/helpers/`: accounts_helper.rb, credit_cards_helper.rb
- `app/models/`: account.rb, account_order.rb, accountable_sparkline.rb, address.rb, credit_card.rb, depository.rb, other_asset.rb, other_liability.rb, property.rb, vehicle.rb
- `app/models/account/`: anchorable.rb, current_balance_manager.rb, health_status.rb, logoable.rb, opening_balance_manager.rb, reconciliation_indicator.rb
- `app/models/balance_sheet/`: account_group.rb
- `app/models/concerns/`: accountable.rb
- `app/models/property/`: purchase_value.rb
- `app/views/accountable_sparklines/`: show.html.erb
- `app/views/accounts/`: _account.html.erb, _account_sidebar_tabs.html.erb, _account_type.html.erb, _accountable_group.html.erb, _balance_card.html.erb, _empty.html.erb, _form.html.erb, _logo.html.erb, _logo_field.html.erb, _logo_forms.html.erb, _scheduled_balance_tooltip.html.erb, _sort_mode_bar.html.erb, _sort_mode_toggle.html.erb, _summary_card.html.erb, _sync_controls.html.erb, confirm_unlink.html.erb, index.html.erb, new.html.erb, show.html.erb, sparkline.html.erb
- `app/views/accounts/index/`: _account_groups.erb, _manual_accounts.html.erb
- `app/views/accounts/new/`: _container.html.erb, _method_selector.html.erb
- `app/views/accounts/show/`: _header.html.erb, _menu.html.erb
- `app/views/credit_cards/`: _form.html.erb, edit.html.erb, new.html.erb
- `app/views/credit_cards/tabs/`: _overview.html.erb
- `app/views/depositories/`: _form.html.erb, edit.html.erb, new.html.erb
- `app/views/other_assets/`: _form.html.erb, edit.html.erb, new.html.erb
- `app/views/other_liabilities/`: _form.html.erb, edit.html.erb, new.html.erb
- `app/views/properties/`: _currency_trend_card.html.erb, _form.html.erb, _form_alert.html.erb, _form_tab.html.erb, _form_tabs.html.erb, _overview_fields.html.erb, address.html.erb, balances.html.erb, edit.html.erb, new.html.erb
- `app/views/properties/tabs/`: _overview.html.erb
- `app/views/vehicles/`: _form.html.erb, edit.html.erb, new.html.erb
- `app/views/vehicles/tabs/`: _overview.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: account_sort_mode_controller.js, account_type_selector_controller.js, stale_account_action_controller.js

### Tests to port (behaviour oracle)
- `test/components/UI/account/`: chart_test.rb, health_status_test.rb
- `test/controllers/`: accountable_sparklines_controller_test.rb, accounts_controller_test.rb, accounts_new_localization_test.rb, credit_cards_controller_test.rb, depositories_controller_test.rb, other_assets_controller_test.rb, other_liabilities_controller_test.rb, properties_controller_test.rb, vehicles_controller_test.rb
- `test/controllers/settings/`: appearances_account_order_test.rb
- `test/helpers/`: accounts_helper_test.rb
- `test/interfaces/`: accountable_resource_interface_test.rb
- `test/models/`: account_test.rb, address_test.rb, credit_card_test.rb, property_test.rb
- `test/models/account/`: anchor_behavior_scenarios_test.rb, current_balance_manager_test.rb, destroy_later_test.rb, entry_test.rb, health_status_test.rb, linkable_test.rb, logoable_test.rb, opening_balance_manager_test.rb, reconciliation_indicator_test.rb, transaction_test.rb
- `test/models/property/`: cost_tag_test.rb, purchase_value_test.rb
- `test/views/accounts/`: balance_card_view_test.rb, logo_view_test.rb

### Translations
- `config/locales/views/accounts/` (all languages)
- `config/locales/views/credit_cards/` (all languages)
- `config/locales/views/depositories/` (all languages)
- `config/locales/views/other_assets/` (all languages)
- `config/locales/views/other_liabilities/` (all languages)
- `config/locales/views/properties/` (all languages)
- `config/locales/views/vehicles/` (all languages)
<!-- SOURCE-MAP:END -->
