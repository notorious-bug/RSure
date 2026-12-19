# RSure v3: platform, integrations and import/export

Plan only. Nothing here is built. v3 starts after v1 and can run in parallel with [v2](../v2/README.md) except where a dependency is shown.

Same rules as v1: Sure is the source of truth (see [README.md](../README.md)), no AI, Sure's schema unchanged, [CONVENTIONS.md](../CONVENTIONS.md) applies. Workstream files are written when a workstream is picked up.

## Scope of v3

| Area | In v3 |
|---|---|
| Platform | REST API (`api/v1/*`), API keys, OAuth, Flutter mobile app support, web push and mobile push notifications |
| Integrations | Provider plumbing, Interactive Brokers, one bank-sync provider, account logos, property valuation, paid price providers, providers settings page, provider merchants and duplicate merges |
| Import and export | CSV and QIF import, imports from Mint, Monarch, YNAB, Actual and Sure exports, full data export and archived exports |

Not in v3: AI and hosted-service features ([BACKLOG.md](../BACKLOG.md)), and the other brokers, crypto exchanges and on-chain wallets, which stay "only if you start using them".

## Decisions to confirm before starting

| Topic | Proposal | Why |
|---|---|---|
| API compatibility | Same paths, JSON shapes and auth as Sure's `api/v1`, checked against `docs/api/openapi.yaml` | Sure's Flutter app and any scripts keep working |
| OAuth | Port Doorkeeper's tables and flows (authorization code with PKCE, refresh tokens) as Sure uses them for the mobile app | The schema already has the tables |
| Which bank provider | Pick one from Sure's list when WS-63 starts (Enable Banking for EU banks, SimpleFIN or Plaid) | Each is large; one is enough to prove the plumbing |
| Push | Web push (VAPID) first, then mobile push through the provider Sure uses | See [push-notifications.md](../../../docs/hosting/push-notifications.md) |
| Network access | Every integration is off until its credentials are set, and each outbound call goes through one shared HTTP client with timeouts and a debug-log entry on failure | Matches `DebugLogEntry.capture` in [providers.md](../../../docs/llm-guides/providers.md) |
| Mobile app | RSure does not rebuild it. Done means Sure's `mobile/` app logs in and works against RSure's API. | |

## Workstreams

| ID | Workstream | Hard deps | Sure source (starting points) |
|---|---|---|---|
| WS-60 | API foundation: API keys, OAuth, auth middleware, rate limits, OpenAPI check | WS-16 | `oauth/*`, `settings/api_keys`, `api/v1/base_controller`, `docs/api/openapi.yaml` |
| WS-61 | API resources, part 1: accounts, transactions, categories, tags, merchants, balances, users, version | WS-60, WS-10, WS-11, WS-13 | `api/v1/*`, [transactions.md](../../../docs/api/transactions.md), [categories.md](../../../docs/api/categories.md) |
| WS-62 | API resources, part 2: everything else in `api/v1` that maps to ported features (budgets, recurring, holdings, trades, insights and others as v2 lands) | WS-61 | `api/v1/*`, [insights.md](../../../docs/api/insights.md) |
| WS-63 | Push notifications: web push, mobile push, subscriptions | WS-60 | `web_push_subscriptions`, `push_subscription` |
| WS-64 | Mobile app check: run `mobile/` against RSure and fix gaps; FinanceKit endpoint later | WS-61, WS-63 | `mobile/`, `api/v1/financekit` |
| WS-65 | CSV and QIF import: mapping and clean-up wizard | WS-11, WS-13 | `imports`, `import/*`, [imports.md](../../../docs/api/imports.md) |
| WS-66 | Imports from Mint, Monarch, YNAB, Actual and Sure exports | WS-65 | `*_import` models |
| WS-67 | Full data export and archived exports | WS-21 | `family_exports`, `archived_exports`, `Family::DataExporter` |
| WS-68 | Provider core, providers settings page, sync schedules | WS-10, WS-12, WS-30 | `settings/providers`, `sync_schedules`. Shared with [WS-31](../workstreams/WS-31-interactive-brokers.md) (already planned) |
| WS-69 | One bank-sync provider (chosen when started) | WS-68 | `app/models/provider`, that provider's items and accounts |
| WS-70 | Provider merchants, duplicate merges for provider entries | WS-69, WS-13 | `provider_merchant`, `pending_duplicate_merges` |
| WS-71 | Account logos | WS-10 | `Account::LogoFetcher`, `logo_options`, backfill jobs |
| WS-72 | Property valuation (Rentcast, Realie, Chimnie) | WS-10, WS-68 | `refresh_valuation`, `link_valuation` |
| WS-73 | Paid price providers (Alpha Vantage, Twelve Data, Tiingo, EODHD, MFAPI, MOEX, Tinkoff) | WS-30 | `app/models/provider` market-data providers |

WS-31 (Interactive Brokers) keeps its existing workstream file and counts as part of v3. It builds the shared plumbing that WS-68 formalises, so do WS-31 and WS-68 together or WS-31 first.

## Waves

```
Wave 5   WS-60 API foundation ─► WS-61 ─► WS-62
                              └► WS-63 Push ─► WS-64 Mobile check (after WS-61)
         WS-65 CSV/QIF ─► WS-66 Other-app imports      WS-67 Export
         WS-71 Logos      WS-73 Paid price providers
Wave 6   WS-31 IBKR + WS-68 Provider core ─► WS-69 Bank sync ─► WS-70 Merchants and merges
                                          └► WS-72 Property valuation
```

The three groups do not depend on each other, so they can run as three tracks. Suggested order if you want the most value first: import and export (WS-65, WS-67), then the API (WS-60 to WS-62), then bank sync (WS-31, WS-68, WS-69), then the rest.

## Risks

- **The API is wide.** About 45 controllers. Split by resource, and port Sure's `test/controllers/api/v1` tests first; they are the spec. Every endpoint needs Minitest-equivalent behaviour tests in Rust plus the OpenAPI document kept in step.
- **Imports write a lot of data.** Run them in a transaction with a dry-run summary, and compare counts with Sure on the same file.
- **Providers change under you.** Keep each one behind the WS-68 trait, record raw responses in the debug log, and test with recorded responses rather than live calls.
- **Secrets.** Provider credentials and API keys are encrypted columns in Sure; use the same encryption format so a Sure copy keeps working.
- **Upstream moves.** The standing rule in [UPSTREAM-SYNC.md](../UPSTREAM-SYNC.md) applies once a feature is ported.

## Done when (v3 as a whole)

- [ ] Each workstream's own "Done when" list is ticked.
- [ ] Sure's mobile app signs in and shows accounts and transactions from RSure (WS-64).
- [ ] A real CSV export from your bank imports with the same rows and categories as in Sure.
- [ ] One bank or broker syncs on schedule, and a failed sync leaves a debug-log entry.
- [ ] [FEATURES.md](../FEATURES.md) rows for these features move from 📋 to ✅.
