# RSure v2: accounts, security, planning and rules

Plan only. Nothing here is built. v2 starts after v1 is cut over (WS-90) and covers the backlog items that stay inside one self-hosted web app. Platform, integrations and import/export are in [v3](../v3/README.md).

Same rules as v1: Sure is the source of truth (see [README.md](../README.md)), no AI, Sure's schema unchanged, and each workstream follows [CONVENTIONS.md](../CONVENTIONS.md). Workstream files are written when a workstream is picked up, in the format of [workstreams/](../workstreams/).

## Scope of v2

| Area | In v2 |
|---|---|
| Accounts and security | Email delivery, password reset, email confirmation, 2FA (TOTP), passkeys, SSO (OIDC, SAML), household members, invitations, invite codes, roles, account sharing |
| Accounts and entries | Crypto accounts, splits, attachments, bulk categorise wizard, account statements |
| Planning | Goals and pledges, the Plan hub, insights feed (with loan insights), per-user budgets and budget shares, bill reminders by email |
| Rules | Rules, rule groups, conditions, actions, rule runs |
| Settings | Debug logs page, background jobs page, guides |

Not in v2: anything in [v3](../v3/README.md), AI ([BACKLOG.md](../BACKLOG.md)), and the hosted-service features listed as Never.

## Decisions to confirm before starting

| Topic | Proposal | Why |
|---|---|---|
| Email | SMTP through one small crate (`lettre`), configured by environment variables; no provider SDKs | Password reset, confirmation and bill reminders all need it. Without SMTP configured, those screens stay hidden and the CLI reset from v1 remains. |
| File storage | Local directory on disk (`RSURE_STORAGE_DIR`), included in backups. Sure's `active_storage_*` tables are read and written so a Sure copy keeps its files. | Attachments and statements need it. No S3 at home. |
| PDF parsing | Decide when WS-47 starts: reuse a Rust PDF text crate, or keep Sure's behaviour minimal (upload, store, manual match) | Statements are the only feature that needs it |
| Multi-user | v1 stays one user per instance until WS-43 merges. After that every query must respect the family tenancy and sharing rules Sure already has. | Sharing is the riskiest change in v2 |
| Rules engine | Port Sure's behaviour exactly, apply on create and by manual run, as a background job on `rsure_jobs` | Rules rewrite data, so parity matters more than speed |

## Workstreams

| ID | Workstream | Hard deps | Sure source (starting points) |
|---|---|---|---|
| WS-40 | [Email delivery, password reset, email confirmation](../workstreams/WS-40-email.md) | WS-00, WS-16 | `password_resets`, `email_confirmations`, mailers |
| WS-41 | 2FA (TOTP, backup codes) and passkeys | WS-00, WS-16 | `mfa`, `webauthn_credentials`, `passkey_sessions`, `settings/securities`, [webauthn.md](../../../docs/hosting/webauthn.md) |
| WS-42 | SSO: OIDC and SAML, SSO identities | WS-00, WS-16 | `oidc_accounts`, `settings/sso_identities`, [oidc.md](../../../docs/hosting/oidc.md) |
| WS-43 | [Household: members, invitations, invite codes, roles, account sharing](../workstreams/WS-43-household.md) | WS-10, WS-16 | `invitations`, `invite_codes`, `bulk_invitation`, `account_sharings` |
| WS-44 | Crypto accounts | WS-10, WS-12 | `cryptos_controller`, `crypto` model |
| WS-45 | Splits and attachments (adds file storage) | WS-11 | `splits_controller`, `transaction_attachments` |
| WS-46 | Bulk categorise wizard | WS-11, WS-13 | `transactions/categorize`, `Transaction::Grouper` |
| WS-47 | Account statements: upload, matching, coverage | WS-10, WS-45 file storage | `account_statements`, [account_statements.md](../../../docs/api/account_statements.md) |
| WS-48 | Rules: groups, conditions, actions, runs | WS-11, WS-13, WS-14 | `rules`, `rule_groups`, apply-rules jobs |
| WS-49 | Insights feed and loan insights | WS-15, WS-25 | `insights`, `Insight` generators, repayment-change generator, [insights.md](../../../docs/api/insights.md) |
| WS-50 | Goals, pledges, goal accounts and the Plan hub | WS-22, WS-10 | `goals`, `goal_pledges`, `plans_controller`, [goals.md](../../../docs/llm-guides/goals.md) |
| WS-51 | Per-user budgets, budget shares, bill reminders by email | WS-43, WS-22, WS-23, WS-40 | `budget_ownership`, `settings/budget_shares`, `notify_days_before`, [recurring-bills.md](../../../docs/hosting/recurring-bills.md) |
| WS-52 | Settings pages: debug logs, background jobs, guides | WS-16 | `settings/debugs`, `settings/background_jobs`, `settings/guides` |

The Sure source column names where to start reading. Each workstream file will carry the full source map and test list, generated the same way as v1's.

## Waves

```
Wave 5   WS-40 Email ─┬─► WS-51 (reminders)
         WS-41 2FA/passkeys   WS-42 SSO   WS-44 Crypto   WS-46 Bulk categorise
         WS-43 Household ─────► WS-51 (per-user budgets)
         WS-45 Splits/attachments ─► WS-47 Statements
         WS-48 Rules          WS-52 Settings pages
Wave 6   WS-49 Insights   WS-50 Goals and Plan   WS-51 Budgets and reminders   WS-47 Statements
```

Wave 5 workstreams only need v1. Wave 6 waits on one Wave 5 item each (shown by the arrows) and on WS-22, WS-23 and WS-25 from v1.

Suggested order if one person reviews: WS-40, WS-43, WS-48, WS-45, WS-46, WS-50, WS-49, WS-51, then security (WS-41, WS-42), then WS-44, WS-47, WS-52. This puts the features that change daily use first and the ones that matter only for multi-user or exposed installs later. Reorder freely.

## Risks

- **WS-43 changes tenancy.** Sharing adds per-account visibility inside a family. Every v1 query that lists accounts, entries or balances needs a review, and the parity checks need a second user in the fixtures.
- **WS-48 rewrites data.** Run it against a copy first and compare with Sure's results on the same rules.
- **WS-41 and WS-42 are auth.** Port Sure's flows and tests exactly; add no custom crypto. Session cookies stay Rails-compatible so Sure can still read them.
- **Upstream moves.** Per the standing rule in [UPSTREAM-SYNC.md](../UPSTREAM-SYNC.md), when a feature here is ported, later upstream changes to it are ported too.

## Done when (v2 as a whole)

- [ ] Each workstream's own "Done when" list is ticked, with the parity check or test port it names.
- [ ] A copy of your Sure database with members, rules, goals and shared accounts opens in RSure and shows the same numbers.
- [ ] Pointing Sure back at the same database still works (RSure only adds `rsure_*` tables).
- [ ] [FEATURES.md](../FEATURES.md) rows for these features move from 📋 to ✅.
