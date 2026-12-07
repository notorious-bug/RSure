# WS-90: Packaging, backups and switch-over

| | |
|---|---|
| Wave | 3. Packaging can start any time after WS-00; the switch-over waits for every v1 workstream. |
| Hard deps | all v1 workstreams for the switch-over |
| Owns | `packaging/`, `docs/`, release CI |

## Goal

RSure runs on your home server as one small service, backs itself up, and replaces Sure without losing data.

## In scope

- **Builds:**
  - a static Linux binary (musl) for x86_64 and arm64
  - a minimal container image (distroless or scratch) with the static files embedded
  - a systemd unit as an alternative to Docker
- **Configuration:** one TOML file plus environment overrides; a data directory holding `sure.db`, `backups/` and uploaded files (none in v1).
- **Start-up:** run migrations on start, take a backup before any migration, refuse to start if a migration fails.
- **Backups:**
  - nightly backups inside the app using SQLite's online backup API, kept for N days
  - `rsure backup now` and `rsure restore <file>`
  - documented off-site copy with rclone (Sure's compose file already shows the pattern)
- **Operations:**
  - `/up` health check
  - structured logs
  - memory and latency measured on your target machine and written in the README, so the "about 30–60 MB idle" estimate gets checked
- **Reverse proxy:** an example for Caddy with automatic TLS on your LAN or Tailscale name.
- **Switch-over:**
  1. Import your Sure data one last time (WS-02).
  2. Run every parity check, which must all be green.
  3. Run both apps side by side for a week: enter data in RSure, keep Sure read-only.
  4. Switch your bookmark, and keep Sure's last backup.

## Done when

- [ ] A fresh machine goes from download to running RSure, with your data, in under 10 minutes following the README.
- [ ] Restoring last night's backup into an empty data directory gives an identical app.
- [ ] The full parity run is green on the final import.
- [ ] Idle memory, and page time for the dashboard and transactions pages, are measured and recorded.
