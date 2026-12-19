# WS-31: Interactive Brokers (Flex Query sync)

| | |
|---|---|
| Wave | 4: first post-v1 integration after market data (planned only, not started) |
| Hard deps | WS-30 (provider conventions, HTTP client, rate limits, cron, Hosting settings page, price importer), WS-24 (securities, holdings engine, trades), WS-12 (balance sync and `HoldingsMaterializer` hook), WS-10 (account creation and account page) |
| Owns | `crates/provider-core/` (new, shared by every later provider), `crates/feat-ibkr/` (new), `locales/ibkr_items/`, `locales/providers/` (IBKR panel parts), `static/js/controllers/providers/`, `tools/parity/src/checks/ws31.rs`, migrations named `*_ws31_*` |
| Status | Phases A and B built: `provider-core`, and in `feat-ibkr` the Flex client, parser, importer with the history walk, the four processors, the item syncer (through new kernel hooks for provider items, balance overrides and accounts-page cards), the screens, the Providers panel and the delete job. The Minitest suites for the funds, bonds and account processor are fully ported (`tests/funds_and_bonds.rs` and the processor tests). Still to do: the parity check `ws31.rs`, and the supervised run against a real account. Plan based on Sure `6cc5d94` and upstream `fcdf6bb7c` (2026-12-18). |

## Goal

Link your Interactive Brokers account once and have its holdings, trades, dividends, fees, deposits and balance history appear in RSure by themselves, matching what Sure shows for the same account. No manual entry of brokerage activity.

## What Sure does (so you know what is being ported)

Sure does **not** use IBKR's trading API or the Client Portal gateway. It uses the **Flex Web Service**: you create an Activity Flex Query in IBKR's portal, which gives you a *query id* and a *token*. Sure then:

1. Calls `SendRequest` with the token and query id (`v=3`), gets a reference code, polls `GetStatement` until IBKR has generated the XML (error codes 1004 and 1019 mean "still generating"; 1001, 1009 and 1018 mean throttled). IBKR allows 10 requests a minute per token, so Sure spaces calls 6 seconds apart. Auth errors (1012, 1015) and config errors (1014) mark the item "credentials need attention".
2. Parses the XML (`FlexStatement` per account: `AccountInformation`, `OpenPositions`, `Trades`, `CashTransactions`, `CashReport`, `EquitySummaryByReportDateInBase`, `ChangeInPositionValues`).
3. Stores the parsed sections as JSON on `ibkr_accounts`.
4. Walks **history** backwards one 365-day window per request, up to four previous calendar years, within a one-minute budget per sync, with per-window retry and give-up counters kept in `ibkr_accounts.institution_metadata["history"]`.
5. Processes linked accounts: holdings (STK, FUND, BOND; CRYPTO and CMDTY under the `CRYPTO:` and `CMDTY:` ticker namespaces; other categories are skipped and reported), trades (including fees as separate transactions, bond unit and price scaling, FX rate carried on the trade), cash transactions (deposits and withdrawals, dividends, withholding tax, interest, fees) and an anchored current balance dated to the statement's report date.
6. After each account sync, `IbkrAccount::HistoricalBalancesSync` upserts daily `balances` from the equity summary so the history chart follows IBKR's own NAV.

The user adds credentials in **Settings → Providers → Interactive Brokers**, then picks which IBKR accounts to create as RSure investment accounts, or links them to existing ones (`setup_accounts`, `select_accounts`, `select_existing_account`, `link_existing_account`).

The feature is small for an integration (about 3.0k lines of Ruby/ERB, about 3.0k lines of tests), because everything is one HTTP flow plus XML parsing. The real work is the **shared provider plumbing** it sits on, which RSure does not have yet (see next section).

## What RSure has and does not have

Checked on `main` at `15dba72`:

