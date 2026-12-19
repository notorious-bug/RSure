# RSure feature map

Every feature of Sure, where it sits in the rewrite and what is left. Status as of `main` at `face9d3` (2026-12-18).

How to read the status column:

| Mark | Meaning |
|---|---|
| ✅ Done | Ported and merged into `main` |
| 🟠 Gaps | Merged, but parts listed in the workstream file are missing (see [What's left](#whats-left-to-do)) |
| 🔜 v1, not built | In the v1 plan, not started or only a stub |
| 🗓 Planned, post-v1 | A workstream file exists, but it starts only after v1 |
| 📋 Backlog | Deliberately left out of v1, may come later ([BACKLOG.md](BACKLOG.md)) |
| ⛔ Never | Left out by decision |

The gaps below come from reading the code on `main` (routes, module notes and the workstream files), not from running the app. The "Done when" lists were checked on 2026-12-19 (see [Verification pass](#verification-pass-2026-12-19)); items that need a real Sure database, the Rails reference app or a browser are still open.

## 1. Workstreams recap

16 of the 18 v1 workstreams are merged. About 275k lines of Rust and about 4,700 test functions.

| ID | Workstream | Wave | Status | Merged | Crate | Notes |
|---|---|---|---|---|---|---|
| [WS-00](workstreams/WS-00-kernel.md) | Kernel, schema, auth, jobs, events | 0 | ✅ Done | 2026-12-07 | `kernel`, `app` | Sure's schema at `6cc5d94`, jobs table, SSE live updates, Rails-compatible sessions and encryption, i18n, fixtures |
| [WS-01](workstreams/WS-01-design-system.md) | Design system, layout, assets, i18n plumbing | 0 | ✅ Done | 2026-12-07 | `ui` | Layouts, DS components, form macros, icons, `/design` gallery, CSP |
| [WS-02](workstreams/WS-02-sure-import-parity.md) | Copy from Sure and parity checker | 1 | ✅ Done | 2026-12-15 | `tools/sure-copy`, `tools/parity` | `sure-copy` (with `--anonymise`), parity checks for WS-12, 15, 20, 21, 22, 23, 24 |
| [WS-10](workstreams/WS-10-accounts.md) | Accounts and simple account types | 1 | 🟠 Gaps | 2026-12-10 | `feat-accounts` | Account delete route added (#12) |
| [WS-11](workstreams/WS-11-transactions.md) | Transactions, valuations, activity feed | 1 | 🟠 Gaps | 2026-12-08 | `feat-entries` | Tags, filter routes, name suggestions, bulk update and valuation edits added (#12) |
| [WS-12](workstreams/WS-12-balance-engine.md) | Balance engine and account sync | 1 | ✅ Done | 2026-12-10 | `engine-balances` | |
| [WS-13](workstreams/WS-13-taxonomy.md) | Categories, tags, merchants | 1 | ✅ Done | 2026-12-09 | `feat-taxonomy` | |
| [WS-14](workstreams/WS-14-transfers.md) | Transfers and transfer matching | 1 | ✅ Done | 2026-12-10 | `feat-transfers` | |
| [WS-15](workstreams/WS-15-analytics.md) | Income statement, cash flow, investment statement | 1 | ✅ Done | 2026-12-08 | `analytics` | Some tests wait for WS-30 (see the workstream file) |
| [WS-16](workstreams/WS-16-settings.md) | Settings, preferences, onboarding | 1 | ✅ Done | 2026-12-15 | `feat-settings` | |
| [WS-20](workstreams/WS-20-dashboard.md) | Dashboard | 2 | ✅ Done | 2026-12-15 | `feat-dashboard` | |
| [WS-21](workstreams/WS-21-reports.md) | Reports page and CSV export | 2 | ✅ Done | 2026-12-18 | `feat-reports` | |
| [WS-22](workstreams/WS-22-budgets.md) | Budgets | 2 | ✅ Done | 2026-12-17 | `feat-budgets` | |
| [WS-23](workstreams/WS-23-recurring-bills.md) | Recurring transactions and bills | 2 | ✅ Done | 2026-12-15 | `feat-recurring` | The largest crate (about 62k lines) |
| [WS-24](workstreams/WS-24-investments.md) | Investments: trades, holdings, cost basis, portfolio | 2 | ✅ Done | 2026-12-16 | `feat-investments` | Price sync added by WS-30 |
| [WS-25](workstreams/WS-25-loans.md) | Loans: amortization, payoff, simulator | 2 | ✅ Done | 2026-12-18 | `feat-loans` | |
| [WS-30](workstreams/WS-30-market-data.md) | Market data: exchange rates and prices | 3 | 🟡 In review | 2026-12-19 | `market-data` | PR open. The investment statement tests waiting for it (WS-15) and the parity check are still to do |
| [WS-90](workstreams/WS-90-release-cutover.md) | Packaging, backups, switch-over | 3 | 🟠 Gaps | — | `packaging/`, `kernel::backup` | Build, image, compose, systemd, backups and measured memory are in; the Sure switch-over rehearsal is not |
| [WS-91](workstreams/WS-91-distroless-image.md) | Distroless container image (build option) | 3 | 🟠 Gaps | — | `packaging/`, `rsure healthcheck`, `rsure backup list` | Static PostgreSQL client tools on distroless `static`; shell-free smoke test and CI `package` job. Alpine stays the default image; its build and the CI job are not yet run end to end |
| [WS-31](workstreams/WS-31-interactive-brokers.md) | Interactive Brokers (Flex Query sync) | 4 | 🗓 Planned, post-v1 | — | `provider-core`, `feat-ibkr` | Plan only. Needs WS-24 and WS-30 first, and builds the shared provider plumbing |

## 2. Full feature map

Every area of Sure, in or out of v1. Sure paths are relative to the repository root.

### Platform and infrastructure

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Database schema (all 167 tables) | `db/schema.rb` | Loaded unchanged; RSure adds only `rsure_*` tables | ✅ WS-00 |
| Background jobs and cron | Sidekiq, Redis, sidekiq-cron | `rsure_jobs` table and tokio workers | ✅ WS-00 |
| Live page updates | ActionCable, Turbo Streams | Turbo Streams over SSE | ✅ WS-00 |
| Translations | `config/locales` | Sure's YAML loaded at start-up, CLDR plurals | ✅ WS-00 |
| Health check | `/up` | `/up` | ✅ WS-00 |
| PWA manifest and service worker | `pwa_controller` | `/manifest`, `/service-worker` | ✅ WS-00 |
| Layouts, design system, icons, forms | `app/components/DS`, `app/views/layouts` | `ui` crate | ✅ WS-01 |
| Component previews | Lookbook | `/design` gallery (dev only) | ✅ WS-01 |
| Dark mode and privacy mode | layout inline scripts | Ported | ✅ WS-01 |
| Page cache | `page_cache_entries` | Recomputed per request instead | ✅ by design |
| Report body cache | `warm_reports_cache_job` | Recomputed per request instead | ✅ by design |
| Copy a Sure database and compare numbers | — | `sure-copy`, `parity` | ✅ WS-02 |
| Packaging: static binary, container, compose, systemd | Docker image, `compose.example.yml` | — | ✅ WS-90 (Caddy example included) |
| Nightly backups, `backup now`, `restore` | `backup-e2e` workflow, compose pattern | Nightly cron, a backup before migrations, `rsure backup now`, `rsure restore` | ✅ WS-90 |
| Helm chart | `charts/sure` | Not planned (compose and systemd only) | ⛔ |
| Desktop app (Tauri) | `desktop/` | Not planned | ⛔ |
| Telemetry (PostHog), usage tracking | `web_usage_tracking`, PostHog | Not planned | ⛔ |
| Sidekiq health banner, Redis error page | `sidekiq_health` | Not needed without Sidekiq | ⛔ |

### Sign-in, users and household

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Password sign-in and sign-out, database sessions | `sessions_controller` | Same `sessions` table, bcrypt passwords work in both apps | ✅ WS-00, WS-16 |
| First-run registration | `registrations_controller` | Only while no user exists | ✅ WS-16 |
| Change password | `passwords_controller` | Ported | ✅ WS-16 |
| Onboarding (preferences step) | `onboardings_controller` | Ported; trial, goals and tools steps skipped | ✅ WS-16 |
| CLI user create and password reset | — | `rsure user create`, `rsure user reset-password` | ✅ WS-00 |
| Password reset by email, email confirmation | `password_resets`, `email_confirmations` | Email, reset and confirmation pages, `send_mail` job | 🗓 WS-40, built on the `v2` branch |
| 2FA (TOTP) and passkeys | `mfa`, `webauthn_credentials`, `passkey_sessions`, `settings/securities` | — | 📋 |
| SSO (OIDC, SAML) and SSO identities | `oidc_accounts`, `settings/sso_identities`, `admin/sso_*` | — | 📋 |
| Household members, invitations, invite codes, roles | `invitations`, `invite_codes`, `bulk_invitation` | — | 📋 |
| Account sharing between members | `account_sharings` | — | 📋 |
| Admin console (families, users, system health) | `admin/*` | — | ⛔ hosted service |
| Impersonation | `impersonation_sessions` | — | ⛔ hosted service |
| Subscriptions and payments (Stripe) | `subscriptions`, `settings/payments`, `webhooks#stripe` | — | ⛔ hosted service |
| Demo data | `app/models/demo` | — | ⛔ |

### Accounts

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Accounts index, grouping, sort modes, drag to reorder | `accounts_controller`, `account_order` | Ported | ✅ WS-10 |
| New-account type and method selector (manual only) | `accounts#new` | Ported, "connect a bank" hidden | ✅ WS-10 |
| Bank (depository), credit card, vehicle, other asset, other liability forms | `depositories`, `credit_cards`, `vehicles`, `other_*` controllers | Ported | ✅ WS-10 |
| Property with overview, address and balances screens | `properties_controller` | Ported | ✅ WS-10 |
| Investment accounts | `investments_controller` | Ported | ✅ WS-24 |
| Loan accounts | `loans_controller` | Ported | ✅ WS-25 |
| Crypto accounts | `cryptos_controller` | — | 📋 |
| Opening and current balance anchors | `Account::OpeningBalanceManager`, `CurrentBalanceManager` | Ported | ✅ WS-10 |
| Account page shell, chart, tabs, health status | `accounts#show`, `UI::AccountPage` | Ported | ✅ WS-10 |
| Sync, sync all, toggle active, exclude from reports, default account | member actions on `accounts` | Ported | ✅ WS-10 |
| Delete an account | `DELETE /accounts/:id` | Not routed | 🟠 WS-10 |
| Sparklines and sidebar account list | `accounts#sparkline`, `accountable_sparklines` | Ported | ✅ WS-10 |
| Initials and color avatars | `color_avatar` | Ported | ✅ WS-10 |
| Logos fetched from the internet | `Account::LogoFetcher`, `logo_options` | — | 📋 integration |
| Property valuation (AVM: Rentcast, Realie, Chimnie, …) | `refresh_valuation`, `link_valuation` | — | 📋 integration |
| Account statements (upload, matching, coverage) | `account_statements` | — | 📋 |

### Transactions, valuations and the activity feed

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Transactions list, search, pagination, totals | `transactions#index` | Ported | ✅ WS-11 |
| Filters: account, date, type, amount, category, merchant, reconcile status | `Transaction::Search` | Ported | ✅ WS-11 |
| Tag filter | `Transaction::Search` | Not in the filter set | 🟠 WS-11 |
| Lazy filter menu, clear filter, filters kept in the session | `transactions/filters`, `clear_filter` | Not routed; filters live in the query string only | 🟠 WS-11 |
| Create, show (drawer), edit, delete a transaction | `transactions_controller` | Ported | ✅ WS-11 |
| Category, merchant and tag pickers on the form | `CategorySelect`, `MerchantSelect`, `TagSelect` | Category and merchant are plain selects; no tags on the form | 🟠 WS-11 |
| Inline category change | `PATCH /transactions/:id/category` | Ported | ✅ WS-11 |
| Inline tag change | `PATCH /transactions/:id/tags` | Not routed (the tag picker posts to it) | 🟠 WS-11 |
| Name suggestions from history | `Transaction::NameSuggestion` | Not routed | 🟠 WS-11 |
| Merchant filter view | `transactions/merchant_filter` | Not routed | 🟠 WS-11 |
| Bulk update and bulk delete | `transactions/bulk_*` | Ported (the `bulk_update/new` form route is missing) | 🟠 WS-11 |
| Update balance (valuations): create, show, notes, delete | `valuations_controller` | Ported | ✅ WS-11 |
| Change a valuation's date or amount, with preview screens | `confirm_create`, `confirm_update` | Not here yet | 🟠 WS-11 |
| Per-account activity feed and reconcile all | `UI::Account::ActivityFeed`, `reconcile_all` | Ported | ✅ WS-11 |
| Scheduled (future-dated) entries | `Entry#sync_account_later` | Ported | ✅ WS-12 |
| Bulk "categorise" wizard | `transactions/categorize`, `Transaction::Grouper` | — | 📋 |
| Splits | `splits_controller` | `feat-splits` | ✅ WS-45 |
| Attachments | `transaction_attachments` | `feat-splits`, `file-storage` | ✅ WS-45 (Active Storage Disk layout) |
| Duplicate merges for provider entries | `pending_duplicate_merges` | — | 📋 integration |

### Transfers

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Create, show, edit, delete transfers, transfer tags | `transfers_controller`, `Transfer::Creator` | Ported | ✅ WS-14 |
| Transfer kinds (credit card, loan, investment contribution) | `Transfer::InvestmentKindReconciler` | Ported | ✅ WS-14 |
| Manual transfer matching | `transfer_matches` | Ported | ✅ WS-14 |
| Automatic matching after sync, review page, rejected pairs | `auto_matches`, `Transfer::Matcher` | Ported | ✅ WS-14 |

### Categories, tags and merchants

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Categories with subcategories, color and icon | `categories_controller` | Ported | ✅ WS-13 |
| Delete with reassignment, merge, bootstrap defaults, lock, delete all | `category/deletions`, `merge` | Ported | ✅ WS-13 |
| Tags with delete and replacement | `tags_controller`, `tag/deletions` | Ported | ✅ WS-13 |
| Family merchants, merge, merchant page | `family_merchants`, `merchants#show` | Ported | ✅ WS-13 |
| Pickers (category, tag, merchant, icon) | DS components | Ported | ✅ WS-13 |
| Provider merchants and merchant logos | `provider_merchant` | — | 📋 integration |
| Merchant enhancement and detection | `family_merchants#enhance` | — | ⛔ AI |

### Balances and sync engine

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Daily balances (forward and reverse calculators, materializer) | `Balance::*` | Ported | ✅ WS-12 |
| Sync lifecycle, cancel, stale sync cleaner, sync toast | `Account::Syncer`, `syncs`, `SyncCleanerJob` | Ported | ✅ WS-12 |
| Chart series, balance sheet, net worth series and breakdown | `Balance::ChartSeriesBuilder`, `BalanceSheet` | Ported | ✅ WS-12 |
| Multi-currency conversion from stored rates | `ExchangeRate` lookup | Ported (read only) | ✅ WS-00 |
| Holdings in the balance | `HoldingsMaterializer` hook | Ported | ✅ WS-24 |
| Provider syncs and per-connection sync schedules | `sync_schedules`, provider syncers | — | 📋 integration |

### Dashboard, reports and analytics

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Income statement, category and family stats, cash flow, Sankey, spending vs normal | `IncomeStatement` | Ported | ✅ WS-15 |
| Investment statement, flows, XIRR | `InvestmentStatement`, `Portfolio::Xirr` | Ported, including the trade-history cost fallback | ✅ WS-15 |
| Dashboard sections, layout preferences, hide sections, widget sizes | `pages#dashboard` | Ported | ✅ WS-20 |
| Cash-flow data endpoint | `cash_flows#show` | Ported | ✅ WS-20 |
| Reports page, all sections, period picker, preferences, print view | `reports_controller` | Ported | ✅ WS-21 |
| Transactions CSV export | `reports#export_transactions` | Ported | ✅ WS-21 |
| Insights feed (deterministic generators) | `insights`, `Insight` | — | 📋 |
| Trends insights, AI summaries | `insight` AI generators | — | ⛔ AI |
| Google Sheets export instructions | `reports` | — | ⛔ |

### Budgets and planning

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Monthly budgets, copy previous, month picker, donut | `budgets_controller` | Ported | ✅ WS-22 |
| Budget categories, move money, uncategorised bucket | `budget_categories_controller` | Ported | ✅ WS-22 |
| Rollover | `Budget::RolloverCalculator` | Ported | ✅ WS-22 |
| Personal per-user budgets, owner switcher, budget shares | `budget_ownership`, `settings/budget_shares` | — | 📋 with household members |
| Goals, pledges, goal accounts | `goals`, `goal_pledges` | — | 📋 |
| "Plan" hub (budgets plus goals) | `plans_controller` | — | 📋 |

### Recurring transactions and bills

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Recurrence rules, schedules, presets | `RecurrenceRule`, `Schedule` | Ported | ✅ WS-23 |
| Detection (heuristic identifier and classifier) | `Identifier`, `Classifier` | Ported | ✅ WS-23 |
| Occurrence generation, matching, allocations, price changes, history backfill | `OccurrenceGenerator`, `Matcher`, `Allocator` | Ported | ✅ WS-23 |
| Recurring transactions pages, confirm, dismiss, cleanup, settings | `recurring_transactions_controller` | Ported | ✅ WS-23 |
| Bills: overview, calendar, history, paycheck view, drawer, detect | `bills_controller`, `PaycheckPlanner` | Ported | ✅ WS-23 |
| Occurrence actions (paid, skip, reopen, snooze, override amount) | `recurring_occurrences` | Ported | ✅ WS-23 |
| Calendar feed (`.ics`) with token | `bills_feeds` | Ported | ✅ WS-23 |
| Mark a transaction or transfer as recurring | `mark_as_recurring` | Ported | ✅ WS-23 |
| Bill reminders by push or email | `notify_days_before`, push delivery | — | 📋 |
| AI bill reviews, smart configurations, smart fills | `bills/ai_reviews`, `smart_fills` | — | ⛔ AI |

### Investments

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Trades: buy, sell, fee, unlock | `trades_controller` | Ported | ✅ WS-24 |
| Convert a transaction into a trade | `convert_to_trade` | Ported | ✅ WS-24 |
| Holdings, lots, cost basis methods, remap and reset security | `holdings`, `holding_lots` | Ported | ✅ WS-24 |
| Holdings engine (calculators, lot book, splits, snapshot) | `Holding::*` | Ported | ✅ WS-24 |
| Securities search (local), custom securities, manual prices | `securities`, `Security::ManualPriceImport` | Ported | ✅ WS-24 |
| Portfolio page | `portfolios#show` | Ported | ✅ WS-24 |
| Sync prices button | `holdings#sync_prices` | — | 🟡 WS-30 |
| Daily exchange rates (Frankfurter) | `Provider::Frankfurter` | — | 🟡 WS-30 |
| Daily security prices and ticker search (Yahoo Finance) | `Provider::YahooFinance`, `Security::Resolver` | — | 🟡 WS-30 |
| Hosting settings page (market data schedule) | `settings/hostings` | Sync and market data rows, reset market data | 🟡 WS-30 |
| Paid price providers (Alpha Vantage, Twelve Data, Tiingo, EODHD, MFAPI, MOEX, Tinkoff) | `app/models/provider` | — | 📋 integration |

### Loans

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Loan form: rates, variable-rate schedule, term, day-count, insurance | `loans_controller` | Ported | ✅ WS-25 |
| Amortization schedule, payments table, repayment progress | `Loan::AmortizationSchedule` | Ported | ✅ WS-25 |
| Principal and interest paid from loan payments | `PrincipalPayments`, `PaidBreakdown` | Ported | ✅ WS-25 |
| Payoff projection and chart, extra repayments simulator | `PayoffProjection`, `Simulator` | Ported | ✅ WS-25 |
| Loan insights | repayment change generator | — | 📋 with insights |

### Settings

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Profile (name, delete account, reset data) | `settings/profiles` | Ported; avatar upload left out | ✅ WS-16 |
| Preferences (currency, locale, date format, time zone, month start, toggles) | `settings/preferences` | Ported | ✅ WS-16 |
| Appearance (theme, layout) | `settings/appearances` | Ported | ✅ WS-16 |
| Exchange-rate and currency helpers for forms | `exchange_rates`, `currencies` | Ported | ✅ WS-16 |
| Hosting (market data) | `settings/hostings` | — | 🟡 WS-30 |
| Debug logs page | `settings/debugs` | The engine writes `debug_log_entries`; no page | 📋 |
| Background jobs page | `settings/background_jobs` | — | 📋 |
| Providers page (bank connections) | `settings/providers` | — | 📋 integration |
| API keys | `settings/api_keys` | — | 📋 with the API |
| Guides | `settings/guides` | — | 📋 |
| AI prompts, classifiers, LLM usage, MCP | `settings/ai_prompts`, `classifiers`, `llm_usages`, `mcp` | — | ⛔ AI |

### Data in and out

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Start from a copy of a Sure database | — | `sure-copy` | ✅ WS-02 |
| CSV and QIF import with mapping and clean-up wizard | `imports`, `import/*` | — | 📋 |
| Imports from Mint, Monarch, YNAB, Actual and Sure exports | `*_import` models | — | 📋 |
| Full data export and archived exports | `family_exports`, `archived_exports` | — | 📋 |
| PDF statement import (AI) | `pdf_imports/ai_processings` | — | ⛔ AI |

### Automation

| Feature | Sure | RSure | Status |
|---|---|---|---|
| Rules, rule groups, conditions, actions, rule runs | `rules`, `rule_groups` | `feat-rules` | ✅ WS-48 (AI, split, email and notification actions stay inert; parity check `ws48` open) |
| Weekly clean-up chats | `weekly_cleanup` | — | ⛔ AI |

### Integrations

All 📋 integration unless noted. Each plugs into the provider interfaces WS-30 introduces.

| Group | Sure providers |
|---|---|
| Market data (v1) | Frankfurter, Yahoo Finance (🔜 WS-30) |
| Bank sync | Plaid (US and EU), SimpleFIN, Enable Banking, TrueLayer, Akahu, Up, Redbark, Monobank, Fio, Mercury, Brex, Wise, Lunch Flow, Sophtron |
| Apple FinanceKit | through the mobile app and `api/v1/financekit` |
| Brokers | Interactive Brokers (🗓 planned, [WS-31](workstreams/WS-31-interactive-brokers.md)); Questrade, SnapTrade, Trading 212, Trade Republic, Indexa Capital, Sharesight (📋) |
| Crypto exchanges | Binance, Coinbase, Kraken, CoinSpot, CoinStats |
| On-chain wallets | EVM explorers (Etherscan, Blockscout, Routescan), mempool.space, Solana, Cosmos, Polkadot, Jupiter tokens |
| Property valuation | Rentcast, Realie, Chimnie, TerraScoutX |
| Webhooks | Plaid webhooks (with Plaid); Stripe (⛔ hosted service) |

### API, mobile and notifications

| Feature | Sure | RSure | Status |
|---|---|---|---|
| REST API (`api/v1/*`, about 45 controllers) | `app/controllers/api/v1` | — | 📋 |
| OAuth for the API (Doorkeeper), API keys | `oauth/*` | — | 📋 |
| Flutter mobile app | `mobile/` | Works once the API exists | 📋 |
| Web push and mobile push notifications | `web_push_subscriptions`, `push_subscription` | — | 📋 |
| MCP server | `mcp_controller` | — | ⛔ AI |

### AI (never, by decision)

Chat assistant and its tools, chat reservations, MCP, LLM providers (OpenAI, Anthropic) and usage, prompts and evals, vector stores and documents, AI categorisation and the Bayes classifier, merchant detection, AI bill setup, AI transaction filters and name suggestions, category provenance, weekly clean-up chats, PDF imports. About 36k lines in Sure.

### Hosted-service extras (never)

Changelog and release highlights, privacy and terms pages, intro and feedback pages, demo data, admin console, impersonation, subscriptions, telemetry.

## Verification pass (2026-12-19)

Each built workstream's "Done when" list was walked against `main` (`8e3cfe8a`) by reading routes, code and tests, and running each crate's tests on PostgreSQL 19. Boxes are ticked in the workstream files only where an item holds. Nothing needing your Sure data, the Rails app or a browser could be checked, so those boxes stay open. WS-30, WS-90 and WS-91 are not merged and were not checked.

| Workstream | Ticked | Open, with the main reason |
|---|---|---|
| WS-00 | 7 of 9 | Reference app on an RSure database (needs Rails); `schema/README.md` lacks the per-column type list |
| WS-01 | 2 of 5 | Gallery and layout match, console check (need a browser); gallery misses only Buttonish (a base class with no preview) |
| WS-02 | 1 of 5 | Need a real Sure database; `.gitignore` lacks the `data/` and `*.dump` rules the README promises |
| WS-10 | 1 of 4 | No `DELETE /accounts/:id`; Sure-data match; deferred test groups |
| WS-11 | 0 of 3 | Missing routes and Stimulus controllers (listed in item 1 above) and several unported Sure test files |
| WS-12 | 1 of 3 | `ws12` oracle tests are ignored and `ws12` is not wired into the `parity` CLI; no UI test of the toast |
| WS-13 | 0 of 3 | No test of a picker in a plain form; `utils/category_create` import may be broken; one Sure test not ported |
| WS-14 | 1 of 3 | No end-to-end two-balance test; Sure-pairs match needs data |
| WS-15 | 1 of 3 | Sure-data comparison; query-timing test is ignored and has thin margins (49.4 ms against 50) |
| WS-16 | 0 of 3 | No test that a locale change formats other pages; no reset-data feature; settings nav lacks Categories, Tags, Merchants |
| WS-20 | 1 of 3 | Sure-data comparison; about 16 Rust tests against about 115 in Sure |
| WS-21 | 1 of 3 | Sure-data and CSV comparison |
| WS-22 | 1 of 3 | `ws22` compares only the rollover chain; no HTTP test of copy-previous |
| WS-23 | 0 of 4 | Sure-data checks; 17 ignored empty stub tests for the Identifier and Cleaner that now exist |
| WS-24 | 1 of 3 | `ws24` not reachable from the CLI; `sync_prices` route is live instead of hidden |
| WS-25 | 0 of 3 | Sure-data comparison; no simulator parity |
| WS-31 | 4 of 8 | No `ws31` parity check; no IBKR cron entry registered; two Sure tests not fully ported; real account needed |

### Gaps closed since the verification pass

- Done in #12: `DELETE /accounts/:id`, the transactions routes and valuation edits.
- IBKR: the daily sync is in the cron list (`sync_ibkr_items`, 06:00 UTC), with tests.
- Settings: the profile page has "Reset account" (admin only, queued as `family_reset`, deletes the family's financial data and keeps its users). The settings navigation already links Categories, Tags and Merchants. Sure's "reset and preload sample data" is not ported (demo data).
- WS-13: `utils/category_create` resolves in the import map; a test now pins it.
- Parity: `ws12` was already wired; `ws24` is now selectable (`--check ws24`). `ws22` still checks only the rollover chain, and there is still no `ws31` check (it needs a Rails export of the two Flex fixtures).
- WS-23: the 17 stub tests are ported in `recurring_transaction_identifier_test.rs` and `cleaner_test.rs`, plus the name-based `matching_transactions` test.
- WS-20: 12 more `pages_controller_test` ports (hidden sections, section hide and re-add, malformed layout, spending trend months and comparisons). About 90 of Sure's 101 still need porting where the feature exists.
- `.gitignore`: `rsure/data/` and `*.dump`.

### Gaps found that were not already listed

- `DELETE /accounts/:id` is missing (already item 2 above), with 11 destroy tests.
- WS-31: no daily cron entry for IBKR syncs, and no `ws31` parity check.
- Parity: `ws24` is not selectable in the CLI, `ws12` is not wired into the binary, and `ws22` checks only rollover.
- WS-23: 17 ignored stub tests should be ported now that the Identifier and Cleaner exist.
- WS-13: `utils/category_create` may not resolve in the importmap; the settings nav links to Categories, Tags and Merchants are missing (WS-16).
- WS-16: no reset-data feature, and no test that locale, currency or date-format changes reach other pages.
- WS-24: `POST /holdings/:id/sync_prices` is live; hide it until WS-30 lands.
- Housekeeping: WS-00 and WS-02 files still name baseline `6cc5d94`; the code uses `fcdf6bb7c`. `.gitignore` lacks `rsure/data/` and `*.dump`. `schema/README.md` has no per-column type list.

## What's left to do

### To finish v1 (before the switch-over)

1. **Close the WS-11 gaps** (transactions and valuations):
   - tags on the transaction form, and the `PATCH /transactions/:id/tags` route the tag picker already posts to
   - WS-13's category and merchant pickers on the form, instead of plain selects
   - the tag filter in the transactions search
   - `GET /transactions/filters` (lazy filter menu), `DELETE /transactions/clear_filter` and remembering filters between visits
   - `GET /transactions/merchant_filter`, `GET /transactions/name_suggestions`, `GET /transactions/bulk_update/new`
   - changing a valuation's date or amount, with the `confirm_create` and `confirm_update` preview screens
2. **Close the WS-10 gap:** `DELETE /accounts/:id`, with the confirmation dialog.
3. **WS-30 market data:** Frankfurter exchange rates, Yahoo Finance prices and ticker search, the daily job and re-sync, the Hosting settings section, and re-enabling `holdings#sync_prices`. Then port the investment statement tests that wait for it (listed in the WS-15 file).
4. ~~**Small follow-ups:**~~ done: the loan schedule parity check (`tools/parity/src/checks/ws25.rs`, with `ws25_export.rb`) and the investment statement's trade-history cost fallback.
5. **Finish the verification:** the code-and-tests pass is done (see below). What remains needs your data, the Rails app or a browser: run the full parity check on a fresh copy of your Sure database, and look at every page next to Sure at desktop and mobile widths.
6. **WS-90 packaging and switch-over:** static binary and container image, `compose.yml`, systemd unit, nightly backups with `backup now` and `restore`, a Caddy example, measured idle memory and page times, a week side by side with Sure, then the switch.

### After v1 (backlog, in the order of [BACKLOG.md](BACKLOG.md))

1. **Interactive Brokers ([WS-31](workstreams/WS-31-interactive-brokers.md)), planned**, after WS-30: it builds the shared provider plumbing first
2. One bank-sync provider for your banks, then account logos
3. CSV and QIF import
4. Rules
5. Splits and attachments
6. Data export and full backup export
7. Bulk "categorise" wizard
8. Insights feed
9. Goals and the "Plan" hub
10. Crypto accounts
11. Household members, sharing and personal budgets
12. Mobile app API (and push notifications)
13. 2FA and passkeys, SSO
14. Account statements
15. Imports from other apps
16. Password reset by email
17. Other brokers, crypto exchanges, wallets, AVM and paid price providers, only if you start using them

### Never

AI in any form, and the hosted-service extras listed above.
