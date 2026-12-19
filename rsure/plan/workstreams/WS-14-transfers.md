# WS-14: Transfers and transfer matching

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00, WS-01. Uses WS-11's entry service functions; until they merge, write rows through `kernel::models` behind one internal function you swap later. |
| Owns | `crates/feat-transfers/`, `static/js/controllers/transfers/`, `locales/transfers/`, `locales/transfer_matches/`, `locales/auto_matches/` |

## Goal

Money moving between your own accounts is recorded as one transfer (two linked transactions), shown and excluded from income and spending, exactly as Sure does.

## In scope

- **`Transfer::Creator`.**
  - Creates the outflow and inflow transactions with the right `kind`: funds_movement, cc_payment for credit-card destinations, loan_payment for loans, investment_contribution for investment accounts (`Transfer::InvestmentKindReconciler`).
  - Converts the inflow amount with `kernel::fx` when currencies differ.
- **Transfer pages:** `new`/`create`/`show`/`update`/`destroy`, plus `PATCH /transfers/:id/tags`. `mark_as_recurring` belongs to WS-23.
- **Manual matching:** `transfer_match` on a transaction (`new`/`create`/`destroy`) links two existing transactions as a transfer.
- **Automatic matching.**
  - `Transfer::Matcher`, `Family::AutoTransferMatchable` and `Transfer::PendingMatch`: after a family sync, propose matches between accounts (same amount within the date window and FX rules).
  - Respect `families.auto_match_transfers_disabled`.
  - Run as `AutoMatchTransfersJob` on `hooks::FamilySynced`.
- **Review pending matches:** the `auto_matches` index with bulk select (`auto_match_bulk_select_controller`), confirm and reject. Rejected pairs go to `rejected_transfers` and are never proposed again.

## Out of scope

Transfers involving provider-synced duplicates, `pending_duplicate_merges`, crypto accounts.

## Routes (same as Sure)

```
/transfers                       new, create, show, update, destroy
PATCH  /transfers/:id/tags
GET    /transactions/:id/transfer_match/new
POST   /transactions/:id/transfer_match
DELETE /transactions/:id/transfer_match
GET    /auto_matches              index (+ the member/collection actions in Sure's routes)
```

## Contracts

- **Provides:** `create_transfer(...)` and `is_transfer(transaction)` for WS-15 (excluding transfers from income statements uses `transactions.kind` and `transfer_id`).
- **Uses:** WS-11 entry service functions, `kernel::fx`, `hooks::FamilySynced`.

## Watch out for

- Deleting a transfer must turn both sides back into normal transactions or delete them; do whatever Sure's `destroy` does.
- **Loan payments:** Sure has `loans.principal_only_transfers`, which changes how a payment splits into principal and interest. Port the tests; coordinate with WS-25.

## Done when

- [ ] You can create a transfer between two accounts in different currencies; both balances update; the transfer shows on both accounts' activity and not in spending.
- [ ] Auto-matching proposes the same pairs as Sure on the copy of your data; reject and confirm work.
- [x] The listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 3,415 lines of Ruby/ERB to port (24 files), 3 JS/CSS/asset files to copy (3 KB), 13 test files to port (about 5,491 lines).

### Port (Ruby / ERB)
- `app/controllers/`: auto_matches_controller.rb, transfer_matches_controller.rb, transfers_controller.rb
- `app/helpers/`: auto_matches_helper.rb
- `app/jobs/`: auto_match_transfers_job.rb
- `app/models/`: rejected_transfer.rb, transfer.rb
- `app/models/family/`: auto_transfer_matchable.rb
- `app/models/transfer/`: creator.rb, investment_kind_reconciler.rb, matcher.rb, pending_match.rb, search.rb
- `app/views/auto_matches/`: _pending_transfer.html.erb, index.html.erb
- `app/views/transactions/`: _transfer_match.html.erb
- `app/views/transfer_matches/`: _matching_fields.html.erb, new.html.erb
- `app/views/transfers/`: _account_links.html.erb, _form.html.erb, new.html.erb, reject.turbo_stream.erb, show.html.erb, update.turbo_stream.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: auto_match_bulk_select_controller.js, transfer_form_controller.js, transfer_match_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: auto_matches_controller_test.rb, transfer_matches_controller_test.rb, transfers_controller_concurrency_test.rb, transfers_controller_test.rb
- `test/helpers/`: auto_matches_helper_test.rb
- `test/jobs/`: auto_match_transfers_job_test.rb
- `test/models/`: transfer_test.rb
- `test/models/family/`: auto_transfer_matchable_test.rb
- `test/models/transfer/`: creator_test.rb, investment_kind_reconciler_test.rb, matcher_test.rb, pending_match_test.rb, search_test.rb

### Translations
- `config/locales/views/auto_matches/` (all languages)
- `config/locales/views/transfer_matches/` (all languages)
- `config/locales/views/transfers/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Item 1: FX creation and spending exclusion are tested, but no end-to-end test of both balances changing.
- Item 2: reject and confirm work; same-pairs-as-Sure needs real data.
- 26 tests are ignored with reasons (single-user rules, Wise/Plaid adapters, one loan-payment test waiting on WS-12/WS-25).
