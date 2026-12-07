# Baseline schema

`sure_6cc5d94.sql` is Sure's schema at commit `6cc5d94` (schema version `2026_12_05_005000`, 167 tables plus `schema_migrations` and `ar_internal_metadata`).

How it was made:

1. `bin/rails db:create db:schema:load` with the reference app (`RAILS_ENV=production`) against an empty PostgreSQL 18.7 database.
2. `pg_dump --schema-only --no-owner --no-privileges`, followed by `pg_dump --data-only --column-inserts` of `schema_migrations` and `ar_internal_metadata`, so Sure's own `bin/rails db:migrate` sees an up-to-date database.
3. The `\restrict` / `\unrestrict` lines that pg_dump 18 adds were removed. They are psql meta-commands, not SQL.

Loading it: the file runs `SELECT pg_catalog.set_config('search_path', '', false)`, which empties the search path for the rest of that session. Load it on a connection that is closed afterwards, never on a pooled one that is reused.

<!-- WS-00 adds the Rust type of every in-scope column whose mapping isn't obvious below. -->
