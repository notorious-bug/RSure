# RSure workspace

The Rust rewrite of Sure. The plan is in [plan/](plan/README.md); read it before changing anything here.

## Development setup

- Rust stable (see `rust-toolchain.toml`). On Windows, the MSVC toolchain with the Visual Studio Build Tools.
- PostgreSQL 18. With Podman:

  ```sh
  podman run -d --name rsure-pg -e POSTGRES_USER=postgres -e POSTGRES_PASSWORD=postgres \
    -p 5432:5432 -v rsure-pgdata:/var/lib/postgresql docker.io/library/postgres:18
  ```

- `DATABASE_URL` pointing at a database that has the baseline schema loaded, for sqlx's compile-time checked queries. Copy `.env.example` to `.env`. `#[sqlx::test]` creates a fresh database per test on the same server.

## Building and testing on this Windows machine

The antivirus quarantines freshly built test binaries (`*.exe` under `target/`). Build and test in Linux instead, through Podman:

```sh
export DATABASE_URL=postgres://postgres:postgres@localhost:5432/rsure_dev   # your own port
devtools/cargo fmt --check
devtools/cargo clippy --workspace --all-targets -- -D warnings
devtools/cargo test --workspace
```

`devtools/cargo` runs cargo in the `localhost/rsure-dev` image (built from `devtools/Containerfile.dev` on first use). The sources are mounted from the current git worktree, and the build output goes to a Podman volume per worktree (`rsure-target-<folder>`), so no binaries are written to the Windows disk. It reaches PostgreSQL on the host's ports, and starts the `rsure-pg*` containers if the Podman VM restarted and left them stopped.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Copying a Sure database

[Copy and compare a Docker-hosted Sure database](tools/sure-copy/README.md) with
`sure-copy` and `parity`.
