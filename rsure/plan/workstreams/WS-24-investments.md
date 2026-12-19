# WS-24: Investments (trades, holdings, cost basis, portfolio)

| | |
|---|---|
| Wave | 2 |
| Hard deps | WS-10 (account form and page shell), WS-11 (entry service, activity feed), WS-12 (sync calls your materialiser) |
| Owns | `crates/feat-investments/`, `static/js/controllers/investments/`, `locales/holdings/`, `locales/trades/`, `locales/securities/`, `locales/investments/`, `locales/portfolios/`, `tools/parity/src/checks/ws24.rs` |

## Goal

Brokerage accounts entered by hand: record buys and sells, see holdings with quantity, cost basis and market value, and see the portfolio, all matching Sure.

## In scope

- **Investment accounts:** `investments#new`/`create`/`edit`/`update` (subtype, tax treatment) on WS-10's account form. Register the "Holdings" account tab.
- **Trades:**
  - `new`/`create`/`show`/`update`/`destroy`/`unlock`: buy or sell, security, quantity, price, fee
  - the `trade_form` controller
  - investment activity labels and badges (`investment_activity/*`)
- **Converting a transaction into a trade:** `GET /transactions/:id/convert_to_trade`, `POST /transactions/:id/create_trade_from_transaction`. These handlers live in your crate.
- **Holdings pages:**
  - `index`, `new`, `show` (drawer), `update`, `destroy`
  - `unlock_cost_basis`, `remap_security`, `reset_security`
  - lots (`holding_lots#update` and `unlock`)
  - cost basis forms (`cost_basis_form`, `drawer_cost_basis`, `holding_security_remap` controllers)
- **Holdings engine:**
  - `Holding::ForwardCalculator`/`ReverseCalculator`/`Materializer`, `LotBook`, `CostBasisReconciler`, `PortfolioSnapshot`, `Gapfillable`, `PortfolioCache`, `CurrentForInvestmentAccounts`, `TradeCalculatorHelpers`
  - `accounts.cost_basis_method` (average, FIFO, …), `holding_lots` and `holding_lot_disposals`, security splits
  - Register the engine as `kernel::hooks::HoldingsMaterializer`, so WS-12's sync includes holdings in the account balance.
- **Securities:**
  - search over the local `securities` table (`securities#index` combobox)
  - creating an offline or custom security
  - prices from `security_prices` (copied from Sure or entered by hand: `Security::ManualPriceImport`, `Security::Price::Search`)
- **Portfolio page:** `portfolios#show` with accounts, holdings and positions, plus `update_preferences`. Uses WS-15's investment statement and XIRR.

## Out of scope

- Fetching prices or resolving tickers online (WS-30). Until then:
  - `holdings#sync_prices` is hidden
  - holdings use the latest stored price
  - a missing price shows Sure's "missing price" tooltip
- Crypto accounts, provider holdings, `security_placeholder_settlement_job` (provider placeholder securities)

## Routes (same as Sure)

```
/investments                 new, create, edit, update
/trades                      new, create, show, update, destroy + POST :id/unlock
/holdings                    index, new, show, update, destroy
                             + POST :id/unlock_cost_basis, PATCH :id/remap_security, POST :id/reset_security
PATCH /holdings/:holding_id/lots/:id     POST /holdings/:holding_id/lots/:id/unlock
GET   /securities            (combobox search)
GET   /portfolio             PATCH /portfolio/update_preferences
GET   /transactions/:id/convert_to_trade
POST  /transactions/:id/create_trade_from_transaction
```

## Watch out for

- **Quantities have 18 decimal places and prices 10:** use `rust_decimal`, never `f64`. Round to money only at the end, with Sure's rounding.
- **Cost basis is the second-biggest correctness risk after balances.** Port `lot_book`, `cost_basis_reconciler` and the forward/reverse calculator tests before writing code.
- **Splits** (`security_splits`) change quantities and prices historically. Check the calculators for how Sure applies them.

## Done when

- [ ] Parity check `ws24`: for every investment account and date, holdings quantity, cost basis and market value match Sure. The account's daily balances (cash plus holdings) also match through WS-12's check.
- [x] Recording a trade updates holdings, cost basis, the account balance and the portfolio page.
- [ ] Every page matches Sure; the listed tests are ported and pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 7,092 lines of Ruby/ERB to port (64 files), 5 JS/CSS/asset files to copy (6 KB), 33 test files to port (about 11,837 lines).

