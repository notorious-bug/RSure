# WS-43: Household, invitations, invite codes, roles and account sharing

| | |
|---|---|
| Wave | 5 (v2) |
| Hard deps | WS-10 (accounts), WS-16 (settings), WS-40 (mail, for emailed invitations) |
| Owns | `crates/feat-household/` (new), `locales/{invitations,invite_codes,account_sharings}/`, `static/js/controllers/household/`, migrations named `*_ws43_*`, `tools/parity/src/checks/ws43.rs` |

The riskiest v2 workstream: it ends the "one user per instance" rule from v1 and adds per-account visibility inside a family. It ships in two slices so the risky half is reviewed on its own.

## Slice A: members, invitations, invite codes, roles

No change to what any existing query returns.

- **Roles:** `guest`, `member`, `admin`, `super_admin` as Sure's `users.role`. v1 creates the first user as `super_admin`; later users are `member` or `admin` by invitation.
- **Invitations** (`invitations` table, Sure's schema unchanged): an admin invites an email with a role (`admin`, `member`, `guest`). Token is 64 hex characters, expires after 3 days, one pending invitation per email per family, none for the inviter's own address, none if the address has a pending invitation from another family. Re-inviting after expiry first removes the stale row (Sure's partial unique index would otherwise collide).
  - Emailed through WS-40's `send_mail` job when SMTP is set up; otherwise the admin copies the link (Sure's `Invitation.emailable?`).
  - `GET /invitations/:token/accept`, registration with an invitation token joins the inviter's family with the invited role, marks `accepted_at`.
  - Bulk invite (`/invitations/bulk`) is in scope: one email per line.
- **Invite codes** (`invite_codes` table): `require_invite_for_signup` and `onboarding_state` (`open`, `closed`, `invite_only`) already exist in `kernel::models::Settings`. Codes are 8 hex characters, claimed once at registration.
- **Registration** stops being "first user only": it follows `onboarding_state`. The first user is still `super_admin` and still creates the family.
- **Members list** on the profile page (Sure's `settings/profiles`): members and pending invitations, remove member, remove invitation.
- **Hosting page rows** for invite-only signup are added when WS-30 owns that page; until then they live in `feat-household` behind `/settings/hosting`.

## Slice B: account sharing and tenancy

Changes what many queries return. Do it behind one helper, not by editing 400 call sites freehand.

- **Tables:** `account_shares` (`full_control`, `read_write`, `read_only`, `include_in_finances`) and `accounts.owner_id`, both already in Sure's schema. New accounts are owned by the creator.
- **Kernel helper (additive, separate PR):** `kernel::policy::AccountAccess`, SQL fragments with the same conditions as Sure's `accessible_by`, `writable_by`, `annotatable_by`, `included_in_finances_for` and `accessible_by_all_active_members`, with bind parameters for the user id.
- **Audit:** a grep of the workspace shows about 400 `FROM accounts` / `JOIN accounts` sites in 19 crates. Each is classified once in the PR description as one of: family-wide (keeps `family_id` only), user-visible list (add accessible), balance or net-worth total (add included-in-finances), write path (add writable or annotatable). Family-wide surfaces such as the insights feed use the "accessible by all active members" rule.
- **Sharing page** (`GET/PATCH /accounts/:account_id/sharing`): owner picks members and permissions; a non-owner can only toggle `include_in_finances` on their own share.
- **Auto-share:** a new account is shared with the family's other active users (`read_only` for guests, `read_write` otherwise), and a joining member gets the family's existing accounts the same way.
- **Annotate-only tiers** (`read_write`): may change notes, category, merchant and tags on an entry, nothing else. Port Sure's field lists exactly.

## Routes (same as Sure)

```
GET/POST   /invitations/new, /invitations      DELETE /invitations/:id
GET        /invitations/:id/accept
GET/POST   /invitations/bulk
GET/POST   /invite_codes, DELETE /invite_codes/:id
GET/PATCH  /accounts/:account_id/sharing
```

## Watch out for

- **Every parity check needs a second user.** Add a second member, shared and unshared accounts to the fixtures; a v1 check that passes with one user proves nothing about sharing.
- **Deactivated users and `family_id`:** keep `family_id` on every query; sharing never crosses families.
- **Last super admin:** Sure refuses to deactivate or demote the last active `super_admin` (advisory-locked). Port the rule and the lock.
- **Session cookies** stay Rails-compatible; roles are read from `users.role` on every request.

## Tests to port

Sure: `test/models/invitation_test.rb`, `invite_code_test.rb`, `account_share_test.rb`, `account_test.rb` (sharing scopes), `test/controllers/invitations_controller_test.rb`, `invite_codes_controller_test.rb`, `account_sharings_controller_test.rb`, `registrations_controller_test.rb` (invite paths), and the permission tests in the entries, transactions and accounts controller tests.

## Done when

- [ ] Slice A: an admin invites a person by email or link; they register into the family with the invited role; invite codes gate signup when configured.
- [ ] Slice B: with two users, an account shared `read_only` can be read but not written, `read_write` can annotate only, `full_control` can edit; unshared accounts are invisible to the other user on every page and API; totals respect `include_in_finances`.
- [ ] Every listed test is ported and passing; `ws43` parity check compares per-user totals against Sure on a copy with two members.
- [ ] A copy of Sure's database with members and shares opens and shows the same numbers per user, and pointing Sure back at it still works.
