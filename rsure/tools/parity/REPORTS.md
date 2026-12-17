# Checking report parity

Run Sure and RSure on separate copies of the same ledger. Use the same date,
locale, currency, time zone, report preferences and preview settings. Sign in
to the corresponding family in each app. Keep the captures outside Git.

For each of `monthly`, `quarterly`, `ytd`, `last_6_months` and `all_time`,
replace PERIOD below with the period name. Save the original HTTP responses
in separate Sure and RSure directories. Use the HTML response before Stimulus
runs so client-side formatting and chart drawing do not affect the comparison.

| Request | Filename |
| --- | --- |
| `/reports?period_type=PERIOD` | `PERIOD.html` |
| `/reports/print?period_type=PERIOD` | `PERIOD-print.html` |
| `/reports/export_transactions.csv?period_type=PERIOD` | `PERIOD.csv` |

From the Rust workspace in the development container, with the two directories
mounted read-only, run

```sh
cargo run --locked -p parity -- reports /captures/sure /captures/rsure
```

The check compares section order, numeric text in each section and CSV lines.
It includes non-AI monthly trends and rejects missing files or pages with
no figures. Use a ledger with activity. Check the empty state, interactive
controls, charts and visual layout separately. Failure messages identify the
file and section without printing the underlying financial data.

Sure ranks the largest expenses only by converted amount. Rows tied on amount
may appear in a different order. The check compares all figures within each
tied group and still fails if a row is missing or moves across amount groups.
