# Copy and compare a Sure database

Use `sure-copy` to move Sure's PostgreSQL data to a dedicated RSure database.
Use `parity` to check the copy before starting RSure or to run calculations
against a separate disposable copy. The tools take their PostgreSQL URLs from
`SURE_DATABASE_URL` and `RSURE_DATABASE_URL`.

## Provision the databases

Keep Sure pinned to the reference version (`fcdf6bb7c`, migration
`20261209100000`) or an older release until the copy is complete. Stop RSure and
disconnect other clients from the target. Pause writes to Sure while running the
copy and parity in succession if you want their results to describe the same
state. The copy's inspection and dump share one read-only database snapshot.

Use a separate, empty database on the same server or on another server. The
following is an example inside Sure's standard Compose `db` service. Substitute
your Sure app role and database name if you use different settings.

```sh
docker compose exec db psql -U sure_user -d sure_production
```

As a PostgreSQL administrator, create a source reader and a target owner. Use
`\password` to set each password interactively.

```sql
CREATE ROLE sure_copy_reader LOGIN;
\password sure_copy_reader
ALTER ROLE sure_copy_reader SET default_transaction_read_only TO on;
GRANT CONNECT ON DATABASE sure_production TO sure_copy_reader;
GRANT USAGE ON SCHEMA public TO sure_copy_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO sure_copy_reader;
GRANT SELECT ON ALL SEQUENCES IN SCHEMA public TO sure_copy_reader;

CREATE ROLE rsure_owner LOGIN;
\password rsure_owner
CREATE DATABASE rsure OWNER rsure_owner;
```

If Sure uses extra schemas or large objects, grant the source reader access to
those objects too. The target owner must be able to create the dump's objects,
including any extensions used by the source. Normal Sure uses `pgcrypto`.

Set both connection URLs in your shell using your own connection details and
keep the credentials private. URI-encode special characters in each URL
component. For example, inside `db` on a single server the endpoints have this
shape:

```text
postgresql://sure_copy_reader:<encoded-password>@127.0.0.1:5432/sure_production
postgresql://rsure_owner:<encoded-password>@127.0.0.1:5432/rsure
```

## Run the copy

Build the two Linux binaries from the `rsure/` directory in a compatible
environment. The binaries for the Compose option must match the architecture and
C library of the PostgreSQL image.

```sh
SQLX_OFFLINE=true cargo build --locked --release -p sure-copy -p parity
```

Choose how to reach PostgreSQL:

- **Inside Sure's Compose database container.** Put the built binaries in the
  container and run them there. The copy uses the container's own `pg_dump`,
  `pg_restore` and `psql`. These clients must be PostgreSQL 18 or newer, and
  `pg_dump` must support the source server's major version. Use the other server's
  reachable address in the target URL when the target is separate.

  ```sh
  docker compose cp /path/to/sure-copy db:/tmp/sure-copy
  docker compose cp /path/to/parity db:/tmp/parity
  docker compose exec -T -e SURE_DATABASE_URL -e RSURE_DATABASE_URL db \
    /tmp/sure-copy --replace-target rsure
  docker compose exec -T -e SURE_DATABASE_URL -e RSURE_DATABASE_URL db /tmp/parity
  ```

- **Through a forwarded port.** For a local Sure Compose install, add a port
  binding to a Compose override and apply it to the `db` service. Replace the
  endpoint in the source URL with `127.0.0.1:55432`. If both databases use the
  same service, make the same change in the target URL.

  ```yaml
  services:
    db:
      ports:
        - "127.0.0.1:55432:5432"
  ```

  Run the binaries from an environment with access to the forwarded port and
  PostgreSQL 18 client tools on its `PATH`. If the server requires encrypted
  transport, use an SSH tunnel or equivalent private forwarding endpoint with
  the default workspace build.

  ```sh
  sure-copy --replace-target rsure
  parity
  ```

`sure-copy` reports the number of families and users on rejection, counts for
the 43 in-scope tables, and maximum significant digits for every wide or
unbounded numeric column. It rejects multiple families or users and values
outside the 28-significant-digit limit or the `rust_decimal` range before
replacing the target.

`--replace-target` confirms the connected database name. The tool accepts an
empty database or one previously created by a successful `sure-copy`. It
rejects the source as a target even through a different URL. Every successful
copy replaces the target's database objects and rows, including RSure
migrations and rows created since a previous copy. Target database identity,
owner and database-level settings are retained. The restore runs in a
transaction, so failed SQL, a failed restore process or failed redaction rolls
back the changes. Database-local objects are owned by the restoring role.
Source role ownership and grants are skipped. Targets with logical subscriptions
are refused. Keep the target offline during replacement.

The tool removes the temporary custom archive on exit. Use a private local
`TMPDIR` with room for the archive. Keep archives, WS-15 exports, and database
files out of git and treat their contents as private. `rsure/data/` and
`*.dump` are ignored by git.

## Schema version and login

- **At baseline.** Start RSure on the target. It runs its own migrations.
  Configure RSure with the same Sure Active Record encryption keys, or the same
  `SECRET_KEY_BASE` if Sure derives those keys. You can then use the existing
  Sure credentials.
- **Older than baseline.** The copy restores the original schema. Before
  starting RSure, run the repository-root Sure reference app's migrations with
  the URL pointing at the copied database. Count comparisons to the older
  source can differ after the Rails migrations add or backfill rows. Compare
  against another baseline-migrated Sure copy when measuring parity after
  those migrations.

  ```sh
  RAILS_ENV=production DATABASE_URL="$RSURE_DATABASE_URL" bin/rails db:migrate
  ```

