# WS-40: Email delivery, password reset and email confirmation

| | |
|---|---|
| Wave | 5 (v2) |
| Hard deps | WS-00 (kernel), WS-16 (sign-in and profile pages) |
| Owns | `crates/kernel/src/mail.rs`, `crates/kernel/src/auth/tokens.rs`, `crates/feat-settings/src/recovery.rs`, `crates/feat-settings/templates/{recovery,mail}/`, `locales/{password_resets,password_mailer,email_confirmation_mailer,users}/` |

The kernel parts are additive, as [CONVENTIONS.md](../CONVENTIONS.md) requires, and ship as their own commit.

## Goal

Let a self-hosted install send email, and use it for the two things Sure uses it for in a single-user app: resetting a forgotten password and confirming a changed email address. Bill reminders (WS-51) reuse the same sender later.

## Decisions (from the [v2 plan](../v2/README.md))

- SMTP through `lettre` (async, rustls), read from Sure's own environment variables, so an existing Sure `.env` works unchanged. No provider SDKs.
- Mail is optional. Without `SMTP_ADDRESS` **and** `APP_DOMAIN` (the host that links point to) the reset pages redirect to login, the "Forgot your password?" link is hidden and `rsure user reset-password` stays the way back in.
- Messages are queued on `rsure_jobs` (job `send_mail`), so a slow mail server never blocks a request and failures retry with backoff.
- Reset and confirmation links are signed tokens (HMAC-SHA256 keyed from `SECRET_KEY_BASE`), valid 15 minutes and 24 hours as in Sure, and bound to a fingerprint of the state they were issued for. A reset link dies once the password changes (the last 10 characters of the bcrypt salt, as in Sure); a confirmation link dies once the pending address changes. They are RSure's own format: Sure cannot read them, and links already sent by Sure will not open here.
- No new tables and nothing changed in Sure's schema.

## Configuration

| Variable | Meaning | Default |
|---|---|---|
| `SMTP_ADDRESS`, `SMTP_PORT` | mail server | none, 465 |
| `SMTP_USERNAME`, `SMTP_PASSWORD` | login, used when both are set | none |
| `SMTP_TLS_ENABLED` | `true` connects over TLS; otherwise STARTTLS is used when the server offers it | `false` |
| `SMTP_TLS_SKIP_VERIFY` | `true` accepts any certificate | `false` |
| `EMAIL_SENDER` | from address | `sender@sure.local` |
| `APP_DOMAIN`, `APP_PROTOCOL` | host and `http`/`https` for links | `https` |
| `BRAND_NAME`, `PRODUCT_NAME` | sender display name | `FOSS Sure` |
| `REQUIRE_EMAIL_CONFIRMATION` | default of the `require_email_confirmation` setting | `true` |

## Routes (same as Sure)

```
GET        /password_reset/new           request form, or "check your email" with ?step=pending
POST       /password_reset               always answers the same, so addresses cannot be probed
GET        /password_reset/edit?token=   new-password form
PATCH      /password_reset?token=        sets the password, signs every session out, writes a security audit row
GET        /email_confirmation/new?token=   confirms a pending address
GET        /users/:id/resend_confirmation_email
PATCH      /users/:id                    now also takes user[email]
```

`PATCH /users/:id` with a changed `user[email]` stores it as `unconfirmed_email` and mails a link to the new address when confirmation is required and mail is set up. Otherwise the address changes at once.

## Differences from Sure

- Reset requests are throttled per address in memory (5 per 15 minutes); Sure leaves this to its reverse proxy.
- SSO-only accounts do not exist yet; "no local password" is what stops a reset today. WS-42 adds the SSO checks.
- The reset page's validation message shows the first unmet password rule, not all of them.

## Done when

- [x] Every route above works with Sure's URL, method and parameters.
- [x] Without mail configured nothing is hidden behind a dead end: pages redirect, links are absent, email changes apply at once.
- [x] Tests: token round trips, expiry and tampering; settings parsing; message building; email change and confirmation rules; the reset and confirmation flows through the whole app.
- [ ] A message is accepted by a real SMTP server (needs one; the transport is covered only up to building the message).
- [ ] Pages checked side by side with Sure at desktop and mobile widths.
- [ ] A Sure-sent link from before the move is documented in the cutover notes (WS-90) as no longer valid.
