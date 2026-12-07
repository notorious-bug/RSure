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

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
