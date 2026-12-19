# WS-16: Sign-in pages, onboarding and settings

| | |
|---|---|
| Wave | 1 |
| Hard deps | WS-00 (auth logic), WS-01 (auth, settings and onboarding layouts) |
| Owns | `crates/feat-settings/`, `static/js/controllers/settings/`, `locales/settings/`, `locales/onboardings/`, `locales/sessions/`, `locales/registrations/`, `locales/passwords/` |

## Goal

The pages around the app: logging in, first-run setup, and the settings you change, trimmed to one user with no integrations or AI.

## In scope

- **Sign-in:**
  - `sessions#new`/`create`/`destroy`
  - `registrations#new`/`create`, available only while no user exists (first run), then 404
  - `passwords#edit`/`update` for changing your password while logged in
  - logout
- **Onboarding** after first registration: `onboarding#show` and the preferences step (name, currency, locale, date format, time zone). Skip the trial, goals and tools steps.
- **Settings layout and navigation,** listing only:
  - Profile, Preferences, Appearance, Categories, Tags, Merchants. Categories, tags and merchants link to WS-13's pages.
  - Hosting appears later, with WS-30.
- **Profile** (`settings/profile`): first and last name, email (display only), delete account and reset data. Use the initials avatar; avatar upload is backlog.
- **Preferences** (`settings/preferences`):
  - currency, enabled currencies, locale, date format, time zone, month start day, default period
  - investment contributions as spending, auto-match transfers on or off, recurring on or off
  - Push-notification sections are out.
- **Appearance** (`settings/appearance`): theme (light, dark, system) and layout options stored in `users.preferences`/`users.ui_layout`.
- **Small JSON helpers used by forms:**
  - `GET /exchange_rate` (`exchange_rates#show`): FX preview in the money field
  - `GET /currencies/:id` (`currencies#show`)
- **Small endpoints:**
  - `PATCH /current_session`: UI state such as the sidebar
  - `PATCH/DELETE /users/:id`: profile save, delete

## Out of scope

- MFA, passkeys, SSO identities, API keys, MCP, AI prompts, classifiers, LLM usage, payments and subscriptions
- Debug logs, the background jobs page, guides, invitations, budget shares
- Password-reset emails: use the `rsure user reset-password` CLI from WS-00
- The Hosting page until WS-30

## Routes (same as Sure)

```
GET/POST   /registration/new, /registration
GET/POST   /sessions/new, /sessions        DELETE /sessions/:id
GET/PATCH  /password/edit, /password
GET        /onboarding (+ the preferences step routes Sure defines under resource :onboarding)
GET/DELETE /settings/profile
GET/PATCH  /settings/preferences
GET/PATCH  /settings/appearance
PATCH      /current_session
PATCH/DELETE /users/:id
GET        /exchange_rate
GET        /currencies/:id
```

## Watch out for

- **Locale and time zone take effect immediately.** Everything that formats dates or money reads them through `kernel`, so test a locale switch end to end.
- **Reset data** must delete everything for the family except the user, in dependency order. Port Sure's behaviour (`Family::FinancialDataReset` is backlog, but the profile "reset" button maps to it). If it's too large, ship delete-account only and note it.

## Done when

- [ ] First run: open the site → registration → onboarding → empty dashboard. Later visits: login page → dashboard.
- [ ] Changing locale, currency, date format or time zone changes how every page formats values.
- [ ] Every page matches Sure; the listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 3,231 lines of Ruby/ERB to port (30 files), 6 JS/CSS/asset files to copy (25 KB), 12 test files to port (about 2,898 lines).

### Port (Ruby / ERB)
- `app/controllers/`: currencies_controller.rb, current_sessions_controller.rb, exchange_rates_controller.rb, onboardings_controller.rb, passwords_controller.rb, registrations_controller.rb, sessions_controller.rb, users_controller.rb
- `app/controllers/settings/`: appearances_controller.rb, preferences_controller.rb, profiles_controller.rb
- `app/helpers/`: settings_helper.rb
- `app/views/onboardings/`: _logout.html.erb, _onboarding_nav.html.erb, preferences.html.erb, show.html.erb
- `app/views/passwords/`: edit.html.erb
- `app/views/registrations/`: new.html.erb
- `app/views/sessions/`: new.html.erb
- `app/views/settings/`: _section.html.erb, _settings_nav.html.erb, _settings_nav_item.html.erb, _settings_nav_link_large.html.erb, _settings_search.html.erb, _user_avatar.html.erb, _user_avatar_field.html.erb
- `app/views/settings/appearances/`: show.html.erb
- `app/views/settings/preferences/`: show.html.erb
- `app/views/settings/profiles/`: show.html.erb
- `app/views/users/`: _user_menu.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: currency_preferences_controller.js, exchange_rate_form_controller.js, onboarding_controller.js, profile_image_preview_controller.js, settings_scroll_controller.js, settings_search_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: currencies_controller_test.rb, current_sessions_controller_test.rb, exchange_rates_controller_test.rb, onboardings_controller_test.rb, passwords_controller_test.rb, registrations_controller_test.rb, sessions_controller_test.rb, users_controller_test.rb
- `test/controllers/settings/`: appearances_controller_test.rb, preferences_controller_test.rb, profiles_controller_test.rb
- `test/helpers/`: settings_helper_test.rb

### Translations
- `config/locales/views/onboardings/` (all languages)
- `config/locales/views/passwords/` (all languages)
- `config/locales/views/registrations/` (all languages)
- `config/locales/views/sessions/` (all languages)
- `config/locales/views/settings/` (all languages)
- `config/locales/views/settings/api_keys/` (all languages)
- `config/locales/views/settings/appearances/` (all languages)
- `config/locales/views/settings/payments/` (all languages)
- `config/locales/views/settings/preferences/` (all languages)
- `config/locales/views/settings/profiles/` (all languages)
- `config/locales/views/users/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Item 1 holds by reading and passing tests (`settings_flow`); the empty dashboard was not checked.
- Item 2: only the profile heading and time zone are checked after a locale change; no test of money or date formatting on other pages.
- No reset-data feature (delete-account only) and no note saying so.
- No dedicated tests for `currencies#show`, `current_sessions`, the appearance controller or `settings_helper`.
- Settings nav lacks Categories, Tags and Merchants links.
