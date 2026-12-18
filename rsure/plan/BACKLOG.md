# Backlog: what v1 deliberately leaves out

Agents: if a Sure file you're reading belongs to something below, **don't port it**. Leave the matching button or block out of the page and keep the surrounding layout intact.

## Never (by decision)

**AI, all of it.** About 36k lines in Sure. Includes:
- the chat assistant and its tools, MCP, LLM providers and usage, prompts and evals
- vector stores and documents
- AI categorisation, merchant detection and enhancement, Bayes classifier and categorisation settings
- AI bill setup (smart fills, smart configurations, AI reviews)
- AI transaction filters and name suggestions, category provenance
- weekly cleanup chats

## Later: integrations

About 113k lines in Sure, the biggest part of the codebase. Each one plugs into the provider interfaces WS-30 introduces.

| Order | What | Notes |
|---|---|---|
| 1 | Market data: exchange rates and prices | WS-30, planned |
| 2 | Interactive Brokers (Flex Query sync) | **WS-31, planned** ([workstream](workstreams/WS-31-interactive-brokers.md)). Wanted, so it goes first among the sync providers: it builds the shared provider plumbing (`provider-core`: `account_providers` linking, import adapter, debug log) that every later provider reuses. Needs WS-24 and WS-30. |
| 3 | One bank-sync provider for your banks | Pick from Sure's list (for example Enable Banking for EU banks, SimpleFIN, Plaid). Reuses WS-31's `provider-core`; adds provider items and accounts and the sync schedule for that provider. |
| 4 | Account logos from the internet | `Account::LogoFetcher`, logo backfill jobs |
| — | Other brokers (SnapTrade, Trading 212, Questrade and so on), crypto exchanges, on-chain wallets, property valuations (AVM), Apple FinanceKit | Only if you start using them |

## Later: features you don't use today

About 46k lines in Sure. Roughly in order of how likely you are to want them:

| Feature | What it involves in Sure |
|---|---|
| CSV / QIF import | `imports`, `import/*` controllers, `Import` subclasses, mapping and clean-up wizard |
| Rules | `rules`, `rule_groups`, conditions, actions, rule runs, apply-rules jobs |
| Splits and attachments | `transactions/:id/split`, `transaction_attachments` (needs file storage) |
| Data export and full backup export | `family_exports`, `Family::DataExporter`, archived exports |
| Bulk "categorise" wizard | `transactions/categorize`, `Transaction::Grouper` (not AI) |
| Insights feed | `Insight` and its generators. Deterministic, not AI, but a preview feature in Sure. |
| Goals and the "Plan" hub | `goals`, pledges, goal accounts |
| Crypto accounts | `cryptos` |
| Household members | invitations, invite codes, account sharing, budget shares, personal budgets, roles |
| Mobile app API | `api/v1/*`, Doorkeeper OAuth, API keys, push notifications. Lets Sure's Flutter app connect. |
| 2FA and passkeys | `mfa`, `webauthn_credentials` |
| SSO | OIDC, SAML |
| Account statements | statement upload, matching, coverage (uses PDF parsing) |
| Imports from other apps | Mint, Monarch, YNAB, Actual, Sure exports |
| Password reset by email | needs SMTP; v1 uses the CLI |
| Admin, impersonation, subscriptions, demo data, telemetry, changelog and release highlights | hosted-service features, not needed at home |
