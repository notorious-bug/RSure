# WS-48: Rules, rule groups, conditions, actions and rule runs

| | |
|---|---|
| Wave | 5 (v2) |
| Hard deps | WS-11 (entries), WS-13 (categories, tags, merchants), WS-14 (transfers). All merged. |
| Owns | `crates/feat-rules/`, `static/js/controllers/rules/`, `locales/rules/`, `locales/rule_groups/`, `tools/parity/src/checks/ws48.rs` |

## Goal

Rules rewrite your transactions the way Sure's do: "if the name contains X then set the category to Y", run in order from top to bottom, on demand, after every sync and right after you edit a transaction. A copy of a Sure database with rules opens in RSure, lists the same rules in the same order and, when run, leaves the same transactions in the same state.

## In scope

- **Rules page** (`/rules`): rules and rule groups as one ordered list with drag and drop, the search and filter bar, the on/off switch per rule, the "recent runs" table with pagination, apply one rule, apply all, delete all.
- **Rule form** (new, edit): name, group (existing or new), conditions with `and` and `or` groups (one level), actions, effective date, "stop processing", "apply immediately". Nested attributes as Sure posts them (`rule[conditions_attributes][0][sub_conditions_attributes][1][value]`).
- **Rule groups** (`rule_groups`): new, edit, delete (rules stay, ungrouped), reorder the rules of a group, switch every rule of a group on or off.
- **Conditions** (`Rule::ConditionFilter::*`), each producing SQL over the family's visible transactions: name, amount, type, merchant, category, tag, details (the `extra` JSON), additional detail (key=value in `extra`), notes, account. Operators: contains, does not contain, starts with, ends with, matches regex, equals, not equals, is empty, is not empty, and the number comparisons. Whitespace normalisation, `IS DISTINCT FROM` and the Plaid-aware name equality are ported as written.
- **Regex safety** (`Rule::SafeRegex`): 200 character limit, no back-references, a probe at save, and a statement timeout while a rule runs.
- **Actions** (`Rule::ActionExecutor::*`): set category, add tags, set merchant, set name, set notes, append to notes, exclude from budgeting and reports, set investment activity label, set as transfer or payment. Each respects `locked_attributes` unless the run ignores locks, and records a `data_enrichments` row with source `rule`, as Sure's `Enrichable#enrich_attribute` does.
- **Runner** (`Rule::Runner`): rules top to bottom, "top rule wins" per attribute, `stop_processing`, the active rules above a single rule run first, the transaction-id restriction of "apply immediately", one run per family at a time (advisory lock), a `rule_runs` row per executed rule with the queued, processed and modified counts, failures recorded on the run.
- **Layout** (`Rule::Layout`): groups and rules share one position sequence; moving a rule into or out of a group places it right after the group. Position writes take the family's advisory lock (`kernel::db::lock_namespace::RULE_POSITION`).
- **Jobs** on `rsure_jobs`: `ApplyRulesJob` (after a family sync, as the `FamilySynced` hook does), `ApplyAllRulesJob`, `RuleJob`, `ApplyImmediateRulesJob`, each retrying while another run holds the family lock.
- **Immediate rules**: after a transaction is created or edited by the person (`EntryChanged` hook), the "apply immediately" rules run on that transaction. Merchant merges and conversions call `replace_merchant_references` so rules keep pointing at the surviving merchant.
- **Quick Categorize** (`Rule.create_from_grouping`) is exposed as a service function for WS-46.

## Out of scope

- AI actions (`auto_categorize`, `auto_detect_merchants`), the Bayes classifier action (`bayes_categorize`) and `fill_similar_merchants` (merchant detection): backlog. They stay valid `action_type` values so a copied Sure database loads, edits and runs: such an action changes nothing and counts nothing, as Sure's does with no provider, and it is not offered for new actions.
- `send_email_notification` and the notification baselines (`NotificationDelivery`, `RuleEmailNotificationJob`, `rule_notification_mailer`): they need email delivery (WS-40). The action is handled like the inert ones above until then; switching a rule on seeds no baseline.
- `split_transaction` (the split builder, `Rule::ActionExecutor::SplitTransaction`, `rule/actions/_split_*`, `split_action_controller.js`): needs splits (WS-45, running in parallel). Handled like the inert actions until WS-45 merges.
- Rule CSV import (`RuleImport`, `rule_imports`): with the other imports in v3.
- The rules API (`api/v1/rules`, `rule_runs`, `rule_runs/progress`) and `RuleRun::AiProgress`: with the mobile API in v3.
- The "create a rule" prompt after categorising (`rules/_category_rule_cta`, `rule_prompt_settings`): needs the user preference WS-16 does not have. The link `/rules/new?name=…&action_type=…&action_value=…` it builds does work.
- Account sharing and roles: one user per family in v1; the "accessible by the current user" filters are dropped, and merchants are the family's.

## Routes (same as Sure)

```
GET    /rules                         index (?runs_page=, ?q= and the filter params are read by the page script)
GET    /rules/new                     new (?resource_type=, ?name=, ?merchant_id=, ?action_type=, ?action_value=)
POST   /rules                         create
GET    /rules/:id/edit                edit
PATCH  /rules/:id                     update (PUT too)
DELETE /rules/:id                     destroy
GET    /rules/:id/confirm             confirm applying one rule
POST   /rules/:id/apply               apply one rule (activates it, runs with attribute locks ignored)
DELETE /rules/destroy_all             delete every rule and group
PATCH  /rules/reorder                 order the top-level items (items[])
GET    /rules/confirm_all             confirm applying every rule
POST   /rules/apply_all               apply every rule
POST   /rules/clear_ai_cache          not ported (AI)
GET    /rule_groups/new               new
POST   /rule_groups                   create
GET    /rule_groups/:id/edit          edit
PATCH  /rule_groups/:id               update (PUT too)
DELETE /rule_groups/:id               destroy
PATCH  /rule_groups/:id/reorder       order the rules of the group (rule_ids[])
PATCH  /rule_groups/:id/activation    switch every rule of the group (active=true|false)
```

