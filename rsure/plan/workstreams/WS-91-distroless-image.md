# WS-91: Distroless container image (build option)

| | |
|---|---|
| Wave | 3, alongside WS-90. Builds on the packaging already on `main`. |
| Hard deps | WS-90 packaging (`packaging/build-linux`, `Containerfile`, `compose.yml`, `smoke`), `kernel::backup` |
| Owns | `packaging/build-pg-client`, `packaging/Containerfile.distroless`, changes to `packaging/smoke`, `packaging/compose.yml`, `packaging/Containerfile` and `packaging/README.md`, the `healthcheck` and `backup list` subcommands in `crates/app/src/cli.rs`, `kernel::backup::list`, a packaging job in `.github/workflows/rsure.yml` |
| Status | Implemented on x86_64; the Alpine image build and the CI job still need their first real run. Checked against `main` at `035f471` and the distroless README on 2026-12-18. |

## Goal

Offer a second container image built on [distroless](https://github.com/GoogleContainerTools/distroless) `static-debian13`: no shell, no package manager, no libc. It holds the static `rsure` binary, its locales and statically linked PostgreSQL 18 `pg_dump` and `pg_restore`, and nothing else. It keeps every WS-90 guarantee (backup before migrations, nightly dumps, `backup now`, `restore`, `/up` health check, graceful shutdown, non-root user) and passes the same smoke test. The Alpine image stays the default; you pick the variant at build time.

Why: the smallest possible image, nothing for CVE scanners to flag beyond our own code and two pinned C libraries, and no shell for an attacker who gets code execution to land in.

## What WS-90 ships today, and what assumes a shell

| Piece | Today | Needs a shell, busybox or libc? |
|---|---|---|
| Base | `alpine:3.23`, `apk add ca-certificates postgresql18-client`, `adduser -S rsure` | `RUN` at build time only |
| Binary | Static musl, built by `packaging/build-linux`, embeds assets, baseline schema and migrations | No. It runs on any base. |
| Backups | `kernel::backup` spawns `pg_dump` and `pg_restore` from `PATH`, passing credentials as `PG*` variables | No shell, but Alpine's client tools are dynamically linked against musl and libpq |
| Data dir | `/var/lib/rsure`, created and chowned with `mkdir`/`chown` in `RUN` | Build time only |
| Compose health check | `wget -q -O /dev/null http://127.0.0.1:3000/up` | **Yes**: busybox `wget` |
| Smoke test | `podman exec "$app" wget …`, then `sh -ec` with `id`, `test`, `grep`, `wget`, `pg_dump --version`; backups run under `--entrypoint sh` with a `*-manual.dump` glob and `psql` | **Yes**, throughout |
| Operator commands in the README | `podman compose exec rsure rsure backup now` | No: `exec` runs the binary directly |

So three things change: where `pg_dump`/`pg_restore` come from, the compose health check, and the smoke test.

## Base image

Distroless publishes Debian 13 images for amd64 and arm64 (the two targets `build-linux` supports), with `nonroot` and `debug-nonroot` tags, signed with cosign, and supported until a year after Debian 14 ships.

**Decision: `gcr.io/distroless/static-debian13:nonroot`, pinned by digest.** About 2 MiB: CA certificates, tzdata, `/etc/passwd` with `nonroot` (65532), `/tmp`. No glibc, which is fine because everything we put in it is statically linked.

## Static PostgreSQL client tools

Chosen over three alternatives: copying Debian's dynamic `pg_dump` plus its libraries onto `base-debian13` (bigger, pulls Kerberos and LDAP), a backup sidecar (breaks the rule that start-up takes its own backup before pending migrations and refuses to start without one), and a dump writer in Rust (out of proportion).

A new script, `packaging/build-pg-client`, builds `pg_dump` and `pg_restore` as static musl executables in the same environment as `build-linux` (which already needs `musl-tools`), and writes `rsure-pg-client-<target>.tar.gz` next to the binary archive. The Alpine image and the systemd install keep their distribution's client tools; only the distroless image uses this archive.

| Choice | Decision | Why |
|---|---|---|
| Source | `git clone --depth 1` of the PostgreSQL `REL_18_7` tag from GitHub, checked against commit `f5c41f6681c910b3f69951bf6fb97c6d74605d25`; zlib `v1.3.1` checked against `51b7f2abdade71cd9bb0e7a373ef2610ec6f9daf`. `PG_SRC` and `ZLIB_SRC` may point at local trees for offline builds. | GitHub is reachable from every environment we build in; a pinned commit is as strong as a tarball checksum. A git checkout has no pre-generated parser files, so the build needs `bison`, `flex` and `perl`. |
| Compiler | `musl-gcc` (Debian/Ubuntu `musl-tools`) | Matches `build-linux`; no Alpine or container needed |
| zlib | Built static with `musl-gcc` first | Custom-format dumps are gzip-compressed by default. Without zlib, Alpine-made dumps would not restore in the distroless image. |
| Configure | No `--with-ssl` (PostgreSQL 18 has no `--without-ssl`; SSL is off unless asked for), `--without-readline --without-icu --without-zstd --without-lz4 --without-gssapi --without-ldap`, `LDFLAGS_EX=-static` for executables only | RSure's own database connection (sqlx without a TLS feature) cannot use TLS today, so the backup tools need none either. If RSure ever adds TLS, add static OpenSSL here at the same time. |
| What is built | Generated headers, then `libpgport`, `libpgcommon`, `libpq.a` and `fe_utils`, then only the `pg_dump` and `pg_restore` targets. A static `libpq.a` lacks five encoding functions that `libpq.so` exports, so the link aliases them to `libpgcommon`'s `*_private` copies of the same code. | `psql` is never spawned by RSure |
| Check | The script fails if `readelf -lW` shows an `INTERP` header on either tool, then runs each with `--version` and checks for `PostgreSQL) 18.` | Same guard as `build-linux` |
| Updates | Bump the tag and commit for each PostgreSQL 18 minor release and each zlib release, in one place at the top of the script | Dependabot cannot see them; the README's release steps list it |

Limits, written in the README: dumps compressed with zstd or lz4 (never what RSure writes) cannot be restored by this build, and a server reached only over TLS cannot be backed up (RSure itself cannot reach one either).

### `packaging/Containerfile.distroless`

Same idea as today's image: the context is a staging directory with both archives extracted, and the Containerfile only copies, so it builds without network access to package mirrors.

```dockerfile
# static-debian13:nonroot
FROM gcr.io/distroless/static-debian13:nonroot@sha256:…
COPY pg_dump pg_restore /usr/local/bin/
COPY --chown=65532:65532 data /var/lib/rsure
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

- `ENTRYPOINT` and `CMD` stay in exec form, which distroless requires.
- `/var/lib/rsure` must exist and belong to 65532, because distroless has no `RUN`. An empty `data` directory in the staging context, copied with `--chown`, does it; a named volume mounted there takes that ownership on first use.
- `/usr/local/bin` is on distroless's default `PATH`, so `kernel::backup` finds the tools unchanged.

### The user id, for both images

The Alpine image creates `rsure` with `adduser -S`, which picks an unpinned system UID, so a data volume made by one variant would be unwritable by the other. While WS-90 is a preview, pin the Alpine user and group to 65532 too. Then both variants share a `data` volume and switching is a change of image tag. The README gets one line for an older preview volume: `podman unshare chown -R 65532:65532` on its mount point, or start from a new volume.

## Health checks without a shell

A new `rsure healthcheck` subcommand:

- Reads only `RSURE_BIND` (or `bind` from `--config`), not the full config, so it does not need `DATABASE_URL` or `SECRET_KEY_BASE`. A wildcard bind (`0.0.0.0`, `::`) becomes the loopback address of the same family.
- Sends `GET /up` over a plain `tokio::net::TcpStream` with a 2-second timeout and exits 0 on `200`, 1 otherwise. No new dependency.

`compose.yml` uses it for both variants, which also removes the Alpine image's need for busybox `wget`:

```yaml
image: ${RSURE_IMAGE:-localhost/rsure:local}
healthcheck:
  test: ["CMD", "/usr/local/bin/rsure", "healthcheck"]
```

## Backups and restores without a shell

The nightly job, the pre-migration backup and `rsure backup now` need no change. For restores, which today rely on `ls` and a glob:

- `rsure backup list` (backed by a new additive `kernel::backup::list`) prints the dumps under `<data dir>/backups`, newest first, with size and time.
- Restores in Compose run as a one-off container, which also keeps `serve` stopped:

```sh
podman compose -p rsure stop rsure
podman compose -p rsure run --rm --no-deps rsure backup list
podman compose -p rsure run --rm --no-deps rsure restore --replace /var/lib/rsure/backups/rsure-…-manual.dump
podman compose -p rsure start rsure
```

Copying dumps off the host with rclone is unchanged.

## Debugging without a shell

- Build the same Containerfile with `podman build --from gcr.io/distroless/static-debian13:debug-nonroot` (busybox included) and run it in place of the normal image. Never published or used in compose.
- `podman cp`, `podman volume inspect` and `podman logs` work from the host as before.

## Smoke test

`packaging/smoke` never runs a shell inside the app image, so one script checks both variants. `RSURE_IMAGE` picks which (default `localhost/rsure:local`).

| Check today | Without a shell in the app image |
|---|---|
| Wait for `/up` with `podman exec "$app" wget` | `podman exec "$app" /usr/local/bin/rsure healthcheck` |
| `id -u` is not 0 | `podman inspect` of the image's `User`, not `0`/`root` |
| Data dir is writable | Covered by `rsure backup now` succeeding |
| `pg_dump`/`pg_restore --version` say 18 | `podman run --rm --entrypoint pg_dump "$RSURE_IMAGE" --version` (and `pg_restore`), checked on the host |
| Login page and fingerprinted CSS via `wget` | A throwaway `alpine:3.23` container in the same pod runs busybox `wget` against `127.0.0.1:3000` |
| `user create`, `backup now`, `restore --replace` under `--entrypoint sh` with a glob | Separate `podman run --rm` calls of the binary sharing a named volume for `/var/lib/rsure`; the password goes on stdin with `podman run -i`; the file comes from `rsure backup list` |
| Row count with `psql` in the app container | `podman exec "$db" psql -U postgres -d rsure -tAc 'select count(*) from users'` |
| Graceful stop exits 0 | Unchanged |
| (new) No shell | For the distroless variant, `podman run --rm --entrypoint /bin/sh "$RSURE_IMAGE"` must fail |

## Build and CI changes

- **Build:** `build-linux` unchanged. The README adds:

  ```sh
  sudo apt-get install musl-tools bison flex perl   # once
  packaging/build-pg-client
  stage=$(mktemp -d); mkdir "$stage/data"
  tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-$target.tar.gz"
  tar -C "$stage" -xzf "${CARGO_TARGET_DIR:-target}/rsure-pg-client-$target.tar.gz"
  podman build -t localhost/rsure:local-distroless -f packaging/Containerfile.distroless "$stage"
  RSURE_IMAGE=localhost/rsure:local-distroless packaging/smoke
  ```

- **Pinning and updates:** the distroless base and Alpine's `FROM` are pinned by digest with the tag in a comment. A `docker` entry for `/rsure/packaging` in `.github/dependabot.yml` brings base updates as PRs that go through the smoke test.
- **CI job:** a `package` job in `.github/workflows/rsure.yml`, a matrix of `variant: [alpine, distroless]` on `ubuntu-24.04` (x86_64; arm64 on `ubuntu-24.04-arm` once the x86_64 job is stable). It installs `musl-tools bison flex`, adds the musl target, runs `build-linux` (and `build-pg-client` for distroless), builds the image, runs `smoke` and writes the image size to the job summary. It runs on pushes to `main` and on PRs that touch `rsure/packaging/**`, `rsure/crates/app/src/cli.rs` or `rsure/crates/kernel/src/backup.rs`. Publishing images stays with WS-90's release CI.

## Tradeoffs

| | Alpine (default) | Distroless static |
|---|---|---|
| Contents | musl, busybox, apk, PostgreSQL client with its libraries | CA certs, tzdata, `passwd`; our three static executables |
| Shell for an attacker or for you | Yes | No (debug base only when built on purpose) |
| CVE scanner findings | Alpine packages | Distroless base only; scanners cannot see the static zlib and libpq versions, so we track those ourselves |
| Size | Binary plus about 15 MB of Alpine and client packages | Binary plus about 2 MiB base and a few MB of static tools. Measured and recorded in the README. |
| Runtime memory | Same binary | Same |
| Backup TLS and zstd/lz4 dumps | Supported by Alpine's build | Not built (see limits above) |
| Maintenance | `apk` tracks PostgreSQL minors | We bump the pinned PostgreSQL and zlib commits by hand |
| Debugging | `exec sh` | Logs, `podman cp`, the debug build |

## Steps

1. `kernel::backup::list` (additive) and the `rsure healthcheck` and `rsure backup list` subcommands, with tests.
2. `packaging/build-pg-client`; record the tool sizes.
3. `Containerfile.distroless`; pin the Alpine user to 65532; switch `compose.yml` to `rsure healthcheck` and `${RSURE_IMAGE}`.
4. Shell-free `packaging/smoke`, run against both variants.
5. CI `package` job and the Dependabot entry.
6. README: variant choice, the static client tools and their limits, restores with `run --rm`, debugging, the UID note. Update FEATURES.md.

## Done when

- [ ] Both images build from the same `build-linux` archive on x86_64; arm64 follows.
- [ ] `packaging/smoke` passes against both, and fails for distroless if a shell is present or a backup cannot be taken.
- [ ] Start-up with a pending migration writes a pre-migration dump in the distroless image.
- [ ] A dump taken in the Alpine image restores in the distroless one, on the same `data` volume, and the other way round.
- [ ] `compose.yml` health checks pass with either image and no `wget`.
- [ ] Image size and idle memory for both variants are recorded in `packaging/README.md`.
