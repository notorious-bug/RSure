# WS-30: Market data (exchange rates and security prices)

| | |
|---|---|
| Wave | 3: the first integration |
| Hard deps | WS-12 (re-sync on new rates), WS-24 (securities, prices, holdings) |
| Owns | `crates/market-data/`, `locales/settings/hostings/` (market data parts), a Hosting settings page section |
| Status | Built on upstream `fcdf6bb` and in review. Still to do: the parity check `ws30.rs`, and the WS-15 investment statement tests that waited for prices |

## Goal

Exchange rates and security prices update by themselves every day, like in Sure, so your investment accounts and foreign-currency accounts stay current without manual entry.

Until this lands:
- **Exchange rates and prices** come from the copy of your Sure database (WS-02) or manual entry.
- **Investment values** freeze at the last price in that copy.

## In scope

- **Exchange rates:** Sure's Frankfurter provider (no API key), behind the `ExchangeRateConcept` interface. Fill `exchange_rates` for every currency pair you use, backfilling history from the first entry date.
- **Security prices:**
  - one keyless provider: Sure's Yahoo Finance provider, behind the `SecurityConcept` interface
  - `Security::Price::Importer` with Sure's import windows and gap filling
  - ticker search and resolution (`Security::Resolver`) for the securities combobox
- **Daily schedule:** `ImportMarketDataJob` at a configurable time (Sure's `MarketDataScheduler`: default 22:00 UTC on weekdays), then re-sync the accounts whose values changed (`ExchangeRateBalanceRefreshJob`).
- **Settings:** a "Market data" section on a new Hosting page with the time, on/off and a "refresh now" button. Re-enable `holdings#sync_prices`.
- **Rate limits and failures:** `failed_fetch_count`, `failed_fetch_at` and `offline` on securities. Back off, never block page loads.

## Out of scope

Paid price providers (Alpha Vantage, Twelve Data, Tiingo, EODHD…), crypto prices, property valuations (AVM). Each is a later integration behind the same interfaces.

## Sure files to read

- `app/models/provider/frankfurter.rb`, `exchange_rate_concept.rb`
- `app/models/provider/yahoo_finance.rb`, `security_concept.rb`
- `app/models/provider/registry.rb`, `base.rb`, `http_transport.rb`, `rate_limitable.rb`
- `app/models/exchange_rate/*`, `app/models/security/price/importer.rb`, `price/import_windows.rb`
- `app/models/security/resolver.rb`, `market_data_importer.rb`, `account/market_data_importer.rb`, `family/market_data_refresher.rb`
- `app/controllers/settings/hostings_controller.rb`, `app/helpers/settings/hostings_helper.rb`, `app/views/settings/hostings/` (market-data and sync parts only)
- `app/jobs/import_market_data_job.rb`, `exchange_rate_balance_refresh_job.rb`, `market_data_reset_job.rb`
- the matching tests under `test/models/provider/`, `test/models/security/`, `test/models/exchange_rate*`, `test/jobs/`, with `test/vcr_cassettes/` for recorded HTTP responses

## Done when

- [ ] A daily run fetches rates and prices and re-syncs the affected accounts. A failed fetch is retried and never breaks a page.
- [ ] The ported provider tests pass against the recorded responses (VCR cassettes become fixture files for a mock HTTP server).
- [ ] Holdings values and multi-currency totals match Sure on the same day.