## Contracts

- **Provides:** `feat_rules::apply_immediately_later(db, family_id, transaction_ids)`, `feat_rules::replace_merchant_references(...)` and `feat_rules::create_from_grouping(...)`, with the same behaviour as Sure's `Rule` class methods, for WS-13, WS-46 and any feature that changes transactions on a person's behalf.
- **Uses:** `kernel::jobs`, `kernel::hooks` (`FamilySynced`, `EntryChanged`), `kernel::db::advisory_xact_lock`, `feat_transfers::creator` (set as transfer or payment), `ui` (DS components, forms), `kernel::i18n`.

## Watch out for

- **Rules rewrite data.** Every executor works on the transaction ids the rule matched when its turn started, not on a re-evaluated scope, so an action that changes a matched field (the name) does not hide the transaction from the actions after it.
- **Locks.** `locked_attributes` lives on `transactions` for category, tags, merchant and investment activity label, and on `entries` for name, notes and excluded. A user's edit locks the attribute; a rule respects that unless the run was started with "apply rule" or "apply all" (those ignore locks).
- **Tags are a set.** The tag action merges, never replaces, and two runs in a row change nothing.
- **Notes.** "Set notes" and "append to notes" in one rule are rejected; the append only adds a line the notes do not already hold, so a nightly run converges.
- **Regex.** The pattern runs inside PostgreSQL (`~*`), under a statement timeout, and a timeout fails that rule's run only.
- **No `NOW()`.** None of this needs today's date. `executed_at` and the `updated_at` columns come from the clock the caller passes in, as everywhere else.

## Done when

- [ ] `/rules` lists a copy of your Sure rules and groups in Sure's order, with the same names, conditions and actions.
- [ ] Applying all rules on a copy of your database leaves the same category, merchant, tags, name, notes and exclusion on every transaction as Sure does (parity check `ws48`).
- [x] The listed tests are ported and pass, except the ones named in the PR.
- [x] Creating, editing, ordering, grouping, switching and deleting rules works as in Sure.

## Sure source map

**Size:** about 4,300 lines of Ruby in `app/models/rule*` and the two controllers, about 1,100 lines of ERB, about 800 lines of Stimulus, about 9,000 lines of tests.

### Port (Ruby / ERB)
- `app/controllers/`: rules_controller.rb, rule_groups_controller.rb
- `app/jobs/`: apply_all_rules_job.rb, apply_immediate_rules_job.rb, apply_rules_job.rb, rule_job.rb
- `app/models/`: rule.rb, rule_group.rb, rule_run.rb
- `app/models/rule/`: action.rb, action_executor.rb, condition.rb, condition_filter.rb, layout.rb, list_filter.rb, registry.rb, runner.rb, safe_regex.rb, search.rb
- `app/models/rule/action_executor/`: set_transaction_category.rb, set_transaction_tags.rb, set_transaction_merchant.rb, set_transaction_name.rb, set_transaction_notes.rb, append_transaction_notes.rb, exclude_transaction.rb, set_investment_activity_label.rb, set_as_transfer_or_payment.rb
- `app/models/rule/condition_filter/`: all ten
- `app/models/rule/registry/transaction_resource.rb`
- `app/views/rules/`, `app/views/rule_groups/`, `app/views/rule/conditions/`, `app/views/rule/actions/_action.html.erb`
- `app/helpers/`: `rule_filters` (the filter bar's data)

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: rules_controller.js, rules_filter_controller.js, rule/conditions_controller.js, rule/actions_controller.js (the split controller waits for WS-45)

### Tests to port (behaviour oracle)
- `test/models/`: rule_test.rb, rule_group_test.rb, rule_run_test.rb, rule_position_concurrency_test.rb
- `test/models/rule/`: condition_test.rb, condition_regex_test.rb, safe_regex_test.rb, regex_execution_test.rb, layout_test.rb, list_filter_test.rb, runner_test.rb, action_test.rb, search_test.rb
- `test/models/rule/condition_filter/`: text_operators_test.rb, transaction_name_test.rb, transaction_category_test.rb, transaction_additional_detail_test.rb
- `test/models/rule/action_executor/`: set_transaction_category_test.rb
- `test/models/rule/registry/`: transaction_resource_test.rb
- `test/controllers/`: rules_controller_test.rb, rule_groups_controller_test.rb
- `test/jobs/`: apply_all_rules_job_test.rb, apply_immediate_rules_job_test.rb, apply_rules_job_test.rb, rule_job_test.rb

Not ported with their features: the notification baseline tests, `send_email_notification_test.rb`, the split tests, `auto_categorize_test.rb`, `auto_detect_merchants_test.rb`, `rule_import_test.rb`.

### Translations
- `config/locales/views/rules/` and `config/locales/views/rule_groups/` (all languages), copied unchanged to `locales/rules/` and `locales/rule_groups/`. The model locales (`locales/models/rule*`) were already copied.
