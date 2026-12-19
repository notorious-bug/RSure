# RSure: Rust rewrite plan

A single-user rewrite of the parts of [Sure](https://github.com/we-promise/sure) you use, for a home server: one Rust binary on top of the PostgreSQL database Sure already uses.
Same UI and design as Sure. **No AI anywhere.** Bank and market-data integrations come later.

Source of truth for behaviour: the Ruby app at the root of this repository, which is Sure `main` at commit `6cc5d94` (2026-12-07). The Rails reference at the repository root has since been mirrored to Sure `fcdf6bb7c` (2026-12-18). The Rust code still matches `6cc5d94` until the ports in [UPSTREAM-SYNC.md](UPSTREAM-SYNC.md) land; the pin above moves only when both sides match. Every workstream file lists the exact Sure files and tests it ports. Those paths are relative to the repository root.

## Read in this order

1. This file: scope, decisions, waves.
2. [CONVENTIONS.md](CONVENTIONS.md): repo layout, who owns what, kernel contracts, porting rules, definition of done.
3. Your workstream file in [workstreams/](workstreams/).
4. [BACKLOG.md](BACKLOG.md): what is deliberately left out, so you don't port it by accident.
5. [FEATURES.md](FEATURES.md): every Sure feature mapped to its workstream and status, and what is left.

## Scope of v1

| Area | In v1 |
|---|---|
| Accounts | Bank (depository), credit card, investment, property, vehicle, loan, other asset, other liability |
| Ledger | Transactions, valuations (balance updates), trades, transfers, categories, tags, merchants (manual) |
| Engine | Daily balances, holdings and cost basis, net worth, multi-currency conversion from stored rates |
| Planning | Budgets, recurring transactions and bills (including the bill calendar and paycheck view) |
| Insight | Dashboard, reports page |
| Data entry | Manual only, one user, one household |
| Migration | Start from a copy of your Sure database (dump and restore) so you can switch over and verify the numbers; go back to Sure at any time |

Everything else is planned in [v2](v2/README.md) (accounts, security, planning, rules) and [v3](v3/README.md) (platform, integrations, import/export). The full list (CSV import, rules, splits, attachments, goals, crypto, household members, mobile API, 2FA, SSO, AI, integrations) is in [BACKLOG.md](BACKLOG.md).

## Fixed decisions

Change a decision here first, then tell every running agent.

| Topic | Decision | Why |
|---|---|---|
| Language | Rust stable, tokio runtime | — |
| Web | axum + tower-http | Small, async, widely used |
| Templates | askama, one template folder per feature crate | Compile-time checked, so agents catch template errors at build time |
| Front end | Sure's Tailwind CSS, Stimulus controllers, Turbo and D3 code copied unchanged, served through an import map | The UI stays identical and the JS needs no porting |
| CSS build | Tailwind standalone CLI at build time | No Node at runtime |
| Database | PostgreSQL 18, as in Sure's `compose.example.yml`, via sqlx with compile-time checked queries (`.sqlx` offline data committed) | Sure's SQL, exact decimals and advisory locks carry over unchanged |
| Schema | Sure's schema at `fcdf6bb7c` (baseline `sure_fcdf6bb.sql`), all 172 tables, unchanged. RSure only adds `rsure_*` tables and indexes; it never alters or drops Sure's. | A copy of your Sure database works as is, parity checks compare like with like, and you can point Sure back at the database |
| Money | Sure's `NUMERIC` columns read as `rust_decimal::Decimal`, never `f64` | Exact, with Sure's rounding. See CONVENTIONS.md. |
| IDs | Sure's `uuid` columns as `uuid::Uuid` | Rows keep Sure's ids, so they stay comparable during parity checks |
| Background work | An `rsure_jobs` table claimed with `FOR UPDATE SKIP LOCKED`, tokio workers and a cron list in code | Replaces Sidekiq and Redis |
| Live updates | Turbo Streams over Server-Sent Events | Replaces ActionCable and Redis |
| Translations | Sure's YAML locale files, loaded at startup | Reuses every existing translation |
| Login | One user: password plus database sessions. Passwords stay bcrypt, like Sure's. | The same password works in RSure and Sure. No email, SSO or 2FA in v1. |
| Encrypted columns | `users.email`, `unconfirmed_email`, `first_name`, `last_name` and `sessions.user_agent` use Rails' ActiveRecord encryption format, with Sure's keys: the `ACTIVE_RECORD_ENCRYPTION_*` values, or keys derived from Sure's `SECRET_KEY_BASE` as Sure derives them. Email stays deterministic, so login can look it up. | Self-hosted Sure encrypts these columns by default, so this keeps a copy of a Sure database readable in RSure and in Sure. |
| Runtime services | The binary and PostgreSQL | No Redis, Sidekiq or Node |

**Why PostgreSQL rather than SQLite:** the SQL behind the riskiest workstreams (balances, cost basis, bill matching) ports almost verbatim, money stays exact without a custom encoding, and moving your data is a dump and restore. The cost is a second service: Postgres idles at about 50–100 MB, so RSure plus Postgres should idle at about 80–160 MB, against roughly 1 GB for Sure's web and worker processes.

## Waves and dependencies

```
Wave 0   WS-00 Kernel & schema ──────────┬───────────────┐
         WS-01 Design system & layout ───┤               │
                                         ▼               ▼
Wave 1   WS-02 Sure copy & parity   WS-10 Accounts   WS-11 Transactions & valuations
         WS-12 Balance engine         WS-13 Categories, tags, merchants
         WS-14 Transfers              WS-15 Analytics queries     WS-16 Settings & onboarding
                                         │
Wave 2   WS-20 Dashboard ◄── 12, 15      WS-21 Reports ◄── 12, 15
         WS-22 Budgets ◄── 13, 15        WS-23 Recurring & bills ◄── 11, 12
         WS-24 Investments ◄── 10, 11, 12  WS-25 Loans ◄── 10, 12
                                         │
Wave 3   WS-30 Market data (FX + prices)   WS-90 Release & cut-over
                                           WS-91 Distroless image ◄── 90
                                         │
Post-v1  WS-31 Interactive Brokers ◄── 10, 12, 24, 30   (Wave 4, planned only)
```

- **Wave 0** has 2 agents in parallel. Everything else waits for it, because it fixes the schema, the crate layout and the shared UI.
- **Wave 1** has 8 agents in parallel. They need only Wave 0.
- **Wave 2** has 6 workstreams (7 agents, because WS-23 splits in two). Each starts as soon as its hard dependencies are merged.
- **Hard dependency** means the workstream calls that workstream's code.
- **Data dependencies** don't block anything. Every agent loads Sure's own test fixtures into a test database, so the dashboard can render balances before the balance engine that computes them exists.

## Workstreams

Current status of each one is in [FEATURES.md](FEATURES.md).

| ID | Workstream | Wave | Hard deps | Ruby/ERB to port | Tests to port |
|---|---|---|---|---|---|
| [WS-00](workstreams/WS-00-kernel.md) | Kernel, schema, auth, jobs, events | 0 | — | ~10.8k lines | ~7.1k lines |
| [WS-01](workstreams/WS-01-design-system.md) | Design system, layout, assets, i18n plumbing | 0 | — | ~6.5k lines (+2.1 MB JS/CSS copied) | ~18.1k lines |
| [WS-02](workstreams/WS-02-sure-import-parity.md) | Copy from Sure + parity checker | 1 | 00 | new code | — |
| [WS-10](workstreams/WS-10-accounts.md) | Accounts and simple account types | 1 | 00, 01 | ~7.9k | ~10.6k |
| [WS-11](workstreams/WS-11-transactions.md) | Transactions, valuations, activity feed | 1 | 00, 01 | ~8.7k | ~9.7k |
| [WS-12](workstreams/WS-12-balance-engine.md) | Balance engine and account sync | 1 | 00 | ~2.7k | ~7.0k |
| [WS-13](workstreams/WS-13-taxonomy.md) | Categories, tags, merchants | 1 | 00, 01 | ~3.0k | ~1.7k |
| [WS-14](workstreams/WS-14-transfers.md) | Transfers and transfer matching | 1 | 00, 01 | ~3.4k | ~5.5k |
| [WS-15](workstreams/WS-15-analytics.md) | Income statement, cash flow, investment statement queries | 1 | 00 | ~4.2k | ~8.0k |
| [WS-16](workstreams/WS-16-settings.md) | Settings, preferences, onboarding | 1 | 00, 01 | ~3.2k | ~2.9k |
| [WS-20](workstreams/WS-20-dashboard.md) | Dashboard | 2 | 12, 15 | ~3.0k (+107 KB charts JS) | ~2.2k |
| [WS-21](workstreams/WS-21-reports.md) | Reports page | 2 | 12, 15 | ~3.9k | ~3.0k |
| [WS-22](workstreams/WS-22-budgets.md) | Budgets | 2 | 13, 15 | ~3.2k | ~3.3k |
| [WS-23](workstreams/WS-23-recurring-bills.md) | Recurring transactions and bills (split into 2 agents) | 2 | 11, 12 | ~12.3k | ~18.1k |
| [WS-24](workstreams/WS-24-investments.md) | Investments: trades, holdings, cost basis, portfolio | 2 | 10, 11, 12 | ~7.1k | ~11.8k |
| [WS-25](workstreams/WS-25-loans.md) | Loans: amortization, payoff, simulator | 2 | 10, 12 | ~3.6k | ~7.4k |
| [WS-30](workstreams/WS-30-market-data.md) | Market data: exchange rates and security prices | 3 | 12, 24 | ~3.2k | ~2.9k |
| [WS-90](workstreams/WS-90-release-cutover.md) | Packaging, backups, full parity run, switch-over | 3 | all | new code | — |
| [WS-91](workstreams/WS-91-distroless-image.md) | Distroless container image as a build option | 3 | 90 | new code | — |
| [WS-31](workstreams/WS-31-interactive-brokers.md) | Interactive Brokers (Flex Query sync), post-v1, planned only | 4 | 10, 12, 24, 30 | ~3.0k (+ shared provider plumbing) | ~3.0k |

"Lines" are estimates from file sizes (Sure averages about 42 bytes per line). About a third of them are comments and blank lines.

**Total for v1** (everything except WS-30):

- about 83k lines of Ruby/ERB to port
- about 116k lines of Sure tests to use as the behaviour oracle
- about 2.4 MB of JS, CSS and assets copied unchanged

WS-30 adds about 3k lines.

**Left out:** about 36k lines of AI code, 113k lines of other integrations and 46k lines of deferred features (see BACKLOG.md).

## Estimate

- **With 6–8 agents in parallel:** about 2.5–3.5 months calendar time. The pace is set by how fast you review and check parity, not by how fast agents type.
  - Wave 0: 1.5–2.5 weeks (the schema is Sure's, so there is nothing to translate)
  - Wave 1: 3–4 weeks
  - Wave 2: 3–4.5 weeks
  - Wave 3: 1.5–2.5 weeks
- **One agent at a time:** about 5–8 months.
- **The biggest correctness risks:**
  - WS-12 (balances)
  - WS-24 (cost basis)
  - WS-23 (bill matching, the largest workstream)

  Start their test ports early, and run the parity checker (WS-02) on your real data after every merge.

## How an agent picks up a workstream

1. Check that its hard dependencies are merged. Wave 2 agents may start on routes and templates earlier, using fixtures, but must not merge before their dependencies.
2. Create branch `ws/<id>-<slug>` and open a draft PR named `WS-<id>: <name>`. The open PRs are the status board.
3. Read every Sure file under "Port" in your workstream file before writing code. Read the tests under "Tests to port" first: they are the spec.
4. Port the tests first, then the code. Keep Sure's test names so they map one to one.
5. Touch only the paths your workstream owns (see CONVENTIONS.md). Need something from the kernel or another workstream? Open a small separate PR or write it in your PR description. Never edit another workstream's crate.
6. Finish against the "Done when" list in your workstream file and the general definition of done in CONVENTIONS.md.
