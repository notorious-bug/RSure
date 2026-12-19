# WS-23: Recurring transactions and bills

| | |
|---|---|
| Wave | 2. It's the largest workstream (~12k lines): split into two agents, see below. |
| Hard deps | WS-11 (entry service and transaction rows), WS-12 (cash on hand for the paycheck view) |
| Owns | `crates/feat-recurring/`, `static/js/controllers/recurring/`, `locales/bills/`, `locales/recurring_*/`, `tools/parity/src/checks/ws23.rs` |

## Goal

Know what's coming: recurring series (detected or entered by hand), their expected occurrences, which real transactions paid them, and the bills views (list, calendar, history, paycheck).

## Split for two agents

- **WS-23a: engine, no UI.** Owns `src/engine/`. Everything under `models/recurring_transaction/` plus the occurrence, allocation, rejection, price-change and recurrence-rule models and the three jobs.
- **WS-23b: pages.** Owns `src/web/` and `templates/`. Every controller and view below.

Agree the engine's public API in the first days. Until it exists, WS-23b renders from fixture rows.

## In scope

**Engine (WS-23a):**
- **Recurrence:** recurrence rules, `Schedule` and `FrequencyPreset`, weekend adjustment, end modes (never, on a date, after N), trial end and renewal dates.
- **Detection** (`Identifier`, `Classifier`): heuristic only. It finds repeating transactions by merchant or name, amount tolerance (`amount_tolerance_pct`) and interval. The classifier is a keyword list (subscriptions and so on), not AI. It produces candidate series that you confirm or dismiss.
- **Occurrence generation** (`OccurrenceGenerator`, `GenerateRecurringOccurrencesJob`, daily at 05:30 in Sure's cron): keeps a rolling window of expected occurrences.
- **Matching and allocation** (`Matcher`, `Allocator`): on `hooks::EntryChanged` and `FamilySynced`, match new transactions to due occurrences within `match_days_early` and `match_days_late`, write `recurring_allocations`, and mark occurrences paid, partial or overdue. Rejections are stored (`recurring_match_rejections`).
- **Supporting pieces:**
  - `PriceChangeDetector` (`recurring_price_changes`)
  - `HistoryBackfiller` (`BackfillRecurringHistoryJob`)
  - `Cleaner`
  - `PaycheckPlanner`, which splits upcoming bills across pay periods using income series and cash on hand from WS-12
  - `DeclaredBill`

**Pages (WS-23b):**
- **Recurring transactions:**
  - `index`, `new`/`create`, `edit`/`update`, `destroy`
  - `identify`, `cleanup`, `update_settings`
  - per series: `toggle_status`, `confirm`, `dismiss`
- **Bills:**
  - `index`, the "all", calendar, history and paycheck views, `show` (drawer)
  - `detect`, `reset_feed_token`
- **Bills feed:** `GET /bills_feed/:token.ics`, a calendar feed of upcoming bills protected by a token. Subscribe to it from your phone's calendar on your network.
- **Occurrences:**
  - `show`, `mark_paid`, `skip`, `reopen`, `snooze`, `override_amount`
  - allocations `create`
  - `recurring_allocations` `destroy`, `confirm` and `reject`
- **`mark_as_recurring`** on transactions and transfers (`POST /transactions/:id/mark_as_recurring`, `POST /transfers/:id/mark_as_recurring`). These handlers live in your crate.

## Out of scope

- Everything AI: `bills/ai_reviews`, `bills/smart_configurations`, `recurring_transactions/smart_fills`, `RecurringTransaction::Suggestion`, `_ai_prompts`
- Bill insights generators
- Push and email notifications for upcoming bills (`notify_days_before` stays stored but unused)

## Routes (same as Sure)

```
/recurring_transactions   index, new, create, edit, update, destroy
                          + POST identify, POST cleanup, PATCH update_settings
                          + POST :id/toggle_status, POST :id/confirm, POST :id/dismiss
/bills                    index, show + POST detect, POST reset_feed_token (+ the all/calendar/history/paycheck views as Sure routes them)
GET  /bills_feed/:token   (ics)
/recurring_occurrences/:id   show + POST mark_paid, POST skip, POST reopen, PATCH snooze, PATCH override_amount
POST /recurring_occurrences/:id/allocations
/recurring_allocations/:id   DELETE + POST confirm, POST reject
POST /transactions/:id/mark_as_recurring
POST /transfers/:id/mark_as_recurring
```

## Watch out for

- **This area is new and changing fast in Sure** (migrations from late 2026). Pin the behaviour to the tests at the snapshot date; don't chase newer upstream changes mid-port.
- **`recurring_transactions` has 54 columns.** Several of them (`dedup_scope`, `matcher_hints`, `holiday_calendar`) matter to matching; read the matcher tests before the model.

## Done when

- [ ] Parity check `ws23`: on the copy of your data, the generated occurrences for the next 90 days, plus every existing allocation re-derived from history, match Sure's.
- [ ] Detection proposes the same candidate series as Sure's `identify` on your data.
- [ ] Every bills view matches Sure; the ICS feed imports into a calendar app.
- [ ] The listed tests are ported and pass. Skip the AI-only ones and list them in the PR.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 12,303 lines of Ruby/ERB to port (79 files), 1 JS/CSS/asset files to copy (1 KB), 31 test files to port (about 18,099 lines).

### Port (Ruby / ERB)
- `app/controllers/`: bills_controller.rb, bills_feeds_controller.rb, recurring_allocations_controller.rb, recurring_occurrences_controller.rb, recurring_transactions_controller.rb
- `app/controllers/api/v1/`: recurring_transactions_controller.rb
- `app/controllers/concerns/`: recurring_feature_guardable.rb
- `app/controllers/recurring_transactions/`: smart_fills_controller.rb
- `app/helpers/`: bills_helper.rb, recurring_transactions_helper.rb
- `app/jobs/`: backfill_recurring_history_job.rb, generate_recurring_occurrences_job.rb, identify_recurring_transactions_job.rb
- `app/models/`: recurrence_rule.rb, recurring_allocation.rb, recurring_match_rejection.rb, recurring_occurrence.rb, recurring_price_change.rb, recurring_transaction.rb
- `app/models/recurring_transaction/`: allocator.rb, classifier.rb, cleaner.rb, declared_bill.rb, frequency_preset.rb, history_backfiller.rb, identifier.rb, matcher.rb, occurrence_generator.rb, paycheck_planner.rb, pipeline.rb, price_change_detector.rb, schedule.rb, search.rb
- `app/views/api/v1/recurring_transactions/`: _recurring_transaction.json.jbuilder, index.json.jbuilder, show.json.jbuilder
- `app/views/bills/`: _calendar_chip.html.erb, _cancelled_notice.html.erb, _detail.html.erb, _month_pulse.html.erb, _notice.html.erb, _occurrence.html.erb, _occurrence_section.html.erb, _pay_period_marker.html.erb, _paycheck_bridge.html.erb, _paycheck_income.html.erb, _paycheck_item.html.erb, _paycheck_period.html.erb, _paycheck_shortfall.html.erb, _row_action.html.erb, _series_avatar.html.erb, _series_menu.html.erb, _state_chips.html.erb, _summary.html.erb, _view_switcher.html.erb, all.html.erb, calendar.html.erb, drawer.html.erb, history.html.erb, index.html.erb, paycheck.html.erb
- `app/views/recurring_occurrences/`: _candidate.html.erb, show.html.erb
- `app/views/recurring_transactions/`: _covered_warning.html.erb, _empty.html.erb, _form.html.erb, _pay_action.html.erb, _pay_link.html.erb, _picker_row.html.erb, _projected_transaction.html.erb, _suggested_series.html.erb, edit.html.erb, index.html.erb, new.html.erb, pick_entry.html.erb
- `app/views/recurring_transactions/smart_fills/`: _result.html.erb, show.html.erb
- `app/views/transactions/`: _mark_recurring.html.erb
- `lib/tasks/`: recurring_bills.rake

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: frequency_fields_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: bills_controller_test.rb, bills_feeds_controller_test.rb, recurring_allocations_controller_test.rb, recurring_occurrences_controller_test.rb, recurring_transactions_controller_test.rb, recurring_transactions_localization_test.rb
- `test/controllers/api/v1/`: recurring_transactions_controller_test.rb
- `test/controllers/recurring_transactions/`: smart_fills_controller_test.rb
- `test/helpers/`: bills_helper_test.rb, recurring_transactions_helper_test.rb
- `test/jobs/`: backfill_recurring_history_job_test.rb, generate_recurring_occurrences_job_test.rb, identify_recurring_transactions_job_test.rb
- `test/models/`: recurring_occurrence_test.rb, recurring_price_change_test.rb, recurring_transaction_amount_edit_test.rb, recurring_transaction_test.rb
- `test/models/recurring_transaction/`: allocator_concurrency_test.rb, allocator_test.rb, declared_bill_test.rb, frequency_preset_test.rb, history_backfiller_test.rb, identifier_test.rb, matcher_test.rb, occurrence_generator_test.rb, paycheck_planner_test.rb, pipeline_test.rb, price_change_detector_test.rb, schedule_test.rb, search_test.rb, transfer_series_pipeline_test.rb

### Translations
- `config/locales/views/bills/` (all languages)
- `config/locales/views/recurring_allocations/` (all languages)
- `config/locales/views/recurring_occurrences/` (all languages)
- `config/locales/views/recurring_transactions/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Items 1 to 3 need Sure data, the Rails app and a calendar app. The `ws23` check covers occurrences and allocations but cannot find unlinked entries.
- 17 `#[ignore]`d tests (15 in `recurring_transaction_test`, 2 in `cleaner_test`) are empty stubs marked 'needs Identifier/Cleaner'; both now exist, so these should be ported.
- Check how `/bills_feed/{token}` handles a `.ics` suffix.
