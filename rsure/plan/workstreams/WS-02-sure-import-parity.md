# WS-02: Copy from Sure and parity checker

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00 (baseline schema and start-up check) |
| Owns | `tools/sure-copy/`, `tools/parity/` (framework plus the row-count check; other workstreams add their own check modules) |

## Goal

1. Put a copy of your real Sure database under RSure, so you can switch over.
2. Prove that RSure computes the same numbers as Sure on the same data, so every agent can verify their work against reality and not only against fixtures.

RSure runs on Sure's own schema (see WS-00), so there is no conversion: the copy is a `pg_dump` and `pg_restore`.

## In scope

1. **`sure-copy`.**
   - **Source:** Sure's PostgreSQL, dumped with `pg_dump --format=custom` through a read-only role. Document both ways for Sure's standard `compose.yml`: running `pg_dump` inside Sure's `db` container, or through a forwarded port.
   - **Version check:** read Sure's `schema_migrations` before restoring.
     - At `2026_12_05_005000` (commit `6cc5d94`): go ahead.
     - Older: restore, then bring the copy up to `6cc5d94` by running the reference app's `bin/rails db:migrate` against it (the reference app at the repository root is exactly that commit). Document the command.
     - Newer: stop and list the extra migrations. Either restore a Sure backup taken at `6cc5d94` or earlier, or move RSure's baseline forward in a `kernel` PR (re-dump Sure's schema at the newer commit and check the in-scope tables for changes).
   - **Target:** `pg_restore --clean --if-exists --no-owner` into RSure's database. That can be a separate `rsure` database on Sure's own PostgreSQL server or a different server. RSure's own migrations run at its next start.
   - **Repeatable:** every run replaces the whole target database.
   - **Single household:** stop if the copy holds more than one family or user, and report it. v1 has one user.
   - **Report:** row counts per in-scope table, and the largest number of significant digits found in each `decimal(34,18)` and unbounded `numeric` column. Stop if any value has more than 28, the limit of `rust_decimal`.
   - **Everything else comes along unchanged:** integration, AI and import rows, and columns Sure encrypts with Active Record encryption. RSure ignores them; they stay intact for the way back to Sure.
2. **`parity`.**
   - Connects to Sure's database and RSure's copy at the same time.
   - Runs check modules and prints mismatches: table, key, Sure value, RSure value, and the first differing date for time series.
   - **Framework:** one trait `Check { fn name(); async fn run(sure, rs) -> Vec<Mismatch> }`. Each module lives in `tools/parity/src/checks/<ws>.rs`. Tolerance is 0.01 in the account currency unless a module says otherwise.
   - **Checks this workstream ships:** row counts per table, and the recompute harness. The copy arrives with Sure's computed `balances` and `holdings`, so the harness first wipes them in RSure's copy, runs the RSure sync for every account (once WS-12 and WS-24 merge), then compares against Sure's stored values.
   - **Checks other workstreams add:**

     | Workstream | Check |
     |---|---|
     | WS-12 | daily balances and net worth series |
     | WS-15 | income statement per month and category |
     | WS-22 | budget actuals |
     | WS-23 | recurring occurrences and allocations |
     | WS-24 | holdings, quantity, cost basis |
     | WS-25 | loan schedule |
3. **Sanitised sample data.** `sure-copy --anonymise` runs an SQL script on the restored copy that replaces names, notes and merchants with fakes and keeps the amounts. Use it if you want agents to work on realistic data without seeing your real descriptions.

## Out of scope

- Converting or cleaning the copy. Rows RSure doesn't use stay where they are.
- Merging several Sure families into one.

## Watch out for

- **Your real financial data.** Keep dumps and any local database files out of git: add the data dir and `*.dump` to `.gitignore` in this workstream. Agents that run off your machine should get the `--anonymise` copy only.
- **Keep your running Sure from moving ahead.** Until the switch-over, pin Sure's image to a release at or before `6cc5d94`. Each Sure upgrade can push its schema past RSure's baseline.
- **The restore needs `pg_restore` from PostgreSQL 18** or newer, the same major version as the dump. Run it from the Postgres container rather than requiring client tools on the host.

## Done when

- [ ] `sure-copy` restores your Sure database, and the row counts per in-scope table match Sure's.
- [ ] RSure starts on the copy and runs only its own migrations.
- [ ] Logging into RSure with your Sure password works.
- [ ] `parity` runs the row-count check green and the recompute harness end to end. The harness may fail until WS-12 and WS-24 land; that's expected.
- [x] A README explains how to run both tools against a Docker-hosted Sure.

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Items 1 to 3 need a real Sure database.
- Item 4: `parity` row-count and recompute code exists and unit tests pass, but neither was run end to end; holdings recompute waits on WS-24.
- The README says `rsure/data/` and `*.dump` are git-ignored, but no ignore rule exists.
- No `ws31` check exists, and `ws24` is not reachable from the `parity` CLI.
