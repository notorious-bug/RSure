# Linux packaging preview

For disposable test installations until the switch-over rehearsal below has been
done. Startup prepares the schema, takes a backup when migrations are pending,
then runs them. Never point this preview at a live Sure database or an existing
volume.

## Build on Linux

Run from the rsure workspace in a clean checkout. Use a native x86_64 or
aarch64 runner with stable Rust, musl-tools, binutils, GNU coreutils and tar.
The UI build downloads its pinned Tailwind executable unless TAILWINDCSS_BIN
points to a local copy. No database or application secrets are needed.

~~~sh
target=$(uname -m)-unknown-linux-musl
rustup target add "$target"
packaging/build-linux
stage=$(mktemp -d)
tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-$target.tar.gz"
podman build -t localhost/rsure:local -f packaging/Containerfile "$stage"
packaging/smoke
~~~

Use only the extracted archive as the image context. The binary embeds web
assets, the baseline and migrations. Keep the matching locales directory.
The smoke test creates a private Podman pod, checks the PostgreSQL 18 clients,
health endpoint, login translations, fingerprinted CSS, a backup and restore,
and graceful shutdown, then removes the pod and its temporary database. It never
runs a shell inside the image under test, so the same script covers both images
below. `RSURE_IMAGE` picks the image (default `localhost/rsure:local`); set
`RSURE_VARIANT=distroless` to also assert that the image has no shell.

## Two images

| | Alpine (default) | Distroless |
|---|---|---|
| Containerfile | `packaging/Containerfile` | `packaging/Containerfile.distroless` |
| Base | `alpine:3.23` with the distribution's `postgresql18-client` | `gcr.io/distroless/static-debian13:nonroot` |
| Shell and package manager | yes | none |
| `pg_dump`, `pg_restore` | dynamic, from `apk` | static, built by `packaging/build-pg-client` |
| User | `rsure`, UID 65532 | `nonroot`, UID 65532 |

Both bases are pinned by digest (the tag is in a comment above the `FROM`), and Dependabot
proposes updates. Both images run the same binary with the same behaviour, so memory
use is the same. You choose the variant when you build; the Alpine image stays the
default.

### Building the distroless image

~~~sh
sudo apt-get install musl-tools bison flex perl   # once
target=$(uname -m)-unknown-linux-musl
packaging/build-linux
packaging/build-pg-client
stage=$(mktemp -d); mkdir "$stage/data"
tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-$target.tar.gz"
tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-pg-client-$target.tar.gz"
podman build -t localhost/rsure:local-distroless -f packaging/Containerfile.distroless "$stage"
RSURE_VARIANT=distroless RSURE_IMAGE=localhost/rsure:local-distroless packaging/smoke
~~~

The empty `data` directory in the context is how `/var/lib/rsure` gets created and
owned by UID 65532, because the image cannot run `mkdir`. To use the distroless image
with Compose, set `RSURE_IMAGE=localhost/rsure:local-distroless`.

`packaging/build-pg-client` clones PostgreSQL and zlib from GitHub at pinned tags,
checks the commits, builds zlib and then only `pg_dump` and `pg_restore` with
`musl-gcc`, fails if either has a dynamic loader or does not report PostgreSQL 18,
and writes `rsure-pg-client-<target>.tar.gz`. Set `PG_SRC` and `ZLIB_SRC` to local
source trees to build offline.

**Limits of the static tools.** They are built without OpenSSL, zstd and lz4. A
dump compressed with zstd or lz4 (RSure never writes one) cannot be restored, and a
server that accepts only TLS connections cannot be backed up. RSure's own database
connection has no TLS either today. If that changes, add static OpenSSL to
`build-pg-client` at the same time. Dumps are gzip-compressed by default, so dumps
from either image restore in the other, on the same data volume.

**Bumping the pins.** Dependabot cannot see these. For each PostgreSQL 18 minor
release and each zlib release, change `PG_TAG`/`PG_COMMIT` or `ZLIB_TAG`/`ZLIB_COMMIT`
at the top of `build-pg-client` (get the commit with `git ls-remote <repo> '<tag>^{}'`
for annotated tags), rebuild and run the smoke test. Vulnerability scanners cannot
see these statically linked libraries, so follow the PostgreSQL and zlib announcements
yourself.

