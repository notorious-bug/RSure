# WS-02: Import from Sure and parity checker

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00 (schema and models) |
| Owns | `tools/sure-import/`, `tools/parity/` (framework plus the row-count check; other workstreams add their own check modules) |

## Goal

1. Move your real data from your running Sure into RSure, so you can switch over.
2. Prove that RSure computes the same numbers as Sure on the same data, so every agent can verify their work against reality and not only against fixtures.

## In scope

1. **`sure-import`.**
   - **Source:** connect to Sure's Postgres with a connection URL, using a read-only role, through the compose network or a forwarded port. Document both ways for Sure's standard `compose.yml`.
   - **What it copies:** the 43 in-scope tables (list in WS-00) for one family, converting types per `migrations/README.md`. It keeps UUIDs and `created_at`/`updated_at`, and copies `users.password_digest` so you log in with the same password.
   - **Repeatable:** it wipes the target DB and imports again in one transaction.
   - **Report:** row counts per table, plus rows skipped and why (for example, rows that belong to integrations).
   - **Encrypted columns:** check every in-scope model for Active Record `encrypts`. In-scope tables are expected to have none that v1 needs. If one appears, stop and report it instead of guessing.
2. **`parity`.**
   - Connects to Sure's Postgres and the RSure SQLite at the same time.
   - Runs check modules and prints mismatches: table, key, Sure value, RSure value, and the first differing date for time series.
   - **Framework:** one trait `Check { fn name(); async fn run(sure, rs) -> Vec<Mismatch> }`. Each module lives in `tools/parity/src/checks/<ws>.rs`. Tolerance is 0.01 in the account currency unless a module says otherwise.
   - **Checks this workstream ships:** row counts per table, and the recompute harness. That harness wipes the RSure `balances` and `holdings` tables, runs the RSure sync for every account (once WS-12 and WS-24 merge), then compares against Sure's stored values.
   - **Checks other workstreams add:**

     | Workstream | Check |
     |---|---|
     | WS-12 | daily balances and net worth series |
     | WS-15 | income statement per month and category |
     | WS-22 | budget actuals |
     | WS-23 | recurring occurrences and allocations |
     | WS-24 | holdings, quantity, cost basis |
     | WS-25 | loan schedule |
3. **Sanitised sample data.** `sure-import --anonymise` replaces names, notes and merchants with fakes and keeps the amounts. Use it if you want agents to work on realistic data without seeing your real descriptions.

## Out of scope

Importing integration rows (provider items, accounts and their sync state), AI tables, chats, insights and imports history.

## Watch out for

- **Your real financial data.** Keep the imported database and any dumps out of git: add the data dir to `.gitignore` in this workstream. Agents that run off your machine should get the `--anonymise` copy only.
- **Rows that point at out-of-scope rows,** such as `entries.import_id` or `accounts.plaid_account_id`. Keep the ids and don't enforce foreign keys to tables that don't exist.

## Done when

- [ ] `sure-import` copies your Sure database, and the row counts per in-scope table match Sure's.
- [ ] Logging into RSure with your Sure password works.
- [ ] `parity` runs the row-count check green and the recompute harness end to end. The harness may fail until WS-12 and WS-24 land; that's expected.
- [ ] A README explains how to run both tools against a Docker-hosted Sure.