| Needed by IBKR | In RSure today | Plan |
|---|---|---|
| Encrypted columns in Rails' format (`query_id` deterministic, `token`, raw payloads) | `kernel::encryption` can encrypt and decrypt in both modes and is wired to `users` and `sessions` columns only | Reuse it; add typed accessors in `provider-core` |
| Durable jobs, retries, cron | `kernel::jobs` (done) | Use as is |
| Account sync request and `AccountSynced` hook | `kernel::sync`, `kernel::hooks` (done) | Use as is; add a hook for "run after the balance materialiser" (see section 4) |
| `account_providers`, `Syncable` for provider items, `ProviderItem::Syncer`, sync stats | Tables exist (copied schema) and WS-10, 11 and 12 read `account_providers` in SQL, but nothing writes or links provider rows | **New: `provider-core`** |
| `Account::ProviderImportAdapter` (`import_holding`, `import_trade`, `import_transaction`, `update_balance`) | None | **New: `provider-core`**, only the four methods IBKR calls |
| `Account::CurrentBalanceManager`, `OpeningBalanceManager` | WS-12 and WS-10 | Reuse |
| `DebugLogEntry.capture` | `engine-balances` writes `debug_log_entries` through its own `diagnostics` module | Lift a small shared writer into `provider-core::debug_log` (additive, `engine-balances` keeps working) |
| Outbound HTTP client with retries, timeouts, TLS | None (the workspace has no HTTP client dependency yet; WS-30 adds it) | Reuse WS-30's client |
| XML parsing | None | Add one XML crate (see decisions) |
| Settings → Providers page and panels | Not ported (backlog) | **New**, minimal: only the IBKR panel plus the shell it needs |
| Account list showing provider connection cards | WS-10 account list has no provider cards | **New**, IBKR card only |
| Provider registry/factory (`Provider::Factory`, `declares_connection`) | None | Not ported; one provider needs no registry. Revisit when the second provider arrives. |

## Dependency on WS-30 (market data) and investments

- **WS-24 is the real prerequisite.** IBKR writes through `import_holding` and `import_trade`, so it needs securities, holdings (with `cost_basis_source`, `account_provider_id`), trades with `exchange_rate` and `fee`, lots, and the materialiser. WS-24 explicitly left "provider holdings" out; this workstream adds the provider-written paths on top, in `provider-core`, without changing WS-24's crate.
- **WS-30 is a hard dependency, but not for fetching the statement.** The statement carries mark prices and NAV, so the import itself works without WS-30. WS-30 matters for three reasons:
  1. It introduces the provider conventions this one should follow: HTTP client, retry and backoff, `failed_fetch_count`, "never block a page load", cron entries and the Hosting settings page.
  2. IBKR creates `Security` rows with only a ticker (no exchange MIC). WS-30's price importer is what then prices those between statements, so the holdings chart is filled day by day. Without WS-30 the chart steps on report dates only.
  3. `CRYPTO:` tickers are tied to Sure's `binance_public` price provider, and `CMDTY:` (spot metals) are marked offline so nobody fetches them. WS-30 excludes crypto prices, so in RSure **`CRYPTO:` positions stay without a price feed** and show the statement's mark price only, exactly as `CMDTY:` does. If crypto prices come later, they plug into the same interface.
- Upstream moved on one related thing: Yahoo Finance now prices share classes written with a space (`ed361487`). WS-30 should be written against upstream's current Yahoo provider (it is already planned that way in `UPSTREAM-SYNC.md`), so tickers IBKR reports like `BRK B` resolve.
- Data dependency: IBKR trades in many currencies, so reports are only right once `exchange_rates` are filled (WS-30). Trades carry their own `fx_rate_to_base`, so imports do not fail without it.

## In scope

**Phase A: provider foundation (`provider-core`)**, built only as far as IBKR needs, designed so SnapTrade, Trading 212 and bank providers can reuse it:

- `account_providers` linking (`ensure_account_provider`, unlink, destroy-later), provider-item status (`good`, `requires_update`), `scheduled_for_deletion`, `pending_account_setup`, syncs with stats rows
- `ProviderImportAdapter`: `import_holding`, `import_trade`, `import_transaction`, `update_balance`, with Sure's matching rules for `external_id`, duplicates, user-modified rows and the cost-basis reconciliation priority
- `DebugLogEntry` writer (`category`, `level`, `source`, `provider_key`, `family`, `account_provider`, `metadata`)
- AR-encrypted column access for provider tables (`query_id`, `token`, raw payload columns)
- The Providers settings shell and IBKR card on the accounts page

**Phase B: IBKR (`feat-ibkr`)**

- `Provider::IbkrFlex` client: `SendRequest`, `GetStatement`, the pending/throttle/auth/config error code map, 6-second request spacing, network retries with jittered backoff, 120-second timeout, custom CA support
- `ReportParser`, `DataHelpers` (decimal and date parsing, bond handling, quantity and price scaling, currency normalisation, security resolution by ticker or conid)
- `Importer` with the history walk, its per-window state and give-up counters, and the one-minute time budget
- `Processor`, `HoldingsProcessor`, `ActivitiesProcessor`, `HistoricalBalancesSync`
- `Syncer` (credential check, import, setup stats, process, schedule account syncs) as a `kernel::jobs` job, plus a cron entry to run it daily
- Routes and screens: `create`, `update`, `destroy`, `sync`, `select_accounts`, `select_existing_account`, `link_existing_account`, `setup_accounts`, `complete_account_setup`, the IBKR provider panel with its setup steps, and the connection card with sync summary
- Create-account-from-IBKR (`Account.create_from_ibkr_account`): name `Interactive Brokers (<account id>)`, investment accountable, currency from the statement
- Unlinking (`IbkrItem::Unlinking`): detach accounts, keep their history
- Locales copied from `config/locales/views/ibkr_items/` and the IBKR panel keys
- Parity check `ws31.rs`: import the two Flex fixtures (`flex_statement.xml`, `flex_statement_funds_bonds.xml`) in both apps and compare holdings, trades, entries and daily balances