### Port (Ruby / ERB)
- `app/controllers/`: holding_lots_controller.rb, holdings_controller.rb, investments_controller.rb, portfolios_controller.rb, securities_controller.rb, trades_controller.rb
- `app/helpers/`: portfolios_helper.rb, securities_helper.rb
- `app/models/`: holding.rb, holding_lot.rb, holding_lot_disposal.rb, investment.rb, security.rb, trade.rb
- `app/models/holding/`: cost_basis_reconciler.rb, current_for_investment_accounts.rb, forward_calculator.rb, gapfillable.rb, holding_data.rb, lot_book.rb, materializer.rb, portfolio_cache.rb, portfolio_snapshot.rb, reverse_calculator.rb, search.rb, trade_calculator_helpers.rb
- `app/models/portfolio/`: section_registry.rb
- `app/models/security/`: combobox_option.rb, price.rb, search.rb
- `app/models/security/price/`: search.rb
- `app/models/trade/`: create_form.rb, search.rb
- `app/views/holdings/`: _cash.html.erb, _cost_basis_cell.html.erb, _cost_basis_form.html.erb, _holding.html.erb, _lot_summary.html.erb, _lot_unlock.html.erb, _lots.html.erb, _missing_price_tooltip.html.erb, index.html.erb, new.html.erb, show.html.erb
- `app/views/investment_activity/`: _badge.html.erb, _quick_edit_badge.html.erb
- `app/views/investments/`: _form.html.erb, _value_tooltip.html.erb, edit.html.erb, new.html.erb
- `app/views/investments/tabs/`: _holdings.html.erb
- `app/views/portfolios/`: _accounts.html.erb, _empty_state.html.erb, _holding_positions.html.erb, _holdings.html.erb, show.html.erb
- `app/views/securities/`: _combobox_security.turbo_stream.erb, index.turbo_stream.erb
- `app/views/trades/`: _form.html.erb, _header.html.erb, _trade.html.erb, new.html.erb, show.html.erb
- `app/views/transactions/`: convert_to_trade.html.erb

### Copy as-is (Stimulus, CSS, assets)
- `app/javascript/controllers/`: convert_to_trade_controller.js, cost_basis_form_controller.js, drawer_cost_basis_controller.js, holding_security_remap_controller.js, trade_form_controller.js

### Tests to port (behaviour oracle)
- `test/controllers/`: holding_lots_controller_test.rb, holdings_controller_test.rb, investments_controller_test.rb, portfolios_controller_test.rb, securities_controller_test.rb, trades_controller_test.rb, transactions_trade_conversion_test.rb
- `test/helpers/`: portfolios_helper_test.rb, securities_helper_test.rb
- `test/lib/tasks/`: migrate_duplicate_securities_test.rb
- `test/models/`: holding_lot_disposal_test.rb, holding_lot_test.rb, holding_test.rb, investment_test.rb, security_test.rb, trade_test.rb
- `test/models/holding/`: cost_basis_reconciler_test.rb, current_for_investment_accounts_test.rb, forward_calculator_test.rb, lot_book_test.rb, materializer_test.rb, portfolio_cache_test.rb, portfolio_snapshot_test.rb, reverse_calculator_test.rb, search_test.rb
- `test/models/portfolio/`: section_registry_test.rb
- `test/models/security/`: price_test.rb, search_test.rb, tags_test.rb
- `test/models/security/price/`: search_test.rb
- `test/models/trade/`: create_form_test.rb, search_test.rb
- `test/support/`: securities_test_helper.rb

### Translations
- `config/locales/views/holding_lots/` (all languages)
- `config/locales/views/holdings/` (all languages)
- `config/locales/views/investments/` (all languages)
- `config/locales/views/portfolios/` (all languages)
- `config/locales/views/securities/` (all languages)
- `config/locales/views/trades/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Parity `ws24` is written but not reachable from the `parity` CLI and has never run on Sure data.
- No single end-to-end test posts a trade and checks holdings, balance and portfolio page together.
- `POST /holdings/:id/sync_prices` is live (returns an 'unavailable' flash) instead of hidden until WS-30.
- Page parity needs a browser and the Rails app.
