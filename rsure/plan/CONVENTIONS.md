# Conventions for every workstream

These rules exist so that 8 agents can work at the same time without editing the same files.

## Repository layout and ownership

The Ruby reference app (Sure) stays at the repository root. The Rust workspace lives in `rsure/`; every path below is relative to `rsure/`. Sure paths in the workstream files are relative to the repository root.

```
rsure/
  Cargo.toml                     workspace                                   WS-00
  crates/
    app/                         main binary; mounts every feature router    WS-00 (pre-wired, nobody else edits)
    kernel/                      db, models, money, period, auth, jobs,      WS-00
                                 events, fx, i18n, test fixtures
    ui/                          layouts, design-system templates, form      WS-01
                                 macros, icons, shared filters
    feat-accounts/               WS-10
    feat-entries/                WS-11  (transactions, valuations, activity feed)
    engine-balances/             WS-12
    feat-taxonomy/               WS-13  (categories, tags, merchants)
    feat-transfers/              WS-14
    feat-rules/                  WS-48  (rules, rule groups, rule runs)
    analytics/                   WS-15  (no UI)
    feat-settings/               WS-16
    feat-dashboard/              WS-20
    feat-reports/                WS-21
    feat-budgets/                WS-22
    feat-recurring/              WS-23
    feat-investments/            WS-24
    feat-loans/                  WS-25
    market-data/                 WS-30
    provider-core/               WS-31  (shared provider plumbing: links, import adapter, sync stats)
    feat-ibkr/                   WS-31  (Interactive Brokers Flex sync)
  tools/
    sure-copy/                   WS-02
    parity/                      WS-02 (every workstream adds its own check module under parity/src/checks/<ws>.rs)
  schema/                        WS-00: sure_6cc5d94.sql (Sure's schema, loaded into an empty database) and README.md
  migrations/                    RSure's own migrations, named <timestamp>_ws<id>_<what>.sql (see "Database rules")
  static/
    css/                         WS-01 (Sure's app/assets/tailwind, unchanged)
    vendor/                      WS-01 (Turbo, Stimulus, D3, floating-ui, hotkey, pickr, combobox)
    js/controllers/shared/       WS-01
    js/controllers/<feature>/    the owning workstream
    js/utils/                    WS-01 (shared); feature-only utils go in js/controllers/<feature>/utils/
  locales/
    shared/                      WS-01
    <feature>/                   the owning workstream (copied from Sure's config/locales/views/<controller>/)
  tests/fixtures/sure/           WS-00 (Sure's test/fixtures, in-scope tables only)
```

**Ownership rule:** you may change only:
- your crate
- your `static/js/controllers/<feature>/` and `locales/<feature>/` folders
- migrations named with your workstream id
- your module in `tools/parity/src/checks/`

WS-00 creates every crate as an empty stub in Wave 0, already mounted in `app`, so no later workstream needs to edit `app` or `Cargo.toml`.

**Kernel changes after Wave 0:**
- Additive changes only, such as a new function or a new field with a default.
- Each one goes in a small separate PR labelled `kernel`.
- Never change an existing kernel signature in a feature PR.

## Feature crate interface

Every feature crate exposes the same three functions. `app` calls them in a fixed order.

```rust
pub fn routes() -> axum::Router<kernel::AppState>;          // all routes of the feature
pub fn register_jobs(r: &mut kernel::jobs::Registry) {}      // job handlers and cron entries, if any
pub fn register_hooks(h: &mut kernel::hooks::Hooks) {}       // optional: react to kernel events (e.g. entry changed)
```

**Allowed crate dependencies.** These keep the graph acyclic: arrows point at what a crate may depend on.

