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
- [x] The account page shows tabs registered by other crates. Use a dummy tab in a test.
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

## Controller tests (batch 2)

Ported: vehicle and credit card create, update, statement cycle, purchase price and date, and the
edit form (`crates/feat-accounts/tests/vehicle_and_card_details.rs`, `vehicle_purchase.rs`,
`vehicle_purchase_edits.rs`). Commits bfc5832, 5e39aa3, a656b6d and the 126 case in the latest
commit. Sparkline guards: `sparklines.rs`.

Ported, the 126 case was added last:
- `vehicles_controller_test.rb`: all twenty cases, by name in the test files above.
- `credit_cards_controller_test.rb`: "creates with credit card details", "updates with credit card details", "updates the statement cycle", "clearing the statement cycle stores blanks as no cycle", "a statement cycle day outside the month is rejected".
- `accountable_sparklines_controller_test.rb`: "show does not trigger auto-sync", "show renders an empty series without a trend".

Ported in the final pass: `depositories_controller_test.rb` "the account type select is labelled from the locale" (`tests/simple_type_forms.rs`; the select id is `account[accountable_attributes]_subtype`, not Sure's `account_subtype`), and `accountable_sparklines_controller_test.rb` "sparkline skips accounts excluded from reports" (`tests/sparklines.rs`).

Deferred, provider-linked (enable banking, lunch flow, SimpleFIN, Sophtron, member-connectable providers):
- `credit_cards_controller_test.rb`: "updates enable banking balance interpretation flag when linked", "an edit saved through Turbo still applies the provider settings", "clears enable banking balance interpretation flag when toggled off", "does not persist enable banking flag when the account update fails", "handles malformed enable banking params without error", "ignores enable banking params for accounts without an enable banking link", "updates lunch flow balance interpretation flag when linked", "clears lunch flow balance interpretation flag when toggled off", "resyncs lunch flow when the card limit changes in available credit mode", "turning the flag on and setting the limit together syncs once", "a limit change does not resync lunch flow outside available credit mode", "does not persist lunch flow flag when the account update fails", "hides the lunch flow toggle for accounts without a lunch flow link", "updates SimpleFIN balance sign override when linked", "clears SimpleFIN balance sign override when automatic is selected", "does not persist SimpleFIN override when the account update fails", "normalizes an unsupported SimpleFIN balance sign to automatic", "hides the Sophtron balance sign select for accounts without a Sophtron link", "updates Sophtron balance sign override when linked", "applies a Sophtron sign override when the card requires manual sync", "failed Sophtron balance application rolls back and can be retried", "applies a Sophtron sign override when the parent item requires manual sync", "clears Sophtron balance sign override when automatic is selected", "does not persist Sophtron override when the account update fails", "normalizes an unsupported Sophtron balance sign to automatic".
- `depositories_controller_test.rb`: "a member-connectable provider is offered to a member and withheld from a guest", "a member sees only member-connectable providers in the method selector", "an admin still sees every configured provider in the method selector", "a member is offered manual entry even with no connectable providers".
- `accountable_sparklines_controller_test.rb`: "linked investment sparkline does not load full account records".

Deferred, sharing and member finance settings (no sharing in the Rust port yet):
- `accountable_sparklines_controller_test.rb`: "group sparkline only includes accounts the user can access", "group sparkline cache is not shared between users with different access", "group sparkline cache is invalidated when account sharing changes", "group sparkline cache is invalidated when account ownership moves without a share change", "group sparkline cache is invalidated when a share is replaced without a newer timestamp", "sparkline skips shared accounts not included in the member's finances", "sparkline cache follows the member's finance setting".

Deferred, Turbo and return_to handling, and category matcher (not ported):
- `depositories_controller_test.rb`: "create falls back to the stored return_to when no form param is present", "create prefers the form return_to over the session value", "create ignores an external return_to (open-redirect guard)", "an edit saved through Turbo returns to the page it was opened on with a refresh", "an edit saved through Turbo ignores a referer from another host", "an edit that fails through Turbo re-renders the form", "the edit form submits through Turbo; the new-account form posts the page", "update persists enable_category_matcher through the shared update action", "edit form renders category matcher toggle only for accounts that support it".

Deferred, logos and icons (Brandfetch, uploads, icon picker), owned by the logo workstream:
- `depositories_controller_test.rb`: "edit form explains the institution domain and links to Brandfetch settings when the key is missing", "edit form only explains the institution domain when Brandfetch is configured", "update uploads a logo that replaces Brandfetch", "update stores an uploaded logo when the same submit changes the accountable", "update rejects a logo that is not an image", "update applies the icon chosen in the form", "create with an institution domain fetches an icon for the new account", "create applies the icon picked in the new account form instead of fetching one", "create attaches an icon uploaded in the new account form", "new account form offers the picker without an account id", "update with a chosen icon skips the automatic fetch for a new domain", "update without a chosen icon fetches one for a new domain", "update saves the account when the chosen icon cannot be downloaded", "update falls back to the paced automatic fetch when the chosen icon fails for a new domain", "update lets an upload win over an icon chosen in the same form", "update leaves the icon alone when the form fails", "edit form previews the icon and keeps the choice for saving", "edit form offers the picker before a domain is saved".

The return_to and Turbo cases of the depositories controller are ported in the final pass (`tests/account_return_to.rs`, `tests/account_turbo.rs`; the return_to is a signed cookie `_rsure_return_to` stored by the account forms' GET pages). Still deferred from the list above: "update persists enable_category_matcher through the shared update action" and the linked half of "edit form renders category matcher toggle only for accounts that support it" (provider-linked accounts only; the manual half is ported).

`accounts_controller_test.rb` and the batch 3 files are classified in the sections below, with the final pass at the end.

## Property controller tests

Source: `test/controllers/properties_controller_test.rb` (75 tests). The purchase value step, which sets the purchase price and date, is part of the setup wizard, so it is pending with the wizard rather than deferred. The anchor machinery it needs is the vehicle purchase path in `update.rs` (`apply_purchase`).

Ported:
- "updates property overview" (`crates/feat-accounts/tests/property_overview.rs`).
- The setup wizard (`crates/feat-accounts/tests/property_setup.rs`): "creates property in draft status and redirects to balances step", "shows balances tab", "shows address tab", "updates balances tab", "updates address tab", "address update activates draft account", "value step dates the first valuation on the purchase date", "value step defaults the purchase date to today", "resubmitting the value step moves the purchase valuation instead of adding one", "value step rejects a purchase date in the future", "value step shows the purchase date only while the property is being set up", "value step asks for the purchase price while the property is being set up", "value step defaults the purchase date to before a value the draft already has", "value step dates a blank purchase date before a value the draft already has", "value step keeps the default purchase date within the accepted range", "value step shows the saved purchase price, not a later value", "value step keeps showing the saved purchase price when a blank price is rejected", "value step ignores a malformed account parameter", "value step rejects an unknown currency", "value step rejects an unknown currency on a valid submission", "value step keeps the submitted price when the purchase date is rejected", "value step rejects an oversized or non-string purchase date and keeps the submitted price" (the form transport sends only strings, so the non-string half, a JSON body, has no Rust counterpart and is not ported).
- "new and edit forms let the user keep notes on the property" (notes on the new and edit forms).

Decisions in the wizard port:
- A draft's purchase date that does not parse, or is in the future or older than 30 years, is "Enter a purchase date that isn't in the future or more than 30 years ago." (`properties.update_balances.invalid_purchase_date`), as Sure's `PurchaseValue#valid_date?` decides it. "Purchase date is invalid" is the generic account form's message for an unparseable date only (`accounts.form.errors.purchase_date_invalid`).
- A purchase date on or after the oldest entry is "Purchase date must be before the account's oldest entry" (`accounts.form.errors.purchase_date_must_precede_entries`), checked before anything is written.
- The currency is checked before the date and the price, as Sure checks it.
- Property update, balances and address behave as Sure: an active property renders its page with the inline message ("Property details updated successfully.", "Balance updated successfully.", "Address updated successfully."), a draft redirects to the next step with no notice (`tests/property_update_messages.rs`).
- The oldest-entry error text is Sure's: "Opening balance date must be before the oldest entry date" for the property value step (from `OpeningBalanceManager#date_error`), and for a vehicle the full message "Purchase date must be before the account's oldest entry" built from `activerecord.errors.models.vehicle.attributes.purchase_date.must_precede_entries`. The invented `accounts.form.errors.*` keys are removed.

Deferred, with the reason:
- "balances update handles validation errors" and "address update handles validation errors" stub a model method (`CurrentBalanceManager`, `Property#update`) to fail. Rust has no seam for that, and the failure paths are covered by the balance and address tests above.
- "address update handles validation errors" also stays deferred: Sure's Address has no validations, so the failure branch cannot be reached over HTTP.
- Ported in the final pass (`tests/property_return_to.rs`): "address update on draft account honors stored return_to over the account page", "address update ignores an external stored return_to (open-redirect guard)", "address update tolerates a non-String stored return_to without raising" (as a `return_to[]=` query key that is ignored).

Deferred: provider valuations (AVM, Chimnie, refresh, linking a manual property to a provider):
- "new shows method selector when an AVM provider is configured", "new skips method selector when no AVM provider is configured", "new renders AVM lookup form for a configured provider", "AVM lookup renders a preview without creating an account", "AVM preview warns when no property record was found", "AVM confirm creates the account from the signed preview token without a provider call", "re-renders lookup form when the AVM provider returns an error", "rejects AVM confirm without a valid signed preview token", "rejects an AVM preview token minted for another family", "rejects incomplete AVM submissions before calling the provider", "rejects AVM creation for unconfigured providers", "Chimnie lookup form asks for a UPRN and a UK address", "Chimnie lookup previews the estimate range and confidence by UPRN", "Chimnie lookup requires a UPRN without spending a request", "Chimnie confirm creates a GBP property linked by UPRN", "refresh_valuation queues a forced refresh of the property", "refresh_valuation does nothing for properties without a provider", "refresh_valuation refuses when the provider is no longer configured", "method selector shows provider logos for valuation providers", "refresh_valuation is scoped to the current family", "overview offers a valuation refresh for provider-linked properties", "link_valuation links a manual property after its first valuation succeeds", "link_valuation keeps the property unlinked when the first valuation fails", "link_valuation keeps the property unlinked when the provider budget is spent", "link_valuation refuses an unconfigured provider", "link_valuation refuses providers that need a property identifier", "link_valuation refuses addresses outside the provider's country", "link_valuation requires a known country", "link_valuation does not replace an existing provider", "link_valuation is scoped to the current family", "overview offers linking a manual property to a configured provider".
- "editing the living area marks it as user-set, so valuation refreshes send it" (the user-set area lock only matters to valuation refreshes).

Deferred: cost tags and purchase costs (tags and transactions workstream):
- "updates the property's cost tag", "rejects a cost tag from another family", "rejects a cost tag that no longer exists", "edit form offers the family's tags as the cost tag", "overview shows the purchase costs, cost basis and gain after costs", "the cost link leaves out transfers, pending transactions and accounts the viewer can't see", "overview says the rate is unavailable for a cost without a stored rate", "overview shows the costs of a foreign-currency property in the family currency", "overview has no purchase costs without a cost tag".

Deferred: family-currency trends (FX workstream):
- "overview shows the trend in the family currency for a foreign-currency property", "overview shows an infinite family-currency trend from a zero purchase value", "overview says the rate is unavailable instead of guessing a family-currency trend", "overview has no family-currency trend when the property is in the family currency".

Deferred: icon picker (logo workstream):
- "edit form leaves out the icon picker, which property updates do not save".

## Accounts controller tests (classification)

Source: `test/controllers/accounts_controller_test.rb` (184 tests, 2670 lines). Classified by area, in file order. The "Pending" bullets below were all ported in the final pass (see "Final pass" at the end); only the bullets marked Deferred remain open.

Deferred, provider-linked or other workstream (by the test areas and Sure line numbers):
- Provider connection cards on the index, including Plaid, SimpleFIN, Trading 212, Kraken, IBKR, on-chain wallets, Trade Republic, SnapTrade (lines 22–253, 569–627): provider workstreams.
- Partial-member sharing on the index cards and connection banners (lines 253–531, 2449–2524): sharing workstream.
- Provider-linked unlink, select_provider, SnapTrade and legacy unlink (lines 2153–2425): provider workstreams.
- Plaid sync-all and orchestration (lines 1250–1263): provider workstream.
- Linked-account balance updates and their filter (lines 1014–1097): linked accounts, provider workstream.
- Statements tab (lines 1365–1484): statements workstream.
- Logo options (lines 2267–2327): logo workstream.

Pending, WS-10 scope, not yet ported (manual-account behaviour whose routes or views are not built in Rust yet):
- Index: empty states, excluded-from-reports indicator, whole-row clicks, Plaid add-accounts wording (lines 14–215, 553–568, 2225–2260 toggles).
- Show: reconciliation indicator, status for positions below zero, scheduled balance tooltips, custom date range chart, activity filters and badges, clear_filter, search carry-over, per_page memory (lines 105–131, 644–720, 733–1243, 1849–1907).
- Ported: "reconcile_all marks every transaction on a manual account and keeps statement data", "reconcile_all rejects an unknown status", "reconcile_all returns not found when manual reconciliation is disabled" (`crates/feat-accounts/tests/reconcile_all.rs`, route `src/bulk_reconcile.rs`).
- Deferred: "reconcile_all requires write permission" (account shares, sharing workstream); "reconcile_all rejects a synced account" needs a provider-linked fixture (provider workstream).
- Pending, WS-10 scope: bulk reconciliation visibility on the show page, the reconciliation filter on manual accounts, and the remaining reconcile_all cases (lines 777–1000).
- Split and trade rows, N+1 query guards on show (lines 1272–1343).
- Ported, activity filters (lines 733–1243), in `crates/feat-entries/tests/account_activity_search.rs` and `crates/feat-accounts/tests/show_bulk_reconcile.rs`, `reconcile_all_guards.rs`: the filter menu, badges, clear_filter, chart period and view links, search carry-over, balance updates filter, reconciliation filter, bulk reconciliation menu and the per_page memory cases (1849–1881).
- Ported, credit card overview tab (lines 1493–1797), `tests/credit_card_overview.rs` and `tests/credit_card_statement.rs`.
- Ported: "account activity keeps excluded entries visible so they can be restored" (1817), "account activity constrains long category labels before the amount on wide screens" (1908), "show points an unmatched transaction with a counterpart to the transfer matcher" (139).
- Deferred, investments and loans: "renders investment account with gains chart view" (1827), "a loan account page builds its payoff projection once for the chart and the Schedule tab" (1838), "account activity marks trade amounts as privacy-sensitive" (1807), "show delegates whole-row trade clicks to the drawer link" (1285), "show lists positions that went below zero in the account status" (644), "show adds the scheduled projection to the investment value tooltip" (696), "show omits the scheduled projection from the investment value tooltip without scheduled entries" (706), "activity pagination keeps activity tab when loaded from holdings tab" (1887).
- Deferred, splits (backlog) and Rails query-count guards: "show avoids N+1 split-parent queries across paginated entries", "show groups split transactions into a single split-group row when grouping is enabled", "show renders split children as flat rows when grouping is disabled", "show avoids N+1 queries when loading split parents for grouped display", "show avoids N+1 transfer queries across paginated entries".
- Deferred, sharing: "a member who cannot open the account does not see its status", "a member sees the status of an account shared with them", "reconcile_all requires write permission", "reconcile_all allows a member with full_control", "show hides bulk reconciliation from a read-only share", "toggle_exclude_from_reports requires write permission".
- Ported with a linked fixture (an `account_providers` row): "show hides the reconciliation filter on a synced account and drops the param", "reconcile_all rejects a synced account", "show hides bulk reconciliation on a synced account".
- Destroy (lines 2082–2116): account deletion is deferred by the coordinator's constraint.
- Set default and remove default, reorder and the sidebar drag handles (lines 2339–2366, 2537–2561).
- Ported, sparkline freshness (`crates/feat-accounts/tests/sparkline_freshness.rs`): "sparkline is re-rendered when the account's balances change" (ported as the account's own record changing, which the version digests), "an outdated version must be revalidated" (`must-revalidate`).
- Ported, sparkline controller and sidebar versions (`tests/sidebar_sparklines.rs`, `tests/sparkline_freshness.rs`, `tests/sparklines.rs`, with a clock seam for "sidebar sparkline URLs change the next day"): "sparkline stays fresh when another account syncs", "sparkline is re-rendered after the account's own sync completes", "an investment sparkline is re-rendered after any family sync", "sidebar sparkline URLs carry a version the browser may reuse", "a sidebar sparkline URL changes when the account's balances do", "sidebar sparkline URLs change the next day", "sparkline does not trigger auto-sync", "sparkline renders an empty series without a trend" (unit test of `frame()`: the Rust series always spans its period, so the empty branch is unreachable over HTTP), "sidebar shows drag handles only with the manual account order".
- Deferred: "sparkline is re-rendered when the account's provider link changes" (provider link), "sidebar fragment cache does not log a bogus template digest error" (no fragment cache in Rust), "the sidebar keeps room for its scrollbar" (layout in crates/ui).
- Deferred, SimpleFIN setup CTA and relink modal (lines 2630–2670: "when unlinked SFAs exist and manuals exist, shows setup button only", "when SFAs exist and none unlinked and manuals exist, no relink modal is shown (unified flow)", "when no SFAs exist, shows neither CTA"): SimpleFIN provider workstream.
- Ported, default and reorder (`crates/feat-accounts/tests/default_and_reorder.rs`, with the existing `account_actions.rs` cases): "set_default sets user default account", "remove_default clears user default account", "reorder saves the manual order of one account group", "reorder rejects an unknown group", "reorder drops accounts from another family". "set_default rejects ineligible account type" is covered by the property refusal case, since the fixture set has no investment account.
- Ported, sync (`crates/feat-accounts/tests/sync_account.rs`): "should sync account". "syncing unlinked account calls account sync_later" is covered by the same pending-sync row check.
- Deferred, sync of a linked account (lines 2129–2145) and Plaid sync-all (1250–1263): provider workstream.

## Batch 3 (classification)

Covered by the Rust sync-health tests (`crates/feat-accounts/tests/account_health.rs`), so not repeated:
- `test/models/account/health_status_test.rb`: "a failed last sync is an error" (ported as "a failed latest sync is reported"), "a retry whose job was lost after a failure is a stale warning" (ported as "a pending sync past its visible time is reported as unfinished"), "a sync still running shows no issue" (ported as "a recent pending sync is not reported"), "a sync that went through after a failed one clears the issue" (ported as "a later completed sync clears an earlier failure").

Ported in the final pass: `accounts_new_localization_test.rb` (3, `tests/accounts_new_localization.rs`); `accounts_helper_test.rb` (the sidebar ids and version cases, `tests/accounts_helper.rs`); `balance_card_view_test.rb` (2, `tests/balance_card_view.rs`); `logo_view_test.rb` (2, `tests/logo_view.rs`); `health_status_test.rb` component (renders nothing for a healthy account; `tests/health_status_component.rs`); `chart_test.rb` (the non-loan, unlinked cases, `tests/account_chart.rs`); `activity_feed_data_test.rb` and `activity_date_test.rb` (`crates/feat-entries/tests/activity_feed_data.rs`, `activity_date.rs`).

Deferred, with exact names:
- `health_status_test.rb`: "a stale last sync is a warning" (the Rust sync model has no `stale` status: sync workstream); "positions below zero list each security and link to the holdings tab", component "renders each issue with its details and link", "formats each position's date and quantity the way the family sees them" (holdings, WS-24).
- `accounts_helper_test.rb`: the three logo wrapper-id cases, "logo caption names where the shown icon comes from", "sidebar cache key changes with the Brandfetch client id" (logos), "sidebar cache key changes when a provider link is removed" (provider link).
- `logoable_test.rb` (the upload, Brandfetch and icon cases, listed in the account_test deferrals below).
- `chart_test.rb`: loan cases ("a loan account with a chart payload mounts the loan balance chart and nothing else", "a loan account's chart is titled remaining balance only when it has the loan chart", "a loan without a chart payload falls back to the chart every account has", "the legend lists only the series the payload marks visible", "the legend names the interest and principal shares only with the scheduled line", "a projection with no payoff date shows the not-converged notice in place of the cards", "the projection cards state the basis of their comparison", "a loan's period picker offers a subset of the shared periods", "a loan's change line compares with the original loan amount": WS-25); "linked account on 5Y period with trimmed history shows vs available history comparison" (provider link); "the card builds its balance series once per render" (Ruby memoisation). The gains cases are ported as function-level tests only.
- `activity_feed_data_test.rb`: "returns cash and holdings data for investment accounts" (WS-24).
- `destroy_later_test.rb` (11 cases): account deletion, deferred by the coordinator's constraint.
- `entry_test.rb` (56) and `transaction_test.rb` (84): entries workstream (`crates/feat-entries`).

## Final pass

Ported in the final pass, beyond the lists above:
- Account page shell (`UI::AccountPage`): `tests/account_page.rs`: "should get show", "show has no account status for a healthy account", "account reconciliation indicator renders only on the account page", "show links the Accounts crumb back to the accounts list", "the accounts list itself stays the unlinked current crumb", "show renders the scheduled balance tooltip when a scheduled transaction exists". Chart: "show renders the balance chart as drag-selectable for a custom date range", "show honors a custom start_date/end_date range", "show's period links keep the activity filters but not the dates of the range they replace", "show's chart-view select keeps a dragged range and the activity filters", "show's chart-view select carries no range for a preset period".
- Index: "should get index", "index delegates whole-row account clicks to the account link", "index shows the excluded-from-reports indicator with its explanation", "index omits the excluded-from-reports indicator for included accounts", "disabling an account keeps it visible on index", "toggle_active disables and re-enables an account", "toggle_exclude_from_reports toggles the flag on an account", the empty state half of "index shows the empty state for a family with nothing to list, and not once it has a connection".
- `account_test.rb` (manual scope): the history_start_date cases (7), the projection cases (9, `tests/account_projection.rs`), the create_and_sync and set_current_balance cases (`tests/account_model.rs`, `account_model_rules.rs`), tax treatment for depository ("tax_treatment returns nil for non-HSA depository accounts", "tax_treatment returns nil for accountables that do not implement it", "tax_advantaged? returns true for HSA depository accounts", "taxable? returns true for non-HSA depository accounts") with the tax badge in the account header, "gets short/long subtype label" (depository half), "accountable display names expose singular and group contexts", "subtype set as a top-level account attribute persists on create", "subtype persists on create when attributes arrive in permit order", "included_in_reports scope excludes accounts marked as exclude_from_reports".
- `address_test.rb` (5), `credit_card_test.rb` (date rules and statement ledger, `tests/credit_card_model.rs`, `credit_card_statement.rs`), `purchase_value_test.rb` (9), `accountable_resource_interface_test.rb` (3: shows new form, shows edit form, update saves currency change).
- Flash notices name the class as Sure does ("Depository account created", "Credit card account updated"). The account type selector links carry `return_to` and `step=method_select`.

Still deferred, by exact Sure name:
- `appearances_account_order_test.rb` (3): "appearance page offers the account order", "updates the account order and keeps other preferences", "ignores an unknown account order" (the settings appearance page belongs to feat-settings).
- `linkable_test.rb` (21): provider-linked accounts.
- `account_test.rb`: investment and crypto tax delegation ("tax_treatment delegates to accountable for Investment", "tax_treatment delegates to accountable for Crypto", "tax_advantaged? returns true for tax-advantaged accounts", "tax_advantaged? returns false for taxable accounts"; WS-24); holdings ("negative_positions lists calculated positions below zero", "negative_positions ignores linked accounts", "negative_positions skips the holdings query for an account without holdings", "current_holdings prefers latest provider snapshot holdings across currencies", "a closed provider cannot hide an earlier active provider snapshot"); provider ("linked cash and investment accounts hide balance updates by default", "manual accounts and linked non-cash accounts show balance updates", "create_and_sync skips sync_later when skip_initial_sync is true", "history_start_date on linked investment account resolves to provider activity ignoring default anchor", "history_start_date on linked investment account returns nil when no provider activity exists"); loans, WS-25 ("create_and_sync dates a loan's opening anchor on its start date", "a loan whose start date is on the earliest supported entry date keeps the form's opening date", "a loan started the day after the earliest supported date is anchored on its start date", "create_and_sync rejects a loan with a future start date and writes no anchor", "a provider-created loan keeps the default opening date"); goals ("linked_to_goal? is true only for an account linked to a goal"); sharing ("owned_by? returns true for account owner", "shared_with? returns true for owner and shared users", "shared? returns true when account has shares", "permission_for returns correct permission level", "accessible_by scope returns owned and shared accounts", "included_in_finances_for scope respects include_in_finances flag", "annotatable_by includes owned and annotate-tier shares but not read-only ones", "auto_share_with_family creates shares for all non-owner members", "auto_share_with_family grants guests read_only and other members read_write"); deletion and statements (all destroy cases, "destroying an account keeps a statement an import carries, and the import keeps it", "destroying account moves linked statements to inbox after commit", "rolled back account destroy keeps linked statements unchanged"); logos and uploads (the Brandfetch, upload and choose_logo cases).
- Not applicable in Rust: "subtype assigned before accountable is built is not dropped", "subtype assigned before accountable_type is not dropped" (ActiveRecord writer order), "set_current_balance skips the account sync when the caller schedules it", "scheduled entries are loaded once per instance and reloaded on reload", "default owner prefers a family admin before a super admin", "default owner is stable when two admins share a created_at", "a card with no account has no statement cycle", "the purchase valuation is looked up once and again after a reload".
- `credit_card_test.rb` and credit card overview: "the statement summary hides a scheduled payment the viewer cannot reach", "credit card overview hides a scheduled payment from a member without its source" (sharing).
- `property_test.rb`: the AVM cases ("names the day's reconciliation after the AVM provider", "a later manual edit on the same day drops the provider label", "leaves manual value updates alone for properties without a provider", "does not rename opening or current anchors", "link_avm_provider! never clears a link another request already made") and the five "family currency trend" cases (FX).
- Provider and sharing leftovers named in the sections above; "update persists enable_category_matcher through the shared update action" and the linked half of "edit form renders category matcher toggle only for accounts that support it".
- Known divergence: the depository subtype select id is `account[accountable_attributes]_subtype`, Sure's is `account_subtype`; the tax badge, FX warning path and the header sync icon are only partly covered (the FX warning has no test).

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

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Missing: `DELETE /accounts/:id` and its confirmation dialog, plus the 11 destroy tests.
- Items 1 and 2 need the real Sure data and a browser.
- Deferred test groups remain: sharing, provider-linked cases, logos, investment and loan cases, `appearances_account_order_test`.
- `static/js/controllers/accounts/` does not exist.