- **Newer than baseline.** The copy stops and lists the extra Rails migrations.
  Restore an older Sure backup to a separate source database, or update RSure's
  baseline in a kernel change and check the in-scope table definitions.

A normal copy preserves the data in Rails-encrypted columns, provider
integrations, AI and imports along with the tables RSure reads. File storage
outside PostgreSQL is separate from the database archive.

## Description redaction

Pass `--anonymise` to replace common household, user, account, entry,
recurring-series, category, tag and merchant labels with sample text. The SQL
also replaces supported notes, institution labels, URLs and import-row labels.
Amounts, dates, IDs and relationships stay intact. The changes apply only to
the new target copy.

The sample still contains sensitive data such as emails, password digests,
addresses, metadata, encrypted values and opaque integration payloads. Treat
the sample as private. Use synthetic data for sharing outside the trusted
environment.

## Parity checks

By default, `parity` compares the 43 row counts. Run it before starting RSure
since activity such as login adds rows. Select checks with repeated `--check`
options. Dated checks require the same family-local `--today` used for the Sure
data or reference export.

| Check | What it compares |
| --- | --- |
| `rows` | Row count in each in-scope table in the two databases. |
| `ws12` | The balance calculator against Sure's persisted balances in a fresh copy. This check uses the WS-12 exact comparison. |
| `ws24` | Quantity, market value and calculated cost basis of every holding Sure stored for investment accounts without a provider, against the forward calculator. |
| `ws15` | The RSure income statement against a Sure Rails export. |
| `ws25` | Every loan's amortisation schedule and payoff date against a Sure Rails export. |
| `ws23` | Recurring occurrences, allocations and suggested patterns against Sure's persisted rows in a fresh copy. |
| `recompute` | Daily balances rebuilt with the balance sync materializer, compared to Sure's original database. |

For WS-15, run the following from the reference Rails app with its source
database connection and the same family and date. Capture the export after
Rails has booted so startup logs do not mix with the JSON.

```sh
umask 077
mkdir -p rsure/data
RAILS_ENV=production DATABASE_URL="$SURE_DATABASE_URL" bin/rails runner '
  original = $stdout
  File.open("rsure/data/sure_ws15.json", "w", 0600) do |out|
    $stdout = out
    load "rsure/tools/parity/ruby/ws15_export.rb"
  ensure
    $stdout = original
  end
' "$FAMILY_ID" "$PARITY_DATE"
parity --check ws15 --today "$PARITY_DATE" --ws15-export rsure/data/sure_ws15.json
```

WS-25 works the same way with `tools/parity/ruby/ws25_export.rb`:

```sh
RAILS_ENV=production DATABASE_URL="$SURE_DATABASE_URL" bin/rails runner '
  original = $stdout
  File.open("rsure/data/sure_ws25.json", "w", 0600) do |out|
    $stdout = out
    load "rsure/tools/parity/ruby/ws25_export.rb"
  ensure
    $stdout = original
  end
' "$FAMILY_ID" "$PARITY_DATE"
parity --check ws25 --today "$PARITY_DATE" --ws25-export rsure/data/sure_ws25.json
```

For recompute, restore a **separate disposable** RSure database with
`sure-copy`, point `RSURE_DATABASE_URL` at it, and confirm its name. The harness
truncates the copy's balances and runs the same materializer used by account
sync for every account. This updates cached balances and can write diagnostics.
If the run fails partway, restore the disposable copy before rerunning.

```sh
parity --check recompute --today "$PARITY_DATE" --recompute-target rsure_recompute
```

The recompute check compares monetary fields within 0.01 in their own currency
and reports the first differing date for each field or missing row per
account/currency. Until WS-24 provides the holdings materializer, the harness
uses Sure's stored holdings as input to balance sync and reports holdings
recompute as pending.

Exit codes are `0` for selected checks passing, `1` for differences, `2` for a
check or usage error and `3` when balances pass and holdings are pending.

## Restore safety regression check

`test-safety.sh` exercises the target guards and transaction rollback against a
synthetic PostgreSQL 18 source plus two disposable databases. Provision the
source from `schema/sure_fcdf6bb.sql` and set `schema_migrations` to
`20261209100000`. Run it from an
environment with `psql`, `pg_dump`, `pg_restore`, and a built `sure-copy` on
`PATH`. The script accepts only database names beginning `ws02_` or ending in `_ws02`
or `_unrelated`; it refuses other names. The target starts empty or as a previous successful copy. The
separate unrelated target is deliberately given a sentinel table and row, which
the test verifies remain unchanged.

```sh
export SURE_DATABASE_URL='postgresql://test_user:password@127.0.0.1:55482/sure_ws02'
export RSURE_DATABASE_URL='postgresql://test_user:password@127.0.0.1:55482/rsure_ws02'
export WS02_UNRELATED_DATABASE_URL='postgresql://test_user:password@127.0.0.1:55482/rsure_unrelated'
./tools/sure-copy/test-safety.sh
```

The check first creates a valid copy, then verifies same-database alias refusal,
nonempty unrelated-target preservation, and rollback after an injected SQL error
following valid restore output. It mutates the two target databases as described;
use only disposable synthetic databases.