```
app ─► every crate
feat-* ─► kernel, ui, analytics, engine-balances (read API only)
feat-accounts ─► feat-transfers (release transfer legs when deleting an account)
feat-entries ─► feat-transfers (transfer match partial, transfer hint candidates, destroying a deleted leg's transfer)
feat-investments ─► feat-entries (activity feed rows), feat-accounts (account page shell, shared account form), feat-transfers (a deposit or withdrawal trade creates its transfer), market-data (holdings#sync_prices, the securities combobox search, the trade form's resolver); dev only: engine-balances
feat-reports ─► feat-investments (cost basis and holding gains)
feat-loans ─► feat-accounts (account page shell), engine-balances (read API: balance series, facts); dev-only: feat-transfers, feat-entries
feat-budgets ─► feat-recurring (open bills due for a line's reserved bills), feat-taxonomy (category display names)
feat-rules ─► feat-taxonomy (category, tag and merchant lookups), feat-transfers (set transfer or payment action)
feat-recurring ─► feat-entries (transaction row partials), feat-taxonomy (category badge); dev only: feat-transfers (confirming and unlinking transfers in tests)
parity (tool) ─► feat-recurring (ws23 check: Schedule, Matcher::explain, Identifier), feat-investments (ws24 check: the forward calculator), feat-budgets (ws22 check: the rollover calculator)
feat-ibkr ─► provider-core, market-data (HTTP client, securities), feat-accounts (account creation), feat-investments (securities, holdings)
provider-core ─► feat-investments (cost basis reconciler, securities), feat-transfers (a matched leg's kind)
market-data ─► kernel, ui (never a feat-* crate: feat-investments and the provider crates depend on it)
analytics, engine-balances ─► kernel
ui ─► kernel
```

If you need another feature's partial (for example, a transaction row on the bills page), depend on its crate's public template module, which the owner marks `pub`. Ask the owner in their PR; don't copy the partial.

## Kernel contracts (WS-00 delivers these in Wave 0)

Stubs are fine at first, but every signature below must exist before Wave 1 starts.

| Contract | What it does | Sure equivalent |
|---|---|---|
| `kernel::models::*` | Row structs and basic finders (`find`, `for_family`) for all in-scope tables | ActiveRecord models' columns and associations |
| `kernel::money::{Money, Currency}` | Amount + currency, arithmetic, formatting per currency | `lib/money/*`, `config/currencies.yml`, `Monetizable` |
| `kernel::period::Period` | Date range presets and parsing from request params | `Period`, `Periodable` |
| `kernel::auth::{CurrentUser, require_login}` | Session cookie → user + family; CSRF token; flash messages | `Authentication`, `Current` |
| `kernel::fx::rate(from, to, date)` / `convert` | Reads `exchange_rates` with Sure's fallback rules (no fetching) | `ExchangeRate.find_or_fetch_rate` minus the fetch |
| `kernel::sync::request(account_id, window_start)` | Records a sync and enqueues `sync_account`. **Every entry mutation must call this.** WS-12 registers the handler. | `entry.sync_account_later`, `Syncable` |
| `kernel::hooks` | In-process events: `EntryChanged`, `AccountSynced`, `FamilySynced` | ActiveRecord callbacks, `SyncCompleteEvent` |
| `kernel::events::publish(stream, turbo_stream_html)` and `GET /streams/:signed` | Turbo Streams over SSE | `broadcast_*`, `turbo_stream_from` |
| `kernel::jobs::{Registry, enqueue, cron}` | Durable jobs table, retries with backoff, uniqueness key, cron entries | Sidekiq, sidekiq-cron, sidekiq-unique-jobs |
| `kernel::i18n::{t, l}` | Translations with `%{var}` interpolation and pluralisation; dates and numbers per locale | Rails I18n + rails-i18n |
| `kernel::db::{Db, advisory_xact_lock}` | Connection pool and transactions; transaction-scoped advisory locks with Sure's namespaces and keys | ActiveRecord connection, `pg_advisory_xact_lock` calls |
| `kernel::periodable::RequestPeriod` | Extractor: `start_date`/`end_date`/`period` query params → `Period`; saves a valid `period` as the user's default | `Periodable` |
| `kernel::localize` middleware, `RequestLocale`, `RequestTimeZone` | Picks locale (param, user, family, Accept-Language) and time zone; runs the request in `i18n::scope`. Feature routes are wrapped in it | `Localize` |
| `kernel::auth::csrf::PageCsrf` | CSRF token for any page with a form, including login and registration before a session exists. Return its cookie jar with the response | `protect_from_forgery`, login CSRF |
| `kernel::pwa::routes()` | `/manifest.json`, `/service-worker.js`, icons, `offline.html`, `robots.txt` (mounted by `kernel::routes()`) | `PwaController`, `public/` |
| `kernel::feature_flags`, `kernel::policy`, `kernel::uuid_format` | Feature guard (403), family/user policies, UUID validation; Rails env and app mode are passed in as arguments | `FeatureFlags`, Pundit policies, `UuidFormat` |
| `SURE_DEV_AUTOLOGIN` | Signs in the first user; config refuses it unless the bind address is loopback | dev autologin |
| `kernel::test_support::fixtures(&pool)` | Loads `tests/fixtures/sure/*.yml` into the test's fresh database with Rails fixture semantics | Rails fixtures |

