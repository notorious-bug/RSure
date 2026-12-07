# RSure

A lightweight, self-hosted personal finance app for a home server: a Rust rewrite of [Sure](https://github.com/we-promise/sure).

> [!IMPORTANT]
> RSure is a fork of [Sure](https://github.com/we-promise/sure), which is itself a community fork of the archived [Maybe Finance](https://github.com/maybe-finance/maybe) project.
> RSure is based on Maybe Finance but is **not affiliated with or endorsed by** Maybe Finance Inc.
> RSure is also an independent project, **not affiliated with or endorsed by** the Sure maintainers.

## What RSure is

RSure rewrites the parts of Sure that one household needs as a single Rust binary:

- One Rust process on top of PostgreSQL, using Sure's own database schema: no Redis, no Sidekiq. A copy of your Sure database works as is, and Sure can run on RSure's database if you want to go back.
- The same UI and design as Sure.
- No AI features.
- Manual data entry first; bank and market-data integrations later.

## Status

Planning. No Rust code has been written yet.

- [Rewrite plan](rsure/plan/README.md): scope, technical decisions, and the workstreams that agents pick up in parallel.
- The Ruby on Rails code at the root of this repository is Sure as of 2026-12-07 (commit `6cc5d94`). It stays as the reference implementation: every workstream ports from it and checks its numbers against it.

## Running the reference app

The Ruby app runs as described in Sure's documentation: [self-hosting with Docker](docs/hosting/docker.md), or locally for development:

```sh
cp .env.local.example .env.local
bin/setup
bin/dev
```

Then open http://localhost:3000. You need the Ruby version in `.ruby-version`, PostgreSQL and Redis.

## Forking and Attribution

You're free to fork RSure under the AGPLv3 license. To stay compliant and avoid trademark issues:

- Include the [AGPLv3 license](LICENSE) (the original is [Maybe Finance's license](https://github.com/maybe-finance/maybe/blob/main/LICENSE)). State clearly in your README that your fork is based on Maybe Finance but is **not affiliated with or endorsed by** Maybe Finance Inc.
- "Maybe" is a trademark of Maybe Finance Inc. Don't use the name or the logo in your fork.

## License and Trademarks

RSure is distributed under the [AGPLv3 license](LICENSE), like Maybe and Sure.

- "Maybe" is a trademark of Maybe Finance, Inc.
- "Sure" refers to the upstream community fork, [we-promise/sure](https://github.com/we-promise/sure).
