# WS-91: Distroless container image (build option)

| | |
|---|---|
| Wave | 3, alongside WS-90. Can start now: it builds on the packaging already on `main`. Planned only, not started. |
| Hard deps | WS-90 packaging (`packaging/build-linux`, `Containerfile`, `compose.yml`, `smoke`), `kernel::backup` |
| Owns | `packaging/Containerfile.distroless`, changes to `packaging/smoke`, `packaging/compose.yml` and `packaging/README.md`, the `healthcheck` and `backup list` subcommands in `crates/app/src/cli.rs`, a packaging job in `.github/workflows/rsure.yml` |
| Status | Plan only. Checked against `main` at `035f471` and the distroless README on 2026-12-18. |

## Goal

Offer a second container image built on [distroless](https://github.com/GoogleContainerTools/distroless): no shell, no package manager, no busybox. It runs the same static `rsure` binary, keeps every WS-90 guarantee (backup before migrations, nightly dumps, `backup now`, `restore`, `/up` health check, graceful shutdown, non-root user), and passes the same smoke test. The Alpine image stays the default. You pick the variant at build time.

Why bother: fewer packages for CVE scanners to flag, no shell for an attacker who gets code execution to land in, and an image whose contents are exactly the binary, its locales and the PostgreSQL client tools.

## What WS-90 ships today, and what assumes a shell

| Piece | Today | Needs a shell or busybox? |
|---|---|---|
| Base | `alpine:3.23`, `apk add ca-certificates postgresql18-client`, `adduser -S rsure` | `RUN` at build time only |
| Binary | Static musl, built by `packaging/build-linux`, embeds assets, baseline schema and migrations | No. It runs on any base. |
| Backups | `kernel::backup` spawns `pg_dump` and `pg_restore` from `PATH`, passing credentials as `PG*` variables | No shell, but it needs the PostgreSQL 18 client binaries and their libraries |
| Data dir | `/var/lib/rsure`, created and chowned with `mkdir`/`chown` in `RUN` | Build time only |
| Compose health check | `wget -q -O /dev/null http://127.0.0.1:3000/up` | **Yes**: busybox `wget` |
| Smoke test | `podman exec "$app" wget …`, then `sh -ec` with `id`, `test`, `grep`, `wget`, `pg_dump --version`; backups run under `--entrypoint sh` with a `*-manual.dump` glob and `psql` | **Yes**, throughout |
| Operator commands in the README | `podman compose exec rsure rsure backup now` | No: `exec` runs the binary directly |

So three things have to change: where `pg_dump`/`pg_restore` come from, the compose health check, and the smoke test. Everything else carries over.

## Base image choice

Distroless publishes Debian 13 images for amd64 and arm64 (the two targets `build-linux` supports), each with `nonroot` and `debug-nonroot` tags, signed with cosign. Debian 13 images are supported until a year after Debian 14 ships.

| Image | Contents | Fits? |
|---|---|---|
| `static-debian13` (~2 MiB) | CA certificates, tzdata, `/etc/passwd` with `nonroot` (65532), `/tmp` | Ideal for the musl binary alone, but has no glibc, so Debian's `pg_dump` cannot run |
| `base-nossl-debian13` | static + glibc | `libpq` links `libssl3`, so `pg_dump` will not load |
| **`base-debian13`** (~20 MiB) | static + glibc + libssl | **Chosen.** Runs Debian's `pg_dump` with only libpq and its compression and auth libraries added |
| `cc-debian13` | base + libgcc/libstdc++ | Nothing here needs them |

**Decision: `gcr.io/distroless/base-debian13:nonroot`, pinned by digest.**

### Where `pg_dump` and `pg_restore` come from

The backup tools must match the server's major version (18). Options considered:

1. **Copy them from `docker.io/library/postgres:18-trixie` (chosen).** It is the image the `db` service already runs, built on Debian 13 like `base-debian13`, so its glibc matches. A build stage collects `pg_dump`, `pg_restore` and the shared libraries they load that the distroless base lacks, and the final stage copies only those. The client and server then come from the same PGDG build.
2. **Build static PostgreSQL 18 client tools with musl** (`--without-readline --without-icu --without-gssapi --without-ldap`, `LDFLAGS=-static`) and use `static-debian13`. This gives the smallest image and no shared-library bookkeeping, but PostgreSQL does not support static builds officially, each minor release means a rebuild of our own, and the compile adds minutes to CI. Kept as a follow-up if image size starts to matter.
3. **Move backups out of the app container** into a sidecar running `postgres:18`. This breaks the WS-90 rule that start-up takes a backup before pending migrations and refuses to start without one, and the systemd path would differ from the container path. Rejected.
4. **Write the dump in Rust.** Reimplementing `pg_dump`'s custom format is out of proportion. Rejected.

The library list is not hard-coded. The collect stage runs `ldd` on both tools, keeps every library the distroless base does not already provide (libpq5, zstd, lz4, zlib and, through PGDG's libpq, Kerberos and LDAP with their dependencies), and copies them into a `/usr/lib/<multiarch>` tree. The smoke test then runs `pg_dump --version` and a real dump and restore in the final image, so a missing library fails CI rather than a nightly backup. The first implementation step records the actual list and size in the README.

`psql` is not copied: RSure never spawns it. The smoke test's row count moves to the `db` container (see below).

### Draft `packaging/Containerfile.distroless`

Same build context as today (the extracted `rsure-<target>.tar.gz`), so `build-linux` does not change:

```dockerfile
# Digests pinned in the real file; tags shown for reading.
# A FROM can only use an ARG declared before the first FROM.
ARG BASE=gcr.io/distroless/base-debian13:nonroot
FROM docker.io/library/postgres:18-trixie AS pgclient
RUN set -eu; bin=/usr/lib/postgresql/18/bin; out=/out; \
    mkdir -p "$out/usr/bin" "$out/var/lib/rsure"; \
    cp "$bin/pg_dump" "$bin/pg_restore" "$out/usr/bin/"; \
    ldd "$bin/pg_dump" "$bin/pg_restore" | awk '/=> \//{print $3}' | sort -u \
      | grep -vE '/(libc|libm|libdl|libpthread|librt|ld-linux[^/]*|libssl|libcrypto)\.so' \
      | xargs -I{} cp --parents -L {} "$out"

FROM ${BASE}
COPY --from=pgclient /out/usr /usr
COPY --from=pgclient --chown=65532:65532 /out/var/lib/rsure /var/lib/rsure
COPY rsure /usr/local/bin/rsure
COPY locales /opt/rsure/locales
ENV RSURE_LOCALES_DIR=/opt/rsure/locales \
    RSURE_DATA_DIR=/var/lib/rsure \
    RSURE_BIND=0.0.0.0:3000
USER 65532:65532
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/rsure"]
CMD ["serve"]
```

Points the implementation must check:

- `libssl3` and `libcrypto` stay the distroless ones; the exclude list keeps the PGDG copies from shadowing them. If the PGDG build needs a newer `libssl3` than distroless ships, copy it instead and note it.
- `ENTRYPOINT` and `CMD` stay in exec (vector) form, which distroless requires.
- `/var/lib/rsure` has to exist and belong to 65532 in the image, because distroless has no `RUN`. An empty directory copied with `--chown` does it; a named volume mounted there inherits that ownership on first use.

### The user id, for both images

The Alpine image creates `rsure` with `adduser -S`, which picks a system UID that is not pinned. A data volume made by one variant would then be unwritable by the other. While WS-90 is still a preview, pin the Alpine user to 65532 as well (`adduser -S -u 65532 -G rsure rsure`, group 65532), so the two variants can share a `data` volume and a switch between them is only a change of image tag. The README gets one line for anyone with an older preview volume: `podman unshare chown -R 65532:65532` on its mount point, or start from a new volume.

## Health checks without a shell

Add a `rsure healthcheck` subcommand:

- It reads only `RSURE_BIND` (or `bind` from `--config`), not the full config, so it does not need `DATABASE_URL` or `SECRET_KEY_BASE` to be valid. A wildcard bind (`0.0.0.0`, `::`) becomes the loopback address of the same family.
- It sends `GET /up` over a plain `tokio::net::TcpStream` with a 2-second timeout and exits 0 on `200`, 1 otherwise. No new dependency: the binary has no HTTP client today and this does not need one.
- Unit test against a test server, plus the smoke test below.

`compose.yml` switches both variants to it:

```yaml
healthcheck:
  test: ["CMD", "/usr/local/bin/rsure", "healthcheck"]
```

This removes the busybox `wget` dependency from the Alpine image too, so both variants share one compose file. The image is chosen with `image: ${RSURE_IMAGE:-localhost/rsure:local}`.

## Backups and restores without a shell

Backups already work: `kernel::backup` runs `pg_dump` and `pg_restore` directly, with no shell between, and `/usr/bin` is on distroless's default `PATH`. The nightly job, the pre-migration backup and `rsure backup now` need no change.

What changes is how an operator finds a file to restore, since there is no `ls` or glob:

- Add `rsure backup list`, which prints the dumps under `<data dir>/backups`, newest first, with size and time. Useful on every install, not only distroless.
- Document restores in Compose as a one-off container, which is also the safe way to keep `serve` stopped:

```sh
podman compose -p rsure stop rsure
podman compose -p rsure run --rm --no-deps rsure backup list
podman compose -p rsure run --rm --no-deps rsure restore --replace /var/lib/rsure/backups/rsure-…-manual.dump
podman compose -p rsure start rsure
```

- Copying dumps off the host is unchanged: rclone reads the volume from the host.

## Debugging without a shell

- `podman exec rsure sh` no longer works. For a look inside, build the same Containerfile with `--build-arg BASE=gcr.io/distroless/base-debian13:debug-nonroot` (distroless's busybox variant) and run it in place of the normal image. The default `BASE` is the pinned `nonroot` digest; the debug image is never published or used in compose.
- `podman cp` and `podman volume inspect` still reach the data and the dumps from the host.
- All diagnostics the app needs are already in its structured logs (`podman logs`).

## Smoke test

Rewrite `packaging/smoke` so it never runs a shell inside the app image. One script then checks both variants; `RSURE_IMAGE` picks which (default `localhost/rsure:local`).

| Check today | Without a shell in the app image |
|---|---|
| Wait for `/up` with `podman exec "$app" wget` | `podman exec "$app" /usr/local/bin/rsure healthcheck` |
| `id -u` is not 0 | `podman inspect -f '{{.Config.User}}'` on the image, and `podman top "$app" uid` |
| Data dir is writable | Covered by `rsure backup now` succeeding |
| `pg_dump`/`pg_restore --version` say 18 | `podman run --rm --entrypoint /usr/bin/pg_dump "$RSURE_IMAGE" --version`, and the same for `pg_restore`, checked with `grep` on the host |
| Login page and fingerprinted CSS via `wget` | A throwaway `docker.io/library/alpine:3.23` container in the same pod runs busybox `wget` against `127.0.0.1:3000`, pinned by digest |
| `user create`, `backup now`, `restore --replace` under `--entrypoint sh` with a glob | Separate `podman run --rm` calls of the binary with a shared named volume for `/var/lib/rsure`; the password goes through `podman run -i` on stdin; the file comes from `rsure backup list` |
| Row count with `psql` in the app container | `podman exec "$db" psql -U postgres -d rsure -tAc 'select count(*) from users'` |
| Graceful stop exits 0 | Unchanged |
| (new) Shell is absent | For the distroless variant, `podman run --rm --entrypoint /bin/sh "$RSURE_IMAGE"` must fail |

## Build and CI changes

- **Build:** no change to `build-linux`. The README's build block gains one line for the second variant:

  ```sh
  podman build -t localhost/rsure:local-distroless -f packaging/Containerfile.distroless "$stage"
  RSURE_IMAGE=localhost/rsure:local-distroless packaging/smoke
  ```

- **Pinning and updates:** both `FROM` lines in `Containerfile.distroless` (and Alpine's in `Containerfile`) are pinned by digest with the tag in a comment. Add a `docker` ecosystem entry for `/rsure/packaging` to `.github/dependabot.yml`, so base-image updates (distroless rebuilds for Debian security fixes, PostgreSQL 18 minor releases) arrive as PRs and go through the smoke test.
- **Verification:** before building, `cosign verify` the distroless digest with the keyless identity the distroless README gives. Done in CI only, where `cosign` can be installed from its release; local builds rely on the digest pin.
- **CI job:** add a `package` job to `.github/workflows/rsure.yml`, after the existing `rsure` job, with a matrix of `variant: [alpine, distroless]` × `runner: [ubuntu-24.04, ubuntu-24.04-arm]`. Each runs `build-linux` (inside the dev image, as the other jobs do), builds the image for its variant, runs `smoke`, and records image size and idle memory in the job summary. It runs on pushes to `main` and on PRs that touch `rsure/packaging/**`, `crates/app/src/cli.rs` or `crates/kernel/src/backup.rs`, to keep PR time down. Publishing images to a registry stays with WS-90's release CI and is out of scope here.

## Tradeoffs

| | Alpine (default) | Distroless |
|---|---|---|
| Packages in the image | musl, busybox, apk, PostgreSQL client and its deps | glibc, libssl, CA certs, tzdata, plus `pg_dump`/`pg_restore` and their libraries |
| Shell for an attacker or for you | Yes | No (debug tag only when built on purpose) |
| CVE scanner noise | Higher; busybox and apk show up | Lower; tracks Debian security fixes |
| Size | About 70 MB (estimate: binary plus client tools) | Estimated similar or a little larger, because Debian's libpq pulls Kerberos and LDAP libraries. Measure it in step 2 |
| Runtime memory | Same binary, same PSS | Same. Library choice only affects `pg_dump` while it runs |
| Debugging | `exec sh` | Logs, `podman cp`, the debug build |
| Maintenance | `apk` picks the client version | We own the copy of client libraries; the smoke test is the guard |
| Base support window | Alpine 3.23 to its EOL | Debian 13, until a year after Debian 14 |

The honest summary: on size, distroless does not win here, because the binary is already static and Alpine is small. It wins on attack surface and on what a scanner reports. If size becomes the goal, option 2 (static client tools on `static-debian13`) is the route.

## Steps

1. `rsure healthcheck` and `rsure backup list`, with tests (a new additive `kernel::backup::list` function in its own small `kernel` PR, then the subcommands in `app`).
2. `Containerfile.distroless` with the collect stage; record the copied libraries and image size.
3. Pin the Alpine user to UID 65532; switch `compose.yml` to `rsure healthcheck` and `${RSURE_IMAGE}`.
4. Shell-free `packaging/smoke`, run against both variants.
5. CI `package` job and the Dependabot entry.
6. README: variant choice, restores with `run --rm`, debugging, the UID note for old preview volumes. Update FEATURES.md.

## Done when

- [ ] Both images build from the same `build-linux` archive on x86_64 and arm64.
- [ ] `packaging/smoke` passes against both, and fails for distroless if a shell is present or `pg_dump` cannot load.
- [ ] Start-up with a pending migration writes a pre-migration dump in the distroless image.
- [ ] A dump taken in one variant restores in the other, on the same `data` volume.
- [ ] `compose.yml` health checks pass with either image and no `wget`.
- [ ] Image size, copied library list and idle memory for both variants are recorded in `packaging/README.md`.