## Porting rules

**Port behaviour, not Rails structure.**
- ActiveRecord callbacks become explicit calls inside one service function per action, such as `create_transaction(...)`, which writes rows, calls `sync::request` and publishes events.
- Concerns become traits or plain modules.
- `Current.family` / `Current.user` become the `CurrentUser` extractor.
- Single user: drop `accessible_by(user)`, account sharing and role checks. Keep `family_id` on every row and every query.

**Keep these identical to Sure:**
- URLs, HTTP methods, form field names and query parameter names. Routes are listed in each workstream file.
- DOM structure, element ids, CSS classes and every `data-controller`, `data-action` and `data-*-target` attribute, so the copied Stimulus controllers and Tailwind CSS work unchanged.
- Turbo frame ids and Turbo Stream targets.
- Translation keys. Expand Rails' relative keys (`t(".title")` in `transactions/index`) to full keys (`transactions.index.title`).

**ERB → askama:**
- A ViewComponent becomes an askama template plus a struct in `ui` (shared) or your crate (feature-only).
- Rails helpers (`number_to_currency`, `l(date)`, `icon`, `link_to`, `button_to`, `turbo_frame_tag`, `form_with` with `StyledFormBuilder`) become askama filters and macros provided by `ui`. If a helper you need is missing, ask WS-01 rather than writing your own.
- Partials become askama `{% include %}` or macros. Keep Sure's partial names in the file names so reviewers can map them.

**SQL from Sure.** RSure runs on the same PostgreSQL schema, so Sure's SQL carries over.
- Copy raw SQL (`find_by_sql`, SQL heredocs in calculators and statements, `Arel.sql` fragments) as it is into `sqlx::query!` / `query_as!`, changing only bind parameters (`?` and `:name` → `$1`, `$2`, …).
- Rewrite ActiveRecord scopes and query chains as explicit SQL. When a chain is hard to read, print its SQL with `.to_sql` in the reference app's `bin/rails console` and start from that.
- Port Sure's advisory locks (`pg_advisory_xact_lock`, `pg_try_advisory_xact_lock`) with the same namespaces and keys, through `kernel::db::advisory_xact_lock`. Budget rollover (WS-22), transfer auto-matching (WS-14) and recurring allocation (WS-23) depend on them.
- Never compute "today" in SQL (`NOW()`, `CURRENT_DATE`): the server's time zone isn't the family's. Pass it in from `kernel::period`.

**Database rules.**
- Sure's tables and columns are read-only as a structure: no `ALTER`, `DROP` or `RENAME` on them. That keeps a copy of a Sure database usable, and keeps the way back to Sure open.
- New tables are named `rsure_<what>`. New indexes on Sure's tables are allowed and named `rsure_<table>_<columns>_idx`.
- Write rows Sure can read: the same enum strings, sign conventions (`entries.amount` is positive for outflows), `created_at`/`updated_at`, and every NOT NULL column Sure fills, even ones RSure doesn't use.
- Never write to generated columns (`accounts.classification`, the `balances` start and end columns).

