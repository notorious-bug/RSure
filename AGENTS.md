# Repository guidance

RSure is a Rust rewrite of [Sure](https://github.com/we-promise/sure). The Rust workspace lives in `rsure/`. The Ruby on Rails app at the repository root is the reference for behaviour: read it to see what to port, and don't extend it with new features.

## Working in the repository

- Read [rsure/plan/README.md](rsure/plan/README.md) and [rsure/plan/CONVENTIONS.md](rsure/plan/CONVENTIONS.md) before changing Rust code, then your workstream file in `rsure/plan/workstreams/`. [FEATURES.md](rsure/plan/FEATURES.md) maps every Sure feature to its workstream and status, and [BACKLOG.md](rsure/plan/BACKLOG.md) lists what is deliberately left out.
- Rust code lives in `rsure/crates/`: `kernel` (db, models, money, auth, jobs), `ui` (layouts and design-system templates), one `feat-*` crate per feature, plus `analytics`, `engine-balances`, `market-data`, `provider-core` and the `app` binary. Tools are in `rsure/tools/`, migrations in `rsure/migrations/`, locales in `rsure/locales/` and static assets in `rsure/static/`.
- Respect crate ownership and the allowed dependency graph in CONVENTIONS.md. Change only the crate, static, locale, migration and parity-check paths your workstream owns. Kernel and `ui` changes must be additive and go in small separate PRs.
- Keep business logic in service functions and the feature crate, with thin axum handlers. Keep domain logic out of askama templates.
- Use the `CurrentUser` extractor for the signed-in user and family. Keep `family_id` on every row and in every query.
- Prefer established dependencies already in the workspace. A new dependency needs a strong technical reason.
- Keep changes focused, readable and consistent with nearby code. Comments explain non-obvious intent or constraints, not history; put history in commits and PR descriptions. Update or remove stale comments when you change code.
- When writing or reviewing Rust, follow [BeautifulRust](https://github.com/morganlinton/BeautifulRust) as style guidance. Use `snake_case` for functions and variables and `CamelCase` for types. Never use `unwrap` or `expect` for recoverable errors in non-test code.
- Never commit secrets. Use environment variables and `.env` (copied from `.env.example`) for local configuration.

## Porting rules

- Port behaviour, not Rails structure. Callbacks become explicit calls inside one service function per action, and every entry mutation calls `kernel::sync::request`.
- Keep URLs, HTTP methods, form and query parameter names, DOM structure, ids, CSS classes, `data-*` attributes, Turbo frame ids and translation keys identical to Sure.
- RSure shares Sure's PostgreSQL schema. Never `ALTER`, `DROP` or `RENAME` Sure's tables or columns. New tables are named `rsure_<what>`, and new migrations are named `<timestamp>_ws<id>_<what>.sql`.
- Money, quantities and rates use `rust_decimal::Decimal`, never `f64`. Round with `kernel::money::round`. Never compute "today" from the system clock or SQL `NOW()`; take it from `kernel::period`.
- Port Sure's raw SQL and advisory locks as they are. Do not port AI, provider or backlog code paths unless your workstream says so.
- Do not run `sqlx migrate` or other database setup commands against a database unless the task asks for environment work. Setup is described in [rsure/README.md](rsure/README.md).

## Checks and pull requests

- Run the checks that cover what you changed, from `rsure/` through `devtools/cargo` where the README says to: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test -p <crate>` for the crates you touched. Run `cargo sqlx prepare` and commit the result when you add or change a `query!` macro.
- Port the Sure tests listed in your workstream file, named after the Sure test, using the Sure fixtures. Use `#[sqlx::test]` with `kernel::test_support::fixtures`, `insta` snapshots for pages, and a parity check module in `rsure/tools/parity/src/checks/` for numbers.
- Running the whole workspace test suite is not required before opening a PR; CI runs it. Say in the PR which checks you ran.
- Commits use imperative subjects of at most 72 characters, with the reason in the body where it isn't obvious. Target `main` with small, cohesive changes.
- PRs explain the problem, the resulting behaviour and how it was validated. Link issues, include screenshots for UI changes, and note any migration. Any Sure test you skipped goes in the PR with the reason.

## UI changes

The UI is Sure's: the same Tailwind CSS, design tokens and Stimulus controllers, copied unchanged into `rsure/static/`.

- Use the functional tokens from the design system CSS (`bg-container`, `text-primary`, `border-primary`, `text-destructive`). No raw Tailwind palette classes or hex literals.
- Use the askama macros and components in the `ui` crate, which mirror Sure's `DS::*` components. If one is missing, ask the `ui` owner (WS-01) rather than hand-building it twice.
- Use the `icon` filter, never inline SVG. Use `kernel::i18n::t` for user-facing strings, with Sure's full translation keys.
- Don't change the shared stylesheets without explicit permission.
