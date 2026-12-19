# WS-00: Kernel, schema, auth, jobs, events

| | |
|---|---|
| Wave | 0 (start immediately, in parallel with WS-01) |
| Hard deps | none |
| Owns | `Cargo.toml`, `crates/app/`, `crates/kernel/`, `schema/`, `migrations/` (the folder and the migration runner; each workstream adds its own files), `tests/fixtures/sure/`, CI config, and the empty stubs of every other crate |

## Goal

Everything the other workstreams build on, so that from Wave 1 on nobody edits `app`, `Cargo.toml` or the schema at the same time.

## In scope

1. **Workspace and stubs.**
   - Create every crate listed in CONVENTIONS.md with `routes()`, `register_jobs()` and `register_hooks()` returning empty values, already mounted in `app`.
   - Add config: bind address, `DATABASE_URL`, data directory (backups) and secret key, from a TOML file plus environment variables.
   - Add `tracing` logging, graceful shutdown and a `GET /up` health check.
2. **Baseline schema** (`schema/sure_6cc5d94.sql`).
   - Take Sure's schema as it is at commit `6cc5d94` (schema version `2026_12_05_005000`): load `db/schema.rb` with the reference app into a throwaway PostgreSQL 18 database (`bin/rails db:schema:load`), then `pg_dump --schema-only --no-owner --no-privileges`. Append the `schema_migrations` and `ar_internal_metadata` rows, so Sure's own `bin/rails db:migrate` sees an up-to-date database.
   - Keep all 167 tables, including the AI, provider and import tables RSure never touches. A copy of a Sure database then restores as is, and integrations can be added later without migrations.
   - **Start-up check** (`kernel::db::prepare`):
     - empty database: load the baseline, then run RSure's migrations
     - Sure's tables present: require the `schema_migrations` version `2026_12_05_005000`, then run RSure's migrations; on any other version, refuse to start and say which version was found
   - RSure's own migrations (`migrations/`, run with `sqlx::migrate!`) follow the database rules in CONVENTIONS.md. WS-00 adds the first one: `rsure_jobs`.
   - The 43 tables in scope for v1 are:
     `families users sessions settings syncs accounts depositories credit_cards investments properties vehicles loans other_assets other_liabilities addresses balances entries transactions valuations trades transfers rejected_transfers categories tags taggings merchants family_merchant_associations budgets budget_categories recurring_transactions recurrence_rules recurring_occurrences recurring_allocations recurring_match_rejections recurring_price_changes securities security_prices security_splits holdings holding_lots holding_lot_disposals exchange_rates exchange_rate_pairs`.
   - Write `schema/README.md`: for each in-scope table, the Rust type of every column whose mapping isn't obvious (each `numeric` precision, `jsonb`, string enums, arrays).
3. **Models** (`kernel::models`).
   - One row struct per in-scope table, with `sqlx::FromRow`; `uuid::Uuid`, `rust_decimal::Decimal`, `chrono` and `serde_json::Value` for Sure's column types.
   - Typed enums for Sure's string enums: `accounts.status`, `transactions.kind`, `valuations.kind`, `syncs.status`, `transfers.status`, `recurring_*` statuses.
   - Delegated types as Rust enums: `Accountable` (Depository, CreditCard, Investment, Property, Vehicle, Loan, OtherAsset, OtherLiability) and `Entryable` (Transaction, Valuation, Trade).
   - Basic finders scoped by `family_id`.
4. **Money and time.**
   - `Money`, `Currency` (from `config/currencies.yml`), formatting identical to Sure's `lib/money/formatting.rb`.
   - `kernel::money::round`, rounding halves away from zero like Ruby's `BigDecimal` and Postgres `ROUND` (see CONVENTIONS.md).
   - `Period` with Sure's presets and parsing, plus `Series`/`Trend` value types.
   - "Today" in `families.timezone`; month boundaries from `families.month_start_day`.
5. **Auth (logic only; the pages are WS-16).**
   - Users, Sure's `sessions` table and a signed session cookie (HttpOnly, SameSite=Lax), CSRF tokens and flash messages.
   - Passwords: bcrypt, verified and written exactly as Sure's `has_secure_password` does (same cost), so the same password works in both apps.
   - CLI `rsure user create` and `rsure user reset-password`.
   - `SURE_DEV_AUTOLOGIN=1` logs in the first user automatically, so Wave 1 agents can look at pages before WS-16 ships the login page.