**Debugging.** There is no shell. Use `podman logs`, `podman cp` and
`podman volume inspect`. To get a shell, build the same Containerfile with
`--from gcr.io/distroless/static-debian13:debug-nonroot`, which replaces the base
image (adds busybox under `/busybox`) and run it in place of the normal image. Do not publish it or use
it in Compose.

**Sizes** (x86_64, measured with the binary from `build-linux`):

| | Size |
|---|---|
| `pg_dump` (stripped, static) | 926,576 bytes (905 KiB) |
| `pg_restore` (stripped, static) | 684,080 bytes (668 KiB) |
| `rsure-pg-client-x86_64-unknown-linux-musl.tar.gz` | 779,124 bytes |
| `rsure` binary | 60,886,648 bytes (58 MiB) |
| `gcr.io/distroless/static-debian13:nonroot` | 3.4 MB |
| Distroless image | 71.7 MB |
| Alpine image | not measured yet |

Idle memory is that of the same binary (see below); it was not measured separately
for each image.

### Data volumes and user IDs

Both images run as UID 65532, so one `data` volume works with either image: switching
is a change of image tag. A volume created by an earlier preview of the Alpine image
belongs to another UID. Fix it with `podman unshare chown -R 65532:65532` on the
volume's mount point, or start from a new volume.

## Compose

Use a Compose provider with --wait and health-based dependencies. Start a new
project and generate three independent values with a password manager. Export
POSTGRES_PASSWORD for the database administrator, RSURE_DB_PASSWORD for the
application role (use 64 hex characters for URL safety), and SECRET_KEY_BASE
for signing and encryption. Retain the same values across restarts. Store
them outside the repository. Container inspectors can read environment values.

~~~sh
podman compose -p rsure-preview -f packaging/compose.yml up -d --wait
curl --fail http://127.0.0.1:3000/up
podman compose -p rsure-preview -f packaging/compose.yml down
~~~

Only the web port is published on loopback. PostgreSQL runs init.sql once on an
empty volume. Changing the password variable does not rotate an existing role.
Stopping with down retains both volumes. Keep PostgreSQL on major version 18
until a dump and restore into a fresh volume have been tested.

## systemd alternative

Use an existing PostgreSQL 18 server with a fresh database owned by a dedicated
login allowed to install pgcrypto. Install the matching PostgreSQL 18 client
tools. Copy the extracted rsure executable and locales tree to /opt/rsure,
owned by root and readable by the service. Install rsure.service in
/etc/systemd/system. On a host with systemd 247 or newer, LoadCredential reads
/etc/rsure/rsure.toml (root-owned, mode 0600) with these TOML keys:

~~~toml
database_url = "postgres://rsure:REPLACE_WITH_HEX_PASSWORD@127.0.0.1/rsure"
secret_key_base = "REPLACE_WITH_A_RANDOM_PERSISTENT_SECRET"
~~~

Replace both placeholders. The unit binds to loopback, keeps state under
/var/lib/rsure and gets a private copy of the config. Run systemctl daemon-reload,
then systemctl start rsure and check http://127.0.0.1:3000/up. Use journalctl
-u rsure for startup diagnostics and systemctl stop rsure to stop it.

## Configuration

One TOML file (`--config` or `RSURE_CONFIG`) and environment variables, which win:

| Setting | Environment | TOML key | Default |
|---|---|---|---|
| Database | `DATABASE_URL` | `database_url` | required |
| Signing and encryption key | `SECRET_KEY_BASE` | `secret_key_base` | required |
| Listen address | `RSURE_BIND` | `bind` | `127.0.0.1:3000` (the image uses `0.0.0.0:3000`) |
| Data directory (`backups/`) | `RSURE_DATA_DIR` | `data_dir` | `data` (the image uses `/var/lib/rsure`) |
| Days to keep backups, `0` for all | `RSURE_BACKUP_KEEP_DAYS` | `backup_keep_days` | `14` |

## Backups

`pg_dump` and `pg_restore` of the same major version as the server must be on
`PATH`. Both images have the PostgreSQL 18 clients. The password goes to them through
`PG*` environment variables, not the command line.

- **Before a migration.** When the database has tables and RSure has migrations
  it has not applied, start-up writes `rsure-<time>-pre-migration.dump` first and
  refuses to start if that fails. A migration that fails also stops start-up.
- **Nightly.** The app's own job runner writes `rsure-<time>-nightly.dump` at
  03:30 UTC and deletes dumps older than `RSURE_BACKUP_KEEP_DAYS`. A run missed
  while the app was down within ten minutes still happens.