## Out of scope

- Other brokers and providers (SnapTrade, Trading 212, Questrade, Indexa, Sharesight, Trade Republic) and the bank-sync providers. `provider-core` is built so they can follow.
- The provider registry and "connections" catalogue UI (`declares_connection`, `Provider::Factory`)
- Short positions and derivatives. Sure skips and reports them; RSure does the same.
- Crypto price feeds for `CRYPTO:` positions (see above)
- Real-time quotes, order placement, anything using the IBKR trading API or Client Portal
- The multi-user rules in Sure's `ProviderItem::CardComponent.whole_connection_visible?` that hide figures from partial viewers (upstream `f0780a19`, `15f1a55a`): RSure is single user, so the card always shows everything
- Webhooks: the Flex service has none

## Routes (same as Sure)

```
/ibkr_items                    create
/ibkr_items/:id                update, destroy
/ibkr_items/:id/sync           POST
/ibkr_items/:id/setup_accounts GET
/ibkr_items/:id/complete_account_setup POST
/ibkr_items/select_accounts    GET
/ibkr_items/select_existing_account GET
/ibkr_items/link_existing_account POST
```

## Sure files to read

Everything below is at `6cc5d94`. Where upstream differs it is noted.

- `app/models/provider/ibkr_flex.rb`, `ibkr_adapter.rb` (adapter: only the account-linking behaviour; the `declares_connection` registry part is out of scope)
- `app/models/ibkr_item.rb`, `ibkr_item/importer.rb`, `report_parser.rb`, `syncer.rb`, `unlinking.rb`, `sync_complete_event.rb`, `provided.rb`
- `app/models/ibkr_account.rb`, `ibkr_account/{processor,holdings_processor,activities_processor,historical_balances_sync,data_helpers}.rb`
- `app/models/family/ibkr_connectable.rb`, `Account.create_from_ibkr_account` in `app/models/account.rb`
- `app/models/account/provider_import_adapter.rb` (the four methods above and their private helpers), `app/models/account/syncer.rb` (the IBKR history hook), `app/models/provider_item/*`, `app/models/concerns/syncable.rb`
- `app/controllers/ibkr_items_controller.rb`, `app/views/ibkr_items/`, `app/views/settings/providers/_ibkr_panel.html.erb`, the IBKR block in `app/views/accounts/index.html.erb`
- `config/locales/views/ibkr_items/*.yml`, IBKR keys under `providers.ibkr` and `settings.providers`
- `db/migrate/20260512210600_create_ibkr_items_and_accounts.rb`, `20260512211200_add_raw_equity_summary_payload_to_ibkr_accounts.rb` (already in the copied schema; no new migration needed)

## Tests to port

About 3.0k lines, listed in the order to port them:

- `test/models/ibkr_item_report_parser_test.rb`, `ibkr_account/data_helpers_test.rb`, `provider/ibkr_flex_test.rb` (these three first: pure functions and one HTTP flow)
- `test/models/ibkr_item_test.rb`, `ibkr_item_importer_test.rb`, `ibkr_item/importer_history_test.rb`, `ibkr_item/syncer_test.rb`, `ibkr_item/sync_complete_event_test.rb`
- `test/models/ibkr_account_processor_test.rb` (545 lines), `ibkr_account/processor_test.rb`, `holdings_processor_test.rb`, `funds_and_bonds_test.rb` (635 lines, the largest), `historical_balances_sync_test.rb` (386 lines)
- `test/models/account_ibkr_creation_test.rb`, `provider/ibkr_adapter_test.rb` (linking behaviour only)
- `test/controllers/ibkr_items_controller_test.rb`
- Fixtures: `test/fixtures/ibkr_items.yml`, `ibkr_accounts.yml`, `test/fixtures/files/ibkr/*.xml`. The Flex HTTP tests use stubs, not VCR cassettes; they become a mock HTTP server in the test harness.

## Upstream drift to port with it

Only four upstream commits since `6cc5d94` touch IBKR files directly, and they are small:

| Change | Where | Port? |
|---|---|---|
| `f0780a19`, `15f1a55a`: hide sync errors and counts from partial viewers on the connection card | `_ibkr_item.html.erb`, locales (`synced_without_summary`) | Take the new locale key; the "partial viewer" logic is multi-user and out of scope |
| `ProviderImportAdapter` now sets `price_at_parity: false` on imported holdings, `cost_basis_carried: true` when a user lock is carried forward, and keeps a user-edited trade label | `account/provider_import_adapter.rb` | Yes, port with the adapter. Needs the new `holdings` columns from `UPSTREAM-SYNC.md` step B. |
| `Holding::Materializer` grew by about 190 lines (parity holdings, carried cost basis) | `holding/materializer.rb` | Already tracked in `UPSTREAM-SYNC.md` for WS-24; IBKR relies on it for the holdings chart |
| `862767cf`, `904d66bb`: a commission folded into a trade amount counts as a fee | trade/fee code | Check whether it touches `ActivitiesProcessor` trade fees when porting |

Because upstream moves quickly, re-diff the IBKR file list (`git diff 6cc5d94 <target> -- $(git ls-files | grep -i ibkr)`) just before the workstream starts. Per the standing rule, every upstream change to IBKR after this one is ported lands in Rust as well.

## Decisions to make before starting

1. **Foundation scope.** Recommended: build `provider-core` with only what IBKR calls (above) and let the next provider extend it. The alternative, porting all of `ProviderItem::AccountFlow` (519 lines) and the full import adapter (1,353 lines) up front, doubles Phase A for no gain while IBKR is the only provider.
2. **XML crate.** The workspace has no XML parser. Recommended: `quick-xml` (streaming, small memory), since a multi-year Flex report can be large and low RAM is the point of the rewrite. Needs a "new dependency" note per the conventions.
3. **New crates.** `provider-core` and `feat-ibkr` are not among WS-00's stubs. They need a small `kernel`-labelled PR adding them to the workspace and to `app`, before the workstream starts.
4. **Raw payload storage.** Sure keeps the full parsed statement as encrypted JSON on `ibkr_accounts`. Keep that for parity (the schema is unchanged and Sure can still read it), but cap the in-memory working set by processing one `FlexStatement` at a time.

## Risks

- **Balance correctness is the main risk.** The anchor is dated to the statement report date and paired with that day's holdings; getting this wrong produces a "phantom balance" the size of one day's price move (Sure fixed this once). Port the processor tests before the code and run the parity check on a real statement.
- **Unverifiable offline.** There is no IBKR sandbox for Flex, so everything beyond the fixtures needs a real token. Plan one supervised run against Daniele's own account, read-only, before calling it done.
- **Rate limits.** 10 requests a minute per token; a four-year history walk plus polling can take several syncs. Keep Sure's time budget and state machine rather than simplifying them.
- **Shared tables with Sure.** IBKR rows written by RSure must remain readable by Sure (and the reverse), since going back to Sure is a requirement. Same encryption format, same `external_id` strings (`ibkr_<account>_<conid>_<date>_<currency>`), same `institution_metadata["history"]` shape.

## Estimate

- Phase A (`provider-core`): about 1 to 1.5 weeks for one agent
- Phase B (`feat-ibkr`): about 1.5 to 2 weeks for one agent, in parallel with a second on the screens and the Providers panel once Phase A's types are merged
- Real-account verification and parity: about 2 to 3 days, depends on Daniele

## Done when

- [x] Adding a query id and token in the panel starts a sync that downloads, parses and stores the statement, and lists the IBKR accounts to set up. Bad credentials show "Credentials need attention" and never crash the sync.
- [ ] Linking an IBKR account creates or fills an investment account with holdings, trades, dividends, fees, deposits and balance history that match Sure on the same statement (`ws31` parity check passes on both fixtures).
- [x] The history walk reaches back as far as Sure does, resumes across syncs, and gives up on a refused window after three tries.
- [x] Unsupported categories are skipped and reported in the debug log, not silently dropped.
- [ ] A daily sync runs from the cron list; throttle and pending responses back off and never block a page load.
- [x] Credentials and payloads are stored in Rails' encryption format and stay readable by Sure.
- [ ] The ported tests pass (names kept one to one); the Phase A types have tests of their own.
- [ ] One supervised run against a real IBKR account matches the numbers shown in Sure.

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- No `ws31` parity check exists, so item 2 fails on the parity half.
- No IBKR cron entry is registered; the lib doc comment mentions a daily cron entry, but only `destroy_ibkr_item` is registered. Throttle and backoff code exists.
- `funds_and_bonds_test` and `ibkr_account_processor_test` are not fully ported.
- `static/js/controllers/providers/` is missing; `locales/providers` has only `en.yml`.
- Item 8 needs a real IBKR account. The Wave row of this file still says 'planned only'.