6. **Jobs** (`kernel::jobs`).
   - An `rsure_jobs` table with: name, args JSON, unique key, run_at, attempts, last_error, state. A partial unique index on the key enforces uniqueness for pending jobs.
   - N tokio workers claiming jobs with `FOR UPDATE SKIP LOCKED`, exponential backoff and a cron list registered by crates.
   - Jobs that come due while the server is down run once on start-up (Sure's `SIDEKIQ_CRON_GRACE_PERIOD_SECONDS`).
7. **Sync request and hooks.**
   - `kernel::sync::request(account_id, window_start)` creates a `syncs` row and enqueues `sync_account` with unique key = account id. Window starts merge to the earliest date.
   - `kernel::hooks` provides in-process events (`EntryChanged`, `AccountSynced`, `FamilySynced`) and slots:
     - `AccountTabs` (keyed by accountable type)
     - `LayoutSlots` (sidebar accounts, sync toast)
     - `HoldingsMaterializer` (filled by WS-24)
   - `kernel::db::advisory_xact_lock(tx, namespace, key)` wraps `pg_advisory_xact_lock` (and the `try` variant), so feature crates port Sure's locks with the same keys.
8. **Live updates.**
   - `kernel::events::publish(stream, html)` on a `tokio::sync::broadcast` channel.
   - `GET /streams/:signed_stream` serves it as SSE.
   - An askama-friendly helper renders `<turbo-stream-source src="…">` in place of Sure's `turbo_stream_from`.
9. **Exchange rates (read only).** `kernel::fx::rate(from, to, date)` and `convert`, with Sure's lookup rules (nearest earlier rate, inverse pair) minus the network fetch.
10. **Translations.**
    - Load `locales/**.yml` at startup.
    - `%{var}` interpolation and Rails plural keys (`zero/one/few/many/other`), with CLDR plural rules per language. Sure has special Catalan and Polish tests: port them.
    - Copy the `rails-i18n` date and number format files for every locale Sure ships.
11. **Test fixtures.**
    - Copy Sure's `test/fixtures/*.yml` for in-scope tables into `tests/fixtures/sure/`.
    - `kernel::test_support::fixtures()` loads them with Rails semantics:
      - UUID per label via `ActiveRecord::FixtureSet.identify(label, :uuid)`. Confirm the algorithm in the Rails source for the version in Sure's `Gemfile.lock`.
      - label references and polymorphic `*_type` columns
      - the date expressions used in the fixtures
12. **CI:** fmt, clippy, test against a PostgreSQL 18 service container, `sqlx prepare --check`.

## Out of scope

- OIDC, SSO, MFA, passkeys, invitations, API keys, OAuth, Stripe/subscriptions, impersonation, admin pages, rack-attack. In-memory rate limiting on login (`tower_governor`) is in scope.
- Pundit policies beyond "user belongs to this family". There is one user.

## Routes

None of its own except `GET /up` and `GET /streams/:signed_stream`. WS-16 owns the login, registration and password pages and calls the kernel's auth functions.

## Watch out for

- `accounts.classification` and `balances.start_balance`/`end_*` are generated columns. They come with the schema; leave them out of every `INSERT` and `UPDATE`.
- `pg_dump` output depends on the server version. Dump with PostgreSQL 18 and commit the file, so every agent loads the same schema.
- Sure's `entries.amount` sign convention: outflows are **positive**, inflows negative. Keep it.
- `users.preferences`, `families.*` JSON settings and the `settings` table (rails-settings-cached) hold UI and app settings that other workstreams read. Expose typed getters.

## Done when

- [x] `cargo run` against an empty database loads the baseline, runs RSure's migrations and serves `/up`.
- [x] `cargo run` against a restored copy of a Sure database at `6cc5d94` runs only RSure's migrations, and refuses a copy at another schema version.
- [ ] The reference app, pointed at a database RSure created, starts with no pending migrations.
- [x] Every crate stub compiles and is mounted.
- [x] The listed tests are ported and pass. That includes money, period, family settings, session/user model tests and the i18n pluralisation tests.
- [x] `kernel::test_support::fixtures()` loads every in-scope fixture, and a test asserts the UUID of a known label (for example `accounts(:depository)`).
- [x] A job enqueued twice with the same unique key runs once; a failing job retries with backoff; a cron entry fires.
- [x] A test client receives an SSE event published through `kernel::events`.
- [ ] `schema/README.md` documents the Rust type of every in-scope column that needs one.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 10,833 lines of Ruby/ERB to port (53 files), 0 JS/CSS/asset files to copy (0 KB), 40 test files to port (about 7,127 lines).

### Port (Ruby / ERB)
- `app/controllers/`: application_controller.rb, cookie_sessions_controller.rb
- `app/controllers/concerns/`: authentication.rb, auto_sync.rb, breadcrumbable.rb, feature_guardable.rb, filter_clearable.rb, localize.rb, notifiable.rb, onboardable.rb, orderable.rb, periodable.rb, restore_layout_preferences.rb, safe_pagination.rb, safe_return_path.rb, self_hostable.rb, store_location.rb, stream_extensions.rb
- `app/jobs/`: application_job.rb
- `app/models/`: application_record.rb, current.rb, exchange_rate.rb, exchange_rate_pair.rb, family.rb, period.rb, series.rb, session.rb, setting.rb, sync.rb, trend.rb, user.rb
- `app/models/concerns/`: currency_normalizable.rb, destroyable_later.rb, encryptable.rb, monetizable.rb, scoped_search.rb, syncable.rb
- `app/models/exchange_rate/`: usd_cross.rb
- `app/policies/`: account_policy.rb, application_policy.rb, family_policy.rb, user_policy.rb
- `app/services/`: cron_scheduler.rb
- `app/validators/`: database_text_validator.rb
- `config/`: currencies.yml, exchanges.yml
- `db/`: schema.rb
- `lib/`: feature_flags.rb, money.rb, uuid_format.rb
- `lib/money/`: arithmetic.rb, currency.rb, formatting.rb

### Copy as-is (Stimulus, CSS, assets)
- (none)

### Tests to port (behaviour oracle)
- `test/`: test_helper.rb
- `test/controllers/`: family_merchants_controller_test.rb
- `test/controllers/concerns/`: auto_sync_test.rb, breadcrumbable_test.rb, localize_test.rb, onboardable_test.rb, periodable_test.rb, safe_return_path_test.rb, self_hostable_test.rb, store_location_test.rb
- `test/jobs/`: application_job_test.rb
- `test/lib/`: feature_flags_test.rb, money_test.rb, uuid_format_test.rb
- `test/lib/money/`: currency_test.rb, formatting_test.rb
- `test/models/`: current_test.rb, exchange_rate_pair_test.rb, exchange_rate_test.rb, family_merchant_test.rb, family_test.rb, period_test.rb, series_test.rb, session_test.rb, setting_test.rb, sync_test.rb, trend_test.rb, user_backup_code_concurrency_test.rb, user_test.rb
- `test/models/concerns/`: currency_normalizable_test.rb, destroyable_later_test.rb, encryptable_test.rb, scoped_search_test.rb
- `test/models/exchange_rate/`: usd_cross_test.rb
- `test/models/family/`: month_start_day_test.rb
- `test/policies/`: account_policy_test.rb, family_policy_test.rb, user_policy_test.rb
- `test/support/`: family_lock_test_helper.rb, sql_query_capture.rb

### Translations
- `config/locales/defaults/` (all languages)
- `config/locales/models/account/` (all languages)
- `config/locales/models/address/` (all languages)
- `config/locales/models/api_key/` (all languages)
- `config/locales/models/category/` (all languages)
- `config/locales/models/entry/` (all languages)
- `config/locales/models/family/` (all languages)
- `config/locales/models/investment_statement/` (all languages)
- `config/locales/models/loan/` (all languages)
- `config/locales/models/merchant/` (all languages)
- `config/locales/models/period/` (all languages)
- `config/locales/models/property/` (all languages)
- `config/locales/models/recurrence_rule/` (all languages)
- `config/locales/models/recurring_allocation/` (all languages)
- `config/locales/models/recurring_transaction/` (all languages)
- `config/locales/models/tag/` (all languages)
- `config/locales/models/time_series/value/` (all languages)
- `config/locales/models/transaction/` (all languages)
- `config/locales/models/transfer/` (all languages)
- `config/locales/models/trend/` (all languages)
- `config/locales/models/user/` (all languages)
- `config/locales/models/vehicle/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Item 3 (reference app on an RSure-created database) not checked: needs the Rails app.
- `schema/README.md` has only a generic PostgreSQL-to-Rust type table, not the per-column listing the item asks for.
- This file still names `6cc5d94`, `2026_12_05_005000` and 167 tables; the code uses `fcdf6bb7c`, `20261209100000` and 174 tables.
- CI runs fmt, clippy and tests on Postgres 18 but no `sqlx prepare --check` (queries are checked at runtime).
