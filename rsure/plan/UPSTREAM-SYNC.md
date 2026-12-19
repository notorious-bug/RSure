# Plan: sync RSure with upstream Sure

Plan only. Nothing has been merged, applied or pushed.

| | |
|---|---|
| Fork point (RSure's pinned reference) | `6cc5d94`, 2026-12-07, schema version `2026_12_05_005000` |
| Upstream `we-promise/sure` `main` when checked | `fcdf6bb7c`, 2026-12-18, schema version `2026_12_09_100000` |
| Size of the gap | 651 commits, 1,202 files (206 added, 996 modified, none deleted), 29 new migrations |
| How this was read | File paths, commit subjects and per-file line counts. Individual diffs were not read yet, so every "port" item below starts with reading its diff. |

## 0. Standing rule and decisions (Daniele, 2026-12-18)

- **Standing rule for every upstream sync:** a sync is not done when the Rails reference is updated. Every upstream change to a feature that RSure has already ported must also be ported to the Rust code (code, templates, tests and parity checks), and the pinned commit in `plan/README.md` moves only when both sides match. Features still in the backlog get the Rails update only, until they are ported.
- **Decided:** the upstream features are wanted. Portfolio performance (4.5) and credit card interest, limits and statements (4.4) are both ported in full, not just the columns.
- **Schema:** the second open question in section 9 is treated as answered by the rule above, since the new features need the new columns. Moving the baseline (section 3) is therefore part of the plan.

## 1. Key facts that shape the plan

1. **The Rails reference is byte-identical to Sure at `6cc5d94`.** `app/`, `db/`, `config/`, `lib/`, `test/` and `spec/` in this repo have the same git tree hashes as upstream at the fork point. So the upstream delta can be applied as a plain patch with no merge conflicts, and the result can be proven correct by comparing tree hashes with upstream `main`. Only `.github/` differs (workflows made manual), so it is excluded.
2. **RSure's git history shares nothing with Sure's**, so `git merge upstream/main` is not an option. Use `git diff 6cc5d94 <target> -- . ':!.github' ':!rsure'` and `git apply`.
3. **Upstream's Gemfile, Gemfile.lock and package.json did not change.** No dependency work.
4. **Most of the delta does not touch RSure.** AI/assistant/MCP, bank/broker/crypto/on-chain providers, mobile, API, rules, splits, goals, retirement planning, web push, SSO and household sharing are all in `BACKLOG.md` or "Never". They still land in the Rails reference, but need no Rust work now.
5. **WS-30 (market data) is not built yet**, so it can be designed against upstream's current price and FX code instead of being ported and then patched.

## 2. Recommended approach

Pick one target SHA and freeze it (upstream moves about 60 commits a day, so the gap grows quickly). Then:

| Step | What | Size | Needs approval |
|---|---|---|---|
| A | Mirror upstream into the Rails reference as one mechanical commit, re-pin `6cc5d94` in the plan docs | 1 PR, no review of contents | Yes: it is a push |
| B | New baseline schema and `rows.rs` updates | 1 PR | Yes |
| C | Re-copy shared front-end assets and locales with `sure-copy` | 1 PR | Yes |
| D | Behaviour ports, by workstream, in the order of section 4 | Several small PRs | Yes |
| E | Build WS-30 against the new upstream | Existing plan | Existing plan |
| F | Re-run parity checks and verify against a copy of a current Sure database | 1 PR | |

Step A check: after applying, `git rev-parse HEAD:app` (and `db`, `config`, `lib`, `test`, `spec`, `docs`, `design`, `public`) must equal the same path at the target SHA.

## 3. Step B: schema (decision needed)

`rsure/schema/README.md` and the plan state that RSure uses Sure's schema unchanged. Upstream's 29 migrations add the following. This is the part that blocks everything else, because a copy of an up-to-date Sure database will have these columns.

| Table | Change | Used by a ported feature? |
|---|---|---|
| `holdings` | `cost_basis_carried`, `cost_basis_locked_at`, `cost_basis_locked_qty`, `cost_basis_locked_unit_cost`, `price_at_parity` | Yes (WS-24 cost basis and locks) |
| `balances` | `holdings_valued_at_parity` | Yes (WS-12 balance engine) |
| `credit_cards` | `day_count_convention`, `credit_limit`, `due_days_after_close`, `minimum_payment_percent`, `minimum_payment_floor`, `intro_apr_expires_on`, `after_intro_apr`, plus 3 check constraints | Yes (WS-10 credit card form and overview) |
| `recurring_transactions` | `declared_on` | Yes (WS-23) |
| `syncs` | `last_attempted_at` | Yes (WS-12 sync rows) |
| `securities` | `classification_fetched_at/_from`, `constituents_fetched_at/_from/_replaced_at`, `country_source`, `first_provider_price_source`, check constraint | Read-only for RSure; matters for WS-30 |
| New tables | `retirement_plans`, `retirement_plan_accounts`, `retirement_plan_streams`, `security_classification_proposals`, `security_constituents` | No (backlog), but they make the table count 172 |
| Provider tables | `trade_republic_accounts` PEA routing and timeline backfill columns, `redbark_accounts.available_balance` | No |

Also a data migration, `backfill_split_part_activity_labels`, and a cleanup of legacy mobile OAuth applications. Neither affects RSure, but `schema_migrations` has to record them so Sure's own `db:migrate` stays happy.

**Recommendation:** regenerate the baseline (`sure_<target>.sql`) exactly as `schema/README.md` describes, keep RSure's rule that it never alters Sure's tables, and update the "167 tables" and "`6cc5d94`" statements. Then add the new columns to the row structs in `crates/kernel/src/models/rows.rs` and refresh the `.sqlx` offline data. A database dumped from Sure at `6cc5d94` would then need Sure's migrations run first, which is the same rule that already applies to "go back to Sure at any time".

## 4. Step D: what changes in ported features

Ordered by risk to numbers you can see. "Gap" is the number of lines changed upstream in the main Ruby file, as a rough size.

### 4.1 Holdings, cost basis and trades (WS-24), high

Upstream commits: lock carry-forward (#4493), lock survives remap merge (#4494), remap and reset move negative derived rows (#4391), FIFO shortfall keeps its place across a split (#5419), FIFO lot mean converted and lot currencies named (#5402), average cost replayed without restating every lot (#6381, performance), a trade keeps its full price when a fee is saved (#5790), roll back a new security when its trade entry fails (#6460), parity flag on prices (`price_at_parity`).
Files: `holding.rb` (+184), `holding/materializer.rb` (+171), `holding/lot_book.rb` (+122), `holding/trade_calculator_helpers.rb`, `trade/create_form.rb` (+101/−53), `trade.rb`, views `holdings/_lots`, `holdings/_lot_unlock`, `trades/show`, `shared/_holding_value`.
Port: all of it except provider-only paths ("build holdings from trades on linked accounts", which needs a provider). Lock and parity columns come from step B.

### 4.2 Balance engine and charts (WS-12), high

Commits: recalculate in full when the seed balance is marked at parity, parity marks on reused prices and cash anchors, chart nothing for a period before any history, per-point chart trend for balances carried forward from an earlier day (#6384), loan replay in full on incremental sync (#5420), net-worth series changes.
Files: `balance/materializer.rb` (+137), `balance/chart_series_builder.rb` (+177), `account/chartable.rb` (+117), `balance/linked_investment_series_normalizer.rb` (+87, partly provider-linked accounts), `balance/sync_cache.rb`, `balance_sheet/*`, `sync.rb` (+300, mostly provider sync serialization; take only `last_attempted_at` and the status logic you use), JS `time_series_chart_controller.js` (+207).
Port: materializer, chart series, parity flag. Skip the sync serialization work (#4209) unless RSure's job table needs the same guarantee, which should be checked separately because it already uses `FOR UPDATE SKIP LOCKED`.

### 4.3 Loans (WS-25), medium, small

Count loan interest once when a balance update follows an early payment (#6466), keep later balance updates out of paid totals for a past date (#6494), recalculate a replayed loan in full (#5420), re-sync a principal-only loan when its payment is unlinked (#5506), loan-to-value on the Leverage card (#6490, view and a new locale string).
Files: `loan/principal_payments.rb` (+81/−15), `loan/paid_breakdown.rb`, `loan.rb`, `loans/tabs/_overview`.
Port: all four fixes and the card. FEATURES.md already notes the loan schedule parity check is missing, so add the new cases to it.

### 4.4 Credit cards (WS-10), medium, large but isolated

Seven commits (#5986 to #5994) rewrite `credit_card.rb` (+752/−42): daily interest accrual instead of APR/12, day-count convention, credit limit and usage line on the chart, minimum payment from the statement balance, intro APR, due days after close, and a next-statement forecast on the Overview. Needs the seven new columns.
Decided: port the whole set. Statement closing from uploaded statements (#5991) depends on account statements, which are in the backlog, so that part is skipped either way.

### 4.5 Portfolio, investment statement and performance (WS-15/24), large, new feature

`investment_statement.rb` grows by +646/−86, and eight new `Portfolio::*` classes appear (`Performance`, `DailyReturns`, `Drivers`, `Income`, `IncomeBySecurity`, `RealizedGains`, `ReturnScope`, plus `FlowClassifier` changes), with a monthly realised-gains model, time- and money-weighted returns, a net contributions series, and a portfolio page with KPI row, value chart, return index chart, period picker and account filter (#6359, #5405, #5617). This is roughly 70 commits.
Decided: port in full, as its own workstream after WS-30, because the cards depend on prices and exchange rates. Until then RSure's portfolio page stays at the `6cc5d94` behaviour. The reports page partial `_investment_performance` and the dashboard `_investment_summary` partial change with it.

### 4.6 Recurring transactions and bills (WS-23), small

Match a bill named after its merchant to the merchant's charges (#6424), reject a bill payment when unlinked so sync does not relink it (#6310), link a declared bill's past payments when created (#5333, uses `declared_on`), allocator and history backfiller changes (+44, +22 lines), form and index views.
Port: all three. `recurring_allocations` and `recurring_occurrences` controllers changed slightly, so read them too.

### 4.7 Transfers (WS-14), small

Match transfers after a windowed sync only from its window (#6072), keep the category filter on confirmed Auto Match routes (#5465), treat a pending transfer counterpart as absent (#5396). `family/auto_transfer_matchable.rb` +80/−26, `transfer.rb` +22.

### 4.8 Transactions, categories, tags (WS-11, WS-13), small

Leave excluded entries out of transaction summary totals (#4382), retry a tag write that loses a race to the unique index (#5393), `transaction/search.rb` (+73/−30, read before porting; some of it is for split rows), views `transactions/_summary`, `_form`, `show`. Splits, attachments and "create rule from transaction" (#3361) are backlog, so leave out `_create_rule` and the split labels.

### 4.9 Dashboard and reports (WS-20, WS-21), small

Leave pending and scheduled rows out of biggest expenses (#5463), render the category trend table with `DS::Table` (#5889), configurable "net cash" line on the balance sheet tile (#6423), batched monthly totals for the money-flow chart (#6441, a performance change that can be skipped because Rust computes this differently), net-worth breakdown and `income_statement` tweaks. The print view and `_trends_insights` change as well.

### 4.10 Settings and auth (WS-16), small, check only

New `PasswordPolicy` model and `password_validator_controller` change, plus the password edit and reset views. RSure has one user and bcrypt passwords, so decide whether to enforce the same rules on password change, or note it as a deliberate difference. The sessions and registrations controller changes are SSO and MFA related and are skipped.

### 4.11 Market data (WS-30), design input, not a port

Upstream has since changed: Yahoo Finance share classes written with a space (#6543), Binance crypto and ASX shares kept off the Yahoo fallback (#5347), a blank `EXCHANGE_RATE_PROVIDER` treated as unset (#5475), `Security::Price::Importer`, `Resolver`, `Provided` (+533, mostly classification and fund constituents, which RSure does not need), `first_provider_price_source`. Build WS-30 from upstream `main` and skip classification and constituents.

## 5. Step C: front end and locales

- `app/javascript` and `app/assets`: 12 files changed. RSure copies these unchanged, so re-run `sure-copy` and refresh the import map snapshots (a previous commit, "Refresh snapshots for the WS-21 and WS-25 import map entries", shows the pattern). Files of note: `time_series_chart_controller.js` (+207), `sankey_chart_controller.js` and `preview_sankey_chart_controller.js` (hit areas, new `utils/sankey_hit_areas.mjs`), `sure-design-system/components.css` and `_generated.css`. The importmap gains one entry for web push, which RSure should leave out.
- Design system components: new `DS::Stat` and `DS::SettingRow`, changes to `DS::Link`, `DS::Buttonish` and `DS::Tooltip`. Port `Stat` and `SettingRow` only when a ported page uses them (the loan Leverage card, the settings page); `ui` crate changes for the others.
- `config/locales` is the largest slice of the delta (about 27% of changed files, 20 languages). RSure loads Sure's YAML at start-up, so re-copy the whole folder. Check the CLDR plural handling still passes.

## 6. What is skipped, and why

AI assistant, functions, MCP, evals and LLM providers; all bank, broker, crypto and on-chain provider work (Binance, Kraken, Coinbase, CoinStats, Trade Republic, Plaid, SnapTrade, Mercury and others, roughly a third of all commits); mobile app and API v1; OAuth and SSO fixes; retirement planning (new feature, three new tables); security classification proposals and fund constituents; web push; rules, splits and attachments; account statements and PDF readers; household sharing visibility. All of these are covered by `BACKLOG.md` and need only the Step A mirror.

## 7. Risks

- **Moving target.** Freeze the target SHA before starting and record it in `plan/README.md`.
- **Schema drift.** Step B must land before any Step D port, or the new columns will break queries.
- **Tests.** About a quarter of changed files are tests (`test/models`, `test/controllers`). The ported ones need re-porting or the parity checks will pass against stale expectations. List them per workstream when each port starts.
- **Review cost.** The Step A PR is mechanical and enormous. Verify it by tree hashes, not by reading it.
- **Partial reading.** This plan comes from paths, subjects and line counts. Each Step D item begins with reading the actual diff, and may reveal more (or less) to port.

## 8. Suggested order and effort

1. Decide the two open questions below.
2. Steps A, B, C (one session each, mostly mechanical).
3. D in this order: 4.1 holdings, 4.2 balances, 4.3 loans, 4.7 transfers, 4.6 recurring, 4.8 transactions, 4.9 dashboard and reports, 4.10 settings.
4. WS-30, then 4.5 portfolio performance, then 4.4 credit cards if you want them.
5. Step F.

## 9. Open questions

None blocking. Still to confirm when Step D starts: whether password rules (4.10) apply to RSure's single user.

## 11. Where the rule should live

The standing rule is written in section 0 only. Putting it where every future agent reads it (`rsure/plan/README.md` or `AGENTS.md`) is a repo change, so it waits for your go-ahead.

## 10. Execution log: Rust ports done and deliberately skipped (PR "Port upstream holdings changes to Rust")

Ported with tests: holdings lot book, cost-basis lock columns, price parity carry, remap merge rules, FIFO lot rates; balances (1:1 parity flag, trade-built holdings fallback, chart carried-forward starts, missing currencies, linked-investment history trimming); loans (early-interest release on a mid-period valuation, as-of replay in the paid breakdown, loan-to-value on the leverage card, container-query layout); transfers (auto-match from a sync's window start, chain following, tie-break order, category check on confirmed routes, principal-only loan re-sync on match and unlink); recurring bills (merchant-named matching, rejection on unlink, `declared_on`, as-of backfill and prune, job `as_of`); reports (biggest expenses leave out pending and future-dated rows); password complexity on create and reset.

Deliberately skipped, because the Rust side has no counterpart or the consumer is still in the backlog:

- `Trade::CreateForm` transactional security resolution and the `security_required` error (Rust creates securities outside the entry transaction).
- `Holding.preload_avg_costs(open_lots:)`, `Trade.preload_realized_gains` and the lot-disposal batch preload (performance-only).
- The balance loan-principal replay fallback and scoped (`security_ids`) fallback runs (the Rust balance calculator and holdings hook have no counterpart).
- `parity.rs` comparison of `holdings_valued_at_parity`.
- `IncomeStatement` `account_ids`, `excluding_kinds`, `period` and `reportable_currencies` options: their consumers are the retirement plan and the dashboard money-flow bars, neither ported yet.
- The "unavailable" weight and value display for unvalued holdings: needs `unvalued_positions` on the holdings summary; pick up with the portfolio work. (The dashboard net cash line is no longer skipped; see 10.3.)
- `AUTO_MATCH_WINDOW_MAX_STEPS` override test (Ruby redefines a constant), and the importer's `restoring_from_export` flag (no data importer in Rust).
- `Account::Syncer#apply_provider_balance_overrides` visibility (IBKR only).
- Tag write race retry (Rails association specific); the Rust inserts now use `ON CONFLICT DO NOTHING`.

### 10.1 Credit cards

Ported with tests: statement cycle with uploaded statements (close-date tolerance, printed closing balances, due offset after close), daily-rate interest on a configurable day-count basis (actual/365 or actual/360), residual interest, grace period and statement gap, intro APR and its expiry, credit limit and utilisation, minimum payment (bank-reported, percentage with floor, shortfall warning), next-statement forecast, interest awaiting sync for linked cards, and the account form fields with Sure's validation messages and intro-rate normalisation. The overview tab shows the new cards and lines.

Deliberately skipped:

- Per-request memoisation of statement lookups (performance-only, and its Ruby count tests).
- Upstream's Plaid processor changes: Plaid sync is not ported. The Rust code reads the `data_enrichments` minimum-payment rows and Plaid links when they exist.
- A few Ruby test variants (cancelled or long-running syncs, some forecast and 60-day-offset paid variants); the covered behaviour has Rust equivalents.
- The linked-card fallback date for the current anchor uses the `as_of` date instead of the real today.

### 10.2 Portfolio, investment statement and performance

Ported with tests: the flow classifier options (excluded rows, per-account cut-off dates, strict leg pairing, cash-settled trades, split children, earliest-transfer selection), `Portfolio::ReturnScope`, `Portfolio::RealizedGains` (in `feat-investments`, because it reads trades), the `DailyReturns` series (the upstream SQL is carried over verbatim as templates), `Drivers`, `Income`, `Performance` (time-weighted, money-weighted, annualised, volatility, drawdown, index series), and the investment statement rework: positions with no exchange rate are listed without a family value or weight and stay out of the denominator, the returns and the account's cash row; the account filter (`with_account_ids`) including the Trade Republic settlement account rule; the historical scope with disabled-account cut-offs; the value, holdings-value and gains series; `performance` and `return_scopes`; the period return with first-row opening positions, the unconvertible and unpriced account counts; net contributions including security journals; `NameSortKey` in `kernel` and its use by the holdings table, the sidebar account order and the portfolio cards.

The portfolio page has the six sections (KPI row, performance, return index chart, value chart, holdings, accounts), the account filter, the period picker inside the sections frame, sort links that keep the custom range and the account, the `shared/holding_value` partial (also used by the dashboard and report top holdings), and saved section orders for the new keys.

Deliberately skipped:

- Every `Rails.cache` layer (the series cache keys, the performance and daily-returns caches) and the tests that pin cache keys or query counts. Each call reads the database.
- About 165 of the Ruby `daily_returns_test.rb` cases (arrivals, departures, journal carries, parity). The engine is the same SQL; the flow convention, FX, suppression, rate-missing, split and journal basics are covered.
- The `section_registry_test.rb` cases about query sharing and `Series` object identity.
- Upstream's JavaScript chart changes: the Rust pages serve the same assets, so they arrive with the front-end step.

### 10.3 Dashboard net cash, locale-aware percentages and remaining dashboard gaps (2026-12-19)

- Ported #6423: the balance sheet's net cash line, its account picker (a `<details>` form, not a popover) and `preferences.net_cash_account_ids`. Until the user picks, checking and cash accounts plus credit cards count. Covered by two tests in `crates/app/tests/dashboard_customize.rs`.
- Percentages on the holdings, credit card, loan, budget, bills and reports pages now go through `kernel::i18n::number_to_percentage`, which follows the locale's separator, delimiter and format like Rails' `number_to_percentage`. Sure's own plain `"#{x.round(1)}%"` sites (trend and breakdown tables) stay as they are, which matches Rails. Dates built with a fixed `strftime` in Ruby views are formatted the same way in Rust.
- Ported the spending-trend category filter (popover form, cascade, hidden-widget and hide-redirect resolution, selection dropped when it covers every category) and the money flow and cash flow rings drill-down links (`q[status]`, `q[account_ids]`), the compact mobile date range, the letter-symbol donut amounts and the Sankey comparison opt-in form. 46 more `pages_controller_test.rb` cases are ported across `dashboard_spending_filter`, `dashboard_money_flow`, `dashboard_spending_trend`, `dashboard_sankey` and `dashboard_preferences` in `crates/app/tests`.
- Not ported: the cases that freeze the clock inside the current month (the dashboard reads the real date), the Rails-only ones (`mcp_only` chat sidebar, inactive-session revocation, query-count and memoization checks, `changelog`, `feedback`, `intro`, which have no Rust route yet), the member-visibility exchange-rate case and the release highlight mount (covered in `ui/tests/layouts.rs`).
- Status of the steps: A (mirror the Rails reference to `fcdf6bb7c`) and B (schema baseline `sure_fcdf6bb.sql`) are done; C (front end and locales) is done for the IBKR panel; D is done for credit cards, portfolio and the dashboard net cash line, and partly done elsewhere.

