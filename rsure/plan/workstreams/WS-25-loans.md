# WS-25: Loans

| | |
|---|---|
| Wave | 2 |
| Hard deps | WS-10 (account form and page shell), WS-12 (balances) |
| Owns | `crates/feat-loans/`, `static/js/controllers/loans/`, `locales/loans/`, `tools/parity/src/checks/ws25.rs` |

## Goal

Loans and mortgages with the same amortisation schedule, payoff projection and "what if I pay extra" simulator as Sure.

## In scope

- **Loan accounts:** `loans#new`/`create`/`edit`/`update` on WS-10's account form. Fields:
  - initial balance, down payment, interest rate, rate type (fixed or variable)
  - variable-rate schedule (rate change rows, `loan_rate_changes` controller)
  - term in months, start date, day-count convention (`thirty_360`, …)
  - insurance rate and type, principal-only transfers
- **Loan tabs** registered through `kernel::hooks::AccountTabs`: overview, schedule, payments table, repayment progress, extra repayments.
- **Engine:**
  - `Loan::AmortizationMath`, `AmortizationSchedule`, `RateResolver`
  - `PrincipalPayments`, `PaidBreakdown` (principal vs interest paid, from the account's loan-payment transfers)
  - `PayoffProjection`, `PayoffChart` (`loan_payoff_chart` controller)
  - `Simulator`, `SimulationResult`, `ExtraRepayment`
  - `Insurance`

## Out of scope

Loan insights ("repayment change" generator), provider loans.

## Routes (same as Sure)

```
/loans   new, create, edit, update
```

The tabs render inside `accounts#show`, with any tab-specific params Sure uses.

## Watch out for

- **Interest maths must use `rust_decimal`** with Sure's rounding at each period. A one-cent drift compounds over 360 months.
- **Day-count conventions** change the interest per period. Port every convention Sure supports, each with its tests.
- **Loan payments arrive as transfers** with `kind = loan_payment` (WS-14). `PaidBreakdown` reads them.

## Done when

- [ ] Parity check `ws25`: for each of your loans, the full schedule (date, payment, principal, interest, balance) matches Sure's to the cent, and so does the payoff date.
- [ ] The simulator gives the same savings and payoff date as Sure for the same extra repayment.
- [ ] Every tab matches Sure; the listed tests (including `loan_insurance` and `loan_progress`) are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 3,597 lines of Ruby/ERB to port (24 files), 2 JS/CSS/asset files to copy (25 KB), 18 test files to port (about 7,421 lines).

### Port (Ruby / ERB)
- `app/controllers/`: loans_controller.rb
- `app/helpers/`: loans_helper.rb
- `app/models/`: loan.rb
- `app/models/loan/`: amortization_math.rb, amortization_schedule.rb, extra_repayment.rb, insurance.rb, paid_breakdown.rb, payoff_chart.rb, payoff_projection.rb, principal_payments.rb, rate_resolver.rb, simulation_result.rb, simulator.rb
- `app/views/loans/`: _form.html.erb, _rate_change_field.html.erb, _rate_change_row.html.erb, edit.html.erb, new.html.erb
- `app/views/loans/tabs/`: _extra_repayments.html.erb, _overview.html.erb, _payments_table.html.erb, _repayment_progress.html.erb, _schedule.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: loan_payoff_chart_controller.js, loan_rate_changes_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: loans_controller_locking_test.rb, loans_controller_test.rb
- `test/helpers/`: loans_helper_test.rb
- `test/models/`: loan_insurance_test.rb, loan_progress_test.rb, loan_test.rb
- `test/models/loan/`: amortization_schedule_test.rb, day_count_convention_test.rb, default_convention_baseline_test.rb, extra_repayment_test.rb, paid_breakdown_test.rb, payoff_chart_test.rb, payoff_projection_test.rb, principal_payments_test.rb, schedule_lock_test.rb, simulator_test.rb, variable_rate_schedule_test.rb
- `test/views/loans/`: overview_view_test.rb

### Translations
- `config/locales/views/loans/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Parity `ws25` exists and is wired to the CLI (`--ws25-export`) but needs Sure data and the Rails export; it does not cover the simulator.
- All listed Rust tests pass (`loan_insurance`, `loan_progress` included); visual match with Sure is unchecked.
