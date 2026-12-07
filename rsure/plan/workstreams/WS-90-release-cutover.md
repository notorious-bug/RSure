# WS-90: Packaging, backups and switch-over

| | |
|---|---|
| Wave | 3. Packaging can start any time after WS-00; the switch-over waits for every v1 workstream. |
| Hard deps | all v1 workstreams for the switch-over |
| Owns | `packaging/`, `docs/`, release CI |

## Goal

RSure runs on your home server as one small service next to PostgreSQL, backs itself up, and replaces Sure without losing data, with a way back.

## In scope

- **Builds:**
  - a static Linux binary (musl) for x86_64 and arm64
  - a small container image (Alpine) with the static files embedded and the PostgreSQL 18 client tools (`pg_dump`, `pg_restore`) for backups
  - a `compose.yml` with two services, `rsure` and `db` (`postgres:18`, like Sure's), with small-host settings: `shared_buffers=32MB`, `max_connections=20` and a low `work_mem`
  - a systemd unit as an alternative to Docker, for a host that already runs PostgreSQL 18
- **Configuration:** one TOML file plus environment overrides: `DATABASE_URL`, the secret key, and a data directory holding `backups/` and uploaded files (none in v1).
- **Start-up:** WS-00's schema check, then a backup before any pending migration, then the migrations; refuse to start if a migration fails.
- **Backups:**
  - nightly `pg_dump --format=custom` run by the app's own cron, kept for N days
  - `rsure backup now` and `rsure restore <file>`
  - documented off-site copy with rclone (Sure's compose file already shows the pattern)
- **PostgreSQL upgrades:** document the major-version upgrade as dump, new `postgres` image, restore. Pin the major version in `compose.yml` so it never changes by surprise.
- **Operations:**
  - `/up` health check
  - structured logs
  - memory and latency measured on your target machine and written in the README, so the "about 80–160 MB idle, RSure plus PostgreSQL" estimate gets checked
- **Reverse proxy:** an example for Caddy with automatic TLS on your LAN or Tailscale name.
- **Switch-over:**
  1. Copy your Sure data one last time (WS-02).
  2. Run every parity check, which must all be green.
  3. Run both apps side by side for a week: enter data in RSure, keep Sure read-only.
  4. Switch your bookmark. Stop Sure's `web`, `worker` and `redis` containers, and keep Sure's database volume and last backup.
- **The way back:** RSure keeps Sure's schema, so Sure at `6cc5d94` can run on RSure's database. Document how: point Sure's `compose.yml` at RSure's database and start it. Data entered in RSure shows up in Sure, minus anything only RSure's `rsure_*` tables hold.

## Done when

- [ ] A fresh machine goes from download to running RSure, with your data, in under 10 minutes following the README.
- [ ] Restoring last night's backup into an empty database gives an identical app.
- [ ] Sure at `6cc5d94`, pointed at RSure's database after a week of use, starts with no pending migrations and shows the same balances.
- [ ] The full parity run is green on the final copy.
- [ ] Idle memory, and page time for the dashboard and transactions pages, are measured and recorded.