**Money and precision.**
- Columns keep Sure's types: `decimal(19,4)` money amounts, `decimal(34,18)` quantities, `decimal(19,10)` prices, unbounded `numeric` exchange rates. Read and write them as `rust_decimal::Decimal`; never `f64`.
- Sums and FX conversions can stay in SQL where Sure does them there; `NUMERIC` arithmetic is exact.
- **Rounding:** Ruby's `BigDecimal#round` and Postgres `ROUND(numeric)` round halves away from zero, but `rust_decimal`'s `round_dp` rounds halves to even. Round with `kernel::money::round`, which uses `RoundingStrategy::MidpointAwayFromZero`.
- `kernel::money::Money` has no `number - Money` (or other `number op Money` whose Ruby form goes through Sure's operand-swapping `coerce`): Sure computes `100 - Money(30)` as −70. Write the operation the right way round.
- `Money::new` panics on an unknown currency, like Sure's `UnknownCurrencyError`. Use it for currencies read from the database; use `Money::try_new` for anything a user typed. The app turns a handler panic into a 500 page.
- `rust_decimal` holds at most 28 significant digits, while a `decimal(34,18)` value can hold up to 34. Real quantities fit; WS-02 checks your data, and a decode error is the sign of a value that doesn't.
- WS-00 lists the Rust type of every in-scope column in `schema/README.md`.

**Time.** "Today" and month boundaries depend on `families.timezone` and `families.month_start_day`. Always get them from `kernel::period`, never from the system clock.

## Testing

- **Port the tests listed in your workstream file.** Use the same fixtures and expected values. Name each Rust test after the Sure test (`test "forward calculator handles opening anchor"` → `fn forward_calculator_handles_opening_anchor`).
- **Fixtures:** every test gets its own fresh database with Sure's schema and RSure's migrations (`kernel::test_support`, built on `#[sqlx::test]`), and `kernel::test_support::fixtures(&pool)` loads Sure's fixtures into it. Tests need a PostgreSQL 18 server reachable through `DATABASE_URL`, with permission to create databases. The loader reproduces Rails semantics:
  - label → UUID with `ActiveRecord::FixtureSet.identify(label, :uuid)`
  - label references and polymorphic `*_type` columns
  - the date expressions used in the fixtures (`<%= 3.days.ago.to_date %>`, `Date.current.beginning_of_month`, …)
- **Page tests:**
  - render the handler against fixtures
  - assert the important DOM (ids, data attributes, amounts)
  - keep an HTML snapshot (`insta`) to catch regressions
- **System tests in Sure (Capybara):** port them as browser tests only for flows that depend on JavaScript (forms with Stimulus behaviour). Use the built-in browser or Playwright; keep them few.
- **Parity:** add a check module in `tools/parity/src/checks/<ws>.rs`. It compares your feature's numbers between Sure's database and RSure's copy of it (see WS-02).
- **CI gate:**
  - `cargo fmt --check`
  - `cargo clippy -- -D warnings`
  - `cargo test` against a PostgreSQL 18 service container
  - `cargo sqlx prepare --check`
  - Tailwind build

## Definition of done (every workstream)

- [ ] Every route in the workstream file works with the same URL, method and params as Sure.
- [ ] Every page matches Sure side by side at desktop and mobile widths, on the same copy of your data.
- [ ] Your migrations follow the database rules: nothing altered, dropped or renamed in Sure's tables.
- [ ] Every listed test is ported and passing. Any test deliberately skipped is listed in the PR with the reason (usually: it tests something in BACKLOG.md).
- [ ] Parity checks for your data pass within 0.01 in the account currency.
- [ ] English strings are complete; other languages are copied from Sure unchanged.
- [ ] Nothing outside your owned paths changed, except approved `kernel` or `ui` PRs.
- [ ] No AI, provider or backlog code paths ported. Where Sure renders an AI or provider block inside a page you own, leave it out and keep the surrounding layout intact.
