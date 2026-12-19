# Financial parity checks

Run the Rails commands from the repository root and Cargo commands from `rsure/`.
Keep exports outside the repository. Use two copies of the same ledger as described in
[the copy guide](../sure-copy/README.md). Never point test commands at a live ledger.

## Household budgets (WS-22)

Choose a date in an existing household budget. Set `FAMILY_ID` and `TODAY` (YYYY-MM-DD).
Run Rails against the Sure copy.

```sh
bin/rails runner rsure/tools/parity/ruby/ws22_export.rb "$FAMILY_ID" "$TODAY" > /tmp/sure-budget.json
```

Set `SURE_DATABASE_URL` and `RSURE_DATABASE_URL` to the separate copies.

```sh
cargo run -p parity -- --check ws22 --today "$TODAY" --ws22-export /tmp/sure-budget.json
```

This checks the rollover chain and compares the selected period's budgeted, actual
and available amounts by category ID, including the synthetic Uncategorized line.
Differences over one cent, missing lines and mismatched periods fail the check.
Omit `--ws22-export` to check rollover alone. Repeat for other periods.

## Interactive Brokers (WS-31)

Use a disposable Rails test database. The exporter creates a synthetic family, processes
the two bundled Flex statements, and rolls back the transaction. No broker token is needed.

```sh
RAILS_ENV=test bin/rails runner rsure/tools/parity/ruby/ws31_export.rb > /tmp/sure-flex.json
```

Set `DATABASE_URL` to the PostgreSQL test server where Rust may create temporary databases.

```sh
WS31_OUTPUT=/tmp/rsure-flex.json cargo test -p feat-ibkr --test processor fixture_export::
cargo run -p parity -- ws31 /tmp/sure-flex.json /tmp/rsure-flex.json
```

The Rust test also compares all records against the checked-in Rails output in
`fixtures/ws31.json`. To refresh it, regenerate the Rails export from the bundled XML,
review the differences and copy that export to the fixture. The test writes
`WS31_OUTPUT` before asserting equality so a failure can still be investigated.

Both imports use [the same SQL projection](ws31.sql) to read persisted records. The
comparator expects all three fixture accounts. It checks account balances, positions,
trades including fees, cash transactions and historical balances exactly at database
precision. Generated IDs are excluded. The command exits 0 for a match, 1 for differences
and 2 for invalid input. A supervised live-account check remains separate.

## Ledger integration tests

```sh
cargo test -p app --test app transfer_balances::
cargo test -p feat-investments --test web_trades web_trade_lifecycle::
```

The first test recomputes both sides of a transfer. The second posts a buy through
the authenticated route, materializes holdings and balances and checks the portfolio page.