- **On demand.** `rsure backup now` writes `rsure-<time>-manual.dump`.
- **Restore.** Stop `rsure serve`, then run `rsure restore <file>` into an empty
  database. Over a database that has data, add `--replace`; it drops what the dump
  contains first. The restore is one transaction, so a failure changes nothing, and
  it needs `max_locks_per_transaction=128` on a server with `max_connections=20`,
  which `compose.yml` sets. Start RSure afterwards to apply any newer migrations.

`rsure backup list` prints the dumps in `<data dir>/backups`, newest first, with
time, size in bytes and path. `rsure healthcheck` asks the server named by
`RSURE_BIND` (or `bind`) for `/up` and exits 0 only on a 200 answer; it needs no
database settings and no `wget`, which is why Compose uses it as the health check.

In Compose, run commands that need a running app in its container, for example
`podman compose -p rsure exec rsure rsure backup now`. Restores run as a one-off
container, which also keeps `serve` stopped, and work the same with either image:

~~~sh
podman compose -p rsure stop rsure
podman compose -p rsure run --rm --no-deps rsure backup list
podman compose -p rsure run --rm --no-deps rsure restore --replace /var/lib/rsure/backups/rsure-<time>-manual.dump
podman compose -p rsure start rsure
~~~

Dumps live in the `data` volume under `backups/`. Copy them off the machine, for example with rclone from a
cron job on the host:

~~~sh
rclone copy "$(podman volume inspect rsure_data --format '{{.Mountpoint}}')/backups" \
    remote:rsure-backups --max-age 2d
~~~

A dump holds everything, including encrypted columns that can only be read with the
same `SECRET_KEY_BASE`. Keep that key with your password manager, not only on the host.

## PostgreSQL upgrades

`compose.yml` pins `postgres:18` so the major version never changes by surprise.
To move to a new major version: run `rsure backup now`, copy the dump out, stop
the stack and rename the `postgres` volume, change the image tag, start only `db`
with the new tag and a fresh volume, run `rsure restore <file>` from the `rsure`
container (stop the app first), and start the app. Keep the old volume until the
new one has run for a week. The image's client tools must match the new major version.

## Reverse proxy

`Caddyfile.example` puts Caddy in front of the loopback port with automatic TLS,
for a LAN name, a Tailscale name or a public name.

## Memory and page times

Measured with `packaging/measure` on the static x86_64 musl binary built by
`packaging/build-linux`, against PostgreSQL 18.7 started with the `compose.yml`
settings, on a 4-vCPU cloud container. The database held Sure's test fixtures
(5 entries, 10 accounts), so page times are a floor, not a forecast for years of
data. Memory is proportional set size (PSS), which counts shared PostgreSQL pages once.

| | RSure | PostgreSQL | Together |
|---|---|---|---|
| Idle after start-up | 50 MB | 80 MB | 130 MB |
| After the page loads | 50 MB | 82 MB | 132 MB |

| Page | Median of 9 requests |
|---|---|
| Dashboard | 8 ms |
| Transactions | 10 ms |

That is inside the plan's 80 to 160 MB estimate. Repeat the measurement on your
own machine and a copy of your real data before the switch-over, and write the
numbers here:

~~~sh
RSURE_MEASURE_PASSWORD=... packaging/measure https://rsure.example.com you@example.com "$(pgrep -f 'rsure serve')" "$(head -1 "$PGDATA/postmaster.pid")"
~~~

## Switch-over from Sure

1. Copy your Sure data once more with `sure-copy` (see `tools/sure-copy/README.md`).
2. Run every `parity` check. All must be green.
3. Run both for a week: enter data in RSure and keep Sure read-only.
4. Move your bookmark. Stop Sure's `web`, `worker` and `redis` containers. Keep Sure's
   database volume and its last backup.

### The way back

RSure keeps Sure's schema and adds only `rsure_*` tables and `_sqlx_migrations`.
Sure at commit `6cc5d94` can therefore run on RSure's database: stop RSure, point
the `DATABASE_URL` of Sure's `compose.yml` at RSure's database and start Sure. Data
entered in RSure shows up in Sure, except what only the `rsure_*` tables hold.
This has not been rehearsed yet. Do it on a copy before relying on it, and check that
Sure starts with no pending migrations and shows the same balances.
