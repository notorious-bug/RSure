# Baseline schema

`sure_fcdf6bb.sql` is Sure's schema at commit `fcdf6bb7c` (schema version `2026_12_09_100000`, 172 tables plus `schema_migrations` and `ar_internal_metadata`). It replaces the baseline at `6cc5d94`: the 29 migrations in between add columns to `holdings`, `balances`, `credit_cards`, `recurring_transactions`, `syncs`, `securities` and two provider tables, and five tables (`retirement_plans`, `retirement_plan_accounts`, `retirement_plan_streams`, `security_classification_proposals`, `security_constituents`).

How it was made (the `6cc5d94` version; `fcdf6bb7c` was derived from it by applying the `db/schema.rb` changes of those 29 migrations by hand and checked by loading it into PostgreSQL and comparing all 2,227 columns of `db/schema.rb` against the result. Regenerate it with the steps below the next time PostgreSQL 18 and the reference app are available):

1. `bin/rails db:create db:schema:load` with the reference app (`RAILS_ENV=production`) against an empty PostgreSQL 18.7 database.
2. `pg_dump --schema-only --no-owner --no-privileges`, followed by `pg_dump --data-only --column-inserts` of `schema_migrations` and `ar_internal_metadata`, so Sure's own `bin/rails db:migrate` sees an up-to-date database.
3. The `\restrict` / `\unrestrict` lines that pg_dump 18 adds were removed. They are psql meta-commands, not SQL.

Loading it: the file runs `SELECT pg_catalog.set_config('search_path', '', false)`, which empties the search path for the rest of that session. Load it on a connection that is closed afterwards, never on a pooled one that is reused.

## Rust types of non-obvious columns

The row structs in `crates/kernel/src/models/rows.rs` use runtime `query_as` with `FromRow`, one struct per in-scope table.

| PostgreSQL | Rust | Notes |
| --- | --- | --- |
| `uuid` | `uuid::Uuid` | Every primary and foreign key except `settings.id`. |
| `bigint` (`settings.id`) | `i64` | The only non-UUID primary key. |
| `numeric(p,s)` | `rust_decimal::Decimal` | Never `f64`. Amounts are `numeric(19,4)`, rates and quantities use the wider scales. |
| `jsonb` | `serde_json::Value` | Typed getters wrap the ones that matter: `users.preferences` (`Preferences`) and the `families` settings. |
| `character varying[]`, `text[]` | `Vec<String>` | |
| `timestamp(6) without time zone` | `chrono::NaiveDateTime` | Rails stores UTC. |
| `date` | `chrono::NaiveDate` | |
| string columns with a closed set (`accounts.status`, `syncs.status`, `users.role`, ...) | enums in `models/enums.rs` | Stored as `varchar`, decoded by a `string_enum!` type. |
| `entries.kind`-like open sets (`transactions.kind`) | `TransactionKind` | Lenient: unknown values decode to `Unknown`, because the fixtures carry the retired kinds `payment` and `transfer`. |
| `merchants.type` | `merchant_type: MerchantType` | `type` is a Rust keyword. |
| `syncs` | `SyncRecord` | Avoids shadowing `std::marker::Sync`. |
| generated columns (`accounts.classification`, the `balances` start and end columns) | plain field | Read-only: writers must leave them out of INSERT and UPDATE. |

Nullability follows the schema, not the Rails model: a nullable column is an `Option`, even where Sure's validations make it effectively required (`entries.date`, `trades.qty`, `trades.price`).

`users.email`, `first_name`, `last_name` and `sessions.user_agent` are encrypted by Sure in production (ActiveRecord encryption). The structs expose the stored text unchanged; the fixtures are plaintext.

The `settings` table holds YAML written by rails-settings-cached (`--- true`). Use `Settings::get` and `Settings::set` instead of reading `value` directly. Keys of the `dynamic:` prefix are user-defined fields.


## Cookies

RSure signs its own cookies with a key derived from `SECRET_KEY_BASE` and does not read or write Sure's signed cookies, so a browser signs in again when it switches between the two apps. The `sessions` table is shared: a session row made by either app is a valid row for the other, only the cookie that points at it differs.

| Cookie | Content |
| --- | --- |
| `session_token` | The `sessions.id`, signed. `HttpOnly`, `SameSite=Lax`, long-lived. |
| `csrf_token` | A random token for forms shown before a session exists (login, registration), signed. |
| `_rsure_flash` | The `notice` and `alert` for the next page, signed, cleared when read. |
