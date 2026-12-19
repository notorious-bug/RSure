//! The daily-returns query, copied from `app/models/portfolio/daily_returns.rb` with its SQL comments.
//! Each `{name}` in a template is a fragment the `sql` module builds; `/* fragment x */` markers are spliced by the caller.

use super::sql::*;

pub(super) fn daily_ctes(journals_only: bool) -> String {
    let journals_only_filter = if journals_only {
        "AND /* fragment journal_predicate */"
    } else {
        ""
    };
    let rate_cutoff = rate_lookup("sa.currency", "sa.active_until_date", TARGET_CURRENCY);
    let rate_first_balance_prev = rate_lookup("sa.currency", "fb.date - 1", TARGET_CURRENCY);
    let rate_day = rate_lookup("sa.currency", "d.date", TARGET_CURRENCY);
    let rate_day_prev = rate_lookup("sa.currency", "d.date - 1", TARGET_CURRENCY);
    let journal_value_sql = journal_value_sql();
    let trade_commission_sql = trade_commission_sql();
    let entry_rate_missing_sql = entry_rate_missing_sql();
    let journal_rate_missing_sql = journal_rate_missing_sql();
    let external_flow_class_sql = external_flow_class_sql();
    let journal_unpriced_sql = journal_unpriced_sql();
    let journal_flow_unvalued_sql = journal_flow_unvalued_sql();
    let entry_fx_joins = entry_fx_joins();
    let fx_journal_holdings = entry_rate_lookup(
        "journal_holdings.currency",
        "entries.date",
        "entry_accounts.currency",
    );
    let fx_journal_prior = entry_rate_lookup(
        "journal_prior.currency",
        "journal_prior.date",
        "entry_accounts.currency",
    );
    let splits_journal_prior = split_product_sql("journal_prior.date", "entries.date");
    let not_split_parent_sql = NOT_SPLIT_PARENT_SQL;
    let qty_scale = SPLIT_QTY_SCALE;
    let fx_first_priced_entry = entry_rate_lookup(
        "first_priced.currency",
        "first_priced.date",
        "entry_accounts.currency",
    );
    let rate_first_priced_prev = rate_lookup(
        "entry_accounts.currency",
        "first_priced.date - 1",
        TARGET_CURRENCY,
    );
    let splits_entries = split_product_sql("entries.date", "first_priced.date");
    let splits_before_priced = split_product_sql("before_priced.date", "first_priced.date");
    format!(
        r####"WITH dates AS (
  SELECT generate_series(DATE :start_date, DATE :end_date, '1 day'::interval)::date AS date
),
account_windows AS (
  SELECT
    account_window.account_id::uuid AS account_id,
    account_window.active_until_date::date AS active_until_date
  FROM jsonb_each_text(CAST(:active_until_json AS jsonb))
    AS account_window(account_id, active_until_date)
),
scoped_accounts AS (
  SELECT accounts.id, accounts.currency, account_windows.active_until_date
  FROM accounts
  LEFT JOIN account_windows ON account_windows.account_id = accounts.id
  WHERE accounts.id = ANY(array[:account_ids]::uuid[])
),
-- The value an account carried OUT of the scope, keyed by the day
-- after its cut-off -- the first day value_close excludes it while
-- value_open still carries yesterday's close. It is a composition
-- outflow on that day, so it is signed: its closing balance in family
-- currency, converted at the cut-off date's rate, which is the previous
-- day's rate relative to the departure day. An account holding
-- nothing carries out zero and changes nothing.
--
-- Cut-offs before the period's first day are excluded: value_open is
-- read from the query itself there, and it already excludes an account
-- that was out of window before the period began, so nothing departs.
--
-- A departure whose rate is missing sums to NULL and reads as zero here.
-- That is safe rather than silent: the account was in window the day
-- before, so the same missing rate has already raised Row#rate_missing
-- and Portfolio::Performance withholds every ratio.
departures_by_date AS (
  SELECT
    (sa.active_until_date + 1)::date AS date,
    COALESCE(SUM(lb.end_balance * lb.flows_factor * er.rate), 0) AS departed_value,
    COALESCE(BOOL_OR(lb.holdings_valued_at_parity), false) AS departed_at_parity,
    -- composition_flow moves the net contributions line, so a value
    -- carried out at no rate leaves that line short on this day.
    BOOL_OR(lb.end_balance <> 0 AND sa.currency <> :target_currency AND er.rate IS NULL) AS departure_rate_missing
  FROM scoped_accounts sa
  LEFT JOIN LATERAL (
    SELECT b.end_balance, b.flows_factor, b.holdings_valued_at_parity
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
      AND b.date <= sa.active_until_date
    ORDER BY b.date DESC
    LIMIT 1
  ) lb ON TRUE
  LEFT JOIN LATERAL (
    SELECT {rate_cutoff} AS rate
  ) er ON TRUE
  WHERE sa.active_until_date IS NOT NULL
    AND sa.active_until_date >= DATE :start_date
  GROUP BY sa.active_until_date
),
-- The value an account brought INTO the scope, keyed by the date of
-- its first balance row. The balance calculators write that row with
-- the opening position as its start_balance -- the forward calculator
-- seeds from the opening anchor, the reverse calculator carries the
-- anchor's total, and without an anchor derives the start backwards
-- from the current balance -- so start_balance is the value that
-- arrived, with the positions it held at that row's open (see
-- openings_by_date). It joins the day's start-of-day capital,
-- converted at the previous day's rate like every start-of-day flow.
--
-- Only a first row AFTER the period's first day is an arrival. A first
-- row on the first day already reaches value_open through its own
-- start_balance, and counting it here as well would double it. A first
-- row after the account's cut-off never enters the scope.
--
-- A missing rate reads as zero here, safely: rate_lookup falls back to
-- the earliest rate after the date, so NULL means the pair has no rate
-- at all, and the arriving account's own balance has already raised
-- Row#rate_missing, so Portfolio::Performance withholds every ratio.
arrivals_by_date AS (
  SELECT
    fb.date,
    COALESCE(SUM(fb.start_balance * fb.flows_factor * ar.rate), 0) AS arrived_value,
    BOOL_OR(fb.start_balance <> 0 AND sa.currency <> :target_currency AND ar.rate IS NULL) AS arrival_rate_missing
  FROM scoped_accounts sa
  JOIN LATERAL (
    SELECT b.date, b.start_balance, b.flows_factor
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
    ORDER BY b.date ASC
    LIMIT 1
  ) fb ON TRUE
  LEFT JOIN LATERAL (
    SELECT {rate_first_balance_prev} AS rate
  ) ar ON TRUE
  WHERE fb.date > DATE :start_date
    AND fb.date <= DATE :end_date
    AND (sa.active_until_date IS NULL OR fb.date <= sa.active_until_date)
  GROUP BY fb.date
),
-- The row before the period each account opens it at, read once; see
-- holdings_at_parity below.
opening_rows AS (
  SELECT sa.id AS account_id, ob.holdings_valued_at_parity
  FROM scoped_accounts sa
  JOIN LATERAL (
    SELECT b.holdings_valued_at_parity
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
      AND b.date < DATE :start_date
    ORDER BY b.date DESC
    LIMIT 1
  ) ob ON TRUE
),
balances_by_date AS (
  SELECT
    d.date,
    -- flows_factor is +1 for assets and -1 for liabilities. The series
    -- refuses liabilities, so this is an identity here; it is applied
    -- anyway so the expression matches the chart series builder.
    COALESCE(SUM(lb.end_balance * lb.flows_factor * er.rate), 0) AS value_close,
    -- The opening level, which is only read for the FIRST day of the
    -- period (#rows carries the previous close afterwards).
    --
    -- A row dated on this day gives its own start_balance. A row
    -- CARRIED FORWARD from before the period is a level that was
    -- already reached, so its END balance is the opening value here.
    -- Reading its start_balance instead re-reported that historical
    -- day's change as a return on the period's first day, and left the
    -- difference in Row#unexplained.
    COALESCE(SUM(CASE WHEN lb.date < d.date THEN lb.end_balance ELSE lb.start_balance END
                 * lb.flows_factor * prev_er.rate), 0) AS value_open,
    -- Components come from a balance row dated EXACTLY on this day, not
    -- from the carried-forward one. LOCF is right for a level and wrong
    -- for a flow: re-reading yesterday's net_market_flows on every day
    -- of a gap would multiply the market driver by the gap's length.
    COALESCE(SUM(tb.net_market_flows * tb.flows_factor * prev_er.rate), 0) AS market,
    COALESCE(SUM((tb.cash_adjustments + tb.non_cash_adjustments)
                 * tb.flows_factor * prev_er.rate), 0) AS revaluations,
    -- The fx half of the identity in this class's header comment,
    -- measured rather than inferred: the closing local balance times the
    -- day's rate change. Zero when the account's currency is the
    -- family's, because both rates are then exactly 1.
    COALESCE(SUM(lb.end_balance * lb.flows_factor * (er.rate - prev_er.rate)), 0) AS fx_effect,
    -- Only a balance that is not zero needs converting: an account
    -- whose rows are all zero (an unfunded account with a zero opening
    -- anchor) contributes zero at any rate, so it cannot be short of
    -- one. start_balance is checked too, but only on a row dated this
    -- day, because that is the only start_balance value_open reads; a
    -- row carried forward opens at its end_balance (above). So are the
    -- day's own components: a market move and an adjustment that
    -- cancel leave the balance at zero, yet each needs converting.
    BOOL_OR((lb.end_balance <> 0 OR (lb.date = d.date AND lb.start_balance <> 0)
             OR tb.net_market_flows <> 0 OR tb.cash_adjustments + tb.non_cash_adjustments <> 0)
            AND sa.currency <> :target_currency
            AND er.rate IS NULL) AS rate_missing,
    -- A sync that valued a holding at 1:1 for want of a rate marks the
    -- balance (Balance::SyncCache#holdings_valued_at_parity?), whatever
    -- the account's currency, so this sits outside the gate above. It
    -- reads the row the close comes from, and on the period's first day,
    -- when that row is dated that day, the row before it (ob), whose
    -- close the day opens at; a carried row is its own opening. Later
    -- days open at the previous day's close, which flagged that day.
    BOOL_OR(lb.holdings_valued_at_parity OR ob.holdings_valued_at_parity) AS holdings_at_parity
  FROM dates d
  LEFT JOIN scoped_accounts sa
    ON sa.active_until_date IS NULL OR d.date <= sa.active_until_date
  LEFT JOIN LATERAL (
    SELECT b.date, b.end_balance, b.start_balance, b.flows_factor, b.holdings_valued_at_parity
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
      AND b.date <= d.date
    ORDER BY b.date DESC
    LIMIT 1
  ) lb ON TRUE
  LEFT JOIN opening_rows ob
    ON ob.account_id = sa.id AND d.date = DATE :start_date AND lb.date = d.date
  LEFT JOIN LATERAL (
    SELECT b.net_market_flows, b.cash_adjustments, b.non_cash_adjustments, b.flows_factor
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
      AND b.date = d.date
    LIMIT 1
  ) tb ON TRUE
  LEFT JOIN LATERAL (
    SELECT {rate_day} AS rate
  ) er ON TRUE
  LEFT JOIN LATERAL (
    SELECT {rate_day_prev} AS rate
  ) prev_er ON TRUE
  GROUP BY d.date
),
-- Per account as well as per day, so openings_by_date can read the
-- journals on one account's first row; flows_by_date sums them by day.
flows_by_account_date AS (
  SELECT
    entries.account_id,
    entries.date AS date,
    -- A security journalled in or out is an external flow whose
    -- magnitude is the POSITION's value, not the entry's cash amount.
    -- A journal is written with `amount: 0` (Questrade writes
    -- `price: 0, amount: 0`), so `-entries.amount` values it at nothing
    -- and the arriving position lands in the numerator with the
    -- denominator unchanged -- a position worth half the account read
    -- as a 50% day.
    --
    -- Valued as qty x the holding's price for that date, and NOT as
    -- `journal_holdings.amount`: `amount` is the whole position for
    -- that security in the account, including units already held, so it
    -- overstates the flow whenever a journal tops up a position the
    -- scope already had. qty is what arrived.
    --
    -- The price comes from the same `holdings` row that
    -- Balance::BaseCalculator#market_value_change_on_date reads, so the
    -- numerator and the denominator move by one number rather than two
    -- independently derived ones. See #journal_value_sql for a journal
    -- out on a day with no price.
    COALESCE(SUM(CASE WHEN /* fragment flow_class_sql */ IN ('external_inflow', 'external_outflow')
                      THEN CASE WHEN /* fragment journal_predicate */
                                THEN COALESCE({journal_value_sql}, 0)
                                ELSE -entries.amount * entry_fx.rate * fx.rate
                           END
                      ELSE 0 END), 0) AS external_flow,
    -- The SAME value is already in the balance row's
    -- net_market_flows: a journal carries `amount: 0`, so
    -- Balance::BaseCalculator books its whole arriving value as market
    -- movement. Counting it as an external flow as well would leave the
    -- identity short by exactly the journal, and `unexplained` would
    -- carry minus its value on every journal day. Reported separately
    -- here so the final SELECT can take it back out of `market`.
    COALESCE(SUM(CASE WHEN /* fragment journal_predicate */
                      AND /* fragment flow_class_sql */ IN ('external_inflow', 'external_outflow')
                      THEN COALESCE({journal_value_sql}, 0)
                      ELSE 0 END), 0) AS journal_flow,
    -- The units every trade moved (a buy, a sale, a journal), at the
    -- day's price from the same holdings row and in the same two steps
    -- as a journal's value: what openings_by_date takes out of a first
    -- row's holdings to leave the units it held at the open. A
    -- security with no holdings row that day (its sales emptied a
    -- position the provider no longer reports) was held at the open
    -- only for the units its trades sold on net, valued at the price
    -- they sold at, as each entry converts: every sale contributes
    -- its share of that net (unheld_day). A buy with no holdings row
    -- is not valued itself, only offsets that day's sales of the same
    -- security. A rate missing for a priced trade leaves its units
    -- out, and says so.
    COALESCE(SUM(CASE WHEN entries.entryable_type = 'Trade' AND trades.qty <> 0
                      THEN CASE WHEN journal_holdings.price IS NOT NULL
                                THEN trades.qty * journal_holdings.price * journal_fx.rate
                                WHEN trades.qty < 0
                                THEN trades.qty * trades.price * entry_fx.rate * fx.rate
                                     * LEAST(unheld_day.net_qty, 0) / unheld_day.sold_qty
                           END
                 END), 0) AS traded_value,
    COALESCE(BOOL_OR(entries.entryable_type = 'Trade' AND trades.qty <> 0
                     AND ((journal_holdings.price > 0 AND journal_fx.rate IS NULL)
                          OR (journal_holdings.price IS NULL AND trades.qty < 0 AND trades.price > 0
                              AND unheld_day.net_qty < 0
                              AND (entry_fx.rate IS NULL OR fx.rate IS NULL)))), false) AS traded_rate_missing,
    -- A journal out counts in the units the day moved but adds no
    -- value to them when nothing prices it that day: no holdings row
    -- and no price on the trade (its units then count in the net
    -- sale), or a row priced at 0, which values it whatever the trade
    -- says. What the first row opened holding is then short of them,
    -- and says so.
    COALESCE(BOOL_OR(/* fragment unpriced_journal_out */), false) AS traded_unpriced,
    COALESCE(SUM(CASE WHEN /* fragment flow_class_sql */ = 'income'
                      THEN -entries.amount * entry_fx.rate * fx.rate ELSE 0 END), 0) AS income,
    COALESCE(SUM(CASE WHEN /* fragment flow_class_sql */ = 'fee'
                      THEN  entries.amount * entry_fx.rate * fx.rate ELSE 0 END), 0) AS fees,
    -- A commission recorded on a buy or sell (`trades.fee`) and folded
    -- into its entry amount, as the trade form, SnapTrade and IBKR write
    -- it: amount = qty x price + fee. Balance::BaseCalculator books it
    -- as a market loss, so the final SELECT moves it from `market` to
    -- `fees`, converted as the trade's own amount is. An amount nearer
    -- qty x price than qty x price + fee left the fee out, so the
    -- balance never charged it and there is nothing to move.
    COALESCE(SUM(CASE WHEN {trade_commission_sql}
                      THEN trades.fee * entry_fx.rate * fx.rate ELSE 0 END), 0) AS trade_fees,
    -- A missing rate applies to flows as it does to balances: a flow in a
    -- currency with no rate is flagged, never converted at parity. So is
    -- an internal entry, which is no flow: Balance::SyncCache drops an
    -- entry it cannot convert, while the holdings calculator still
    -- applies a trade's units, so the day's balance is wrong either way.
    -- An entry with no class is pending, which SyncCache never applies,
    -- or a valuation, which is written in the account's own currency. A
    -- zero amount converts to zero at any rate, so it cannot be short of
    -- one -- unless it carries a commission, which is a fee to convert
    -- even when a sale's proceeds cancel it to a zero amount.
    --
    -- A journal converts from the HOLDING's currency, not the entry's,
    -- so a missing rate there is invisible to the check above. Without
    -- this a suppressed journal day would not report `rate_missing?`
    -- and a caller could not say which fact it was short of.
    --
    -- For the same reason the entry-currency check leaves journals out:
    -- a journal's entry carries a zero amount that converts nothing,
    -- so its rate cannot be what a figure is short of. COALESCE
    -- because the predicate compares `trades` columns, and a trade
    -- with no label makes it NULL; NOT NULL is NULL, which would
    -- drop the row from this check rather than keep it.
    -- Every journal leg, internal ones included: a move between two
    -- selected accounts that cannot be converted leaves the day
    -- unvalued like any other, so the ratios are withheld for it.
    -- contribution_rate_missing below stays external-only.
    COALESCE(BOOL_OR(({entry_rate_missing_sql} AND /* fragment flow_class_sql */ IS NOT NULL)
                     OR {journal_rate_missing_sql}), false) AS flow_rate_missing,
    COALESCE(BOOL_OR(({entry_rate_missing_sql} OR {journal_rate_missing_sql})
                     AND {external_flow_class_sql}), false) AS contribution_rate_missing,
    -- The journal suppression condition, and it keys on the PRICE rather
    -- than on the row. When Holding::PortfolioCache#load_prices finds no
    -- other price for a journal date -- an instance with no feed, a
    -- security never priced -- it prices the day at the journal trade's
    -- zero, so `build_holdings` still writes a row, valued at qty x 0.
    -- Keying on "no row exists" would never fire and the phantom gain
    -- would simply move to the day the price appears.
    --
    -- Keyed on the JOURNAL predicate, not on `entryable_type` alone:
    -- the flow classifier makes a Contribution or Withdrawal labelled
    -- trade external too, and one of those is valued from `-entries.amount` like any
    -- other external flow. It needs no holdings row, and a trade with
    -- qty 0 writes none, so keying on the type suppressed a day whose
    -- figures were complete.
    --
    -- A NULL quantity counts as unpriced too. `trades.qty` is nullable
    -- and only Trade's presence validation fills it; without it the
    -- COALESCE above values the journal at nothing, which is the
    -- phantom gain this suppression exists to stop.
    --
    -- Every journal leg, internal ones included. A position moved
    -- between two selected accounts on an unpriced day leaves the
    -- source at its value and lands in the destination at zero, so
    -- the day reads as a loss of the whole position.
    --
    -- The one unpriced journal that is complete is an outbound one
    -- that emptied the position: #journal_value_sql values it from the
    -- previous day's row, and with nothing left there is no unit at
    -- the zero price to misread. Part of a position leaving still
    -- suppresses the day, for the units that stayed. A previous row
    -- priced at zero left at nothing in any currency, so it needs no
    -- rate, here or in flow_rate_missing.
    --
    -- A quantity of 0 moves no units and has nothing to value, as the
    -- carried pass also reads it, so it never suppresses the day. A
    -- NULL quantity is unknown and does.
    COALESCE(BOOL_OR({journal_unpriced_sql}), false) AS journal_unpriced,
    -- Narrower than journal_unpriced: a partial journal out whose
    -- leaving units are valued has a known contribution even though
    -- the units that stayed are unpriced and still suppress the day.
    COALESCE(BOOL_OR({journal_flow_unvalued_sql} AND {external_flow_class_sql}), false) AS contribution_journal_unpriced
  FROM entries
  JOIN accounts entry_accounts ON entry_accounts.id = entries.account_id
  -- The same active-until window the balances use: a flow dated after
  -- an account stopped contributing value must not enter the
  -- denominator of a day that account is no longer part of.
  LEFT JOIN account_windows flow_windows ON flow_windows.account_id = entries.account_id
  /* fragment flow_class_joins */
  {entry_fx_joins}
  -- The position this entry moved, on the day it moved, for valuing a
  -- journal. Absent for every non-trade entry and for a trade whose
  -- security the account holds no row for that date.
  --
  -- EXACTLY ONE ROW, which is why this is a LATERAL and not a plain
  -- join. `holdings` is unique on (account_id, security_id, date,
  -- CURRENCY), so one security can hold several rows for one day --
  -- Balance::SyncCache sums them all, converting each from its own
  -- currency. A join without the currency would match every one of
  -- them and value the journal once per row.
  --
  -- The row matching the entry's own currency is preferred, since that
  -- is the unit `trades.qty` is priced in; the ordering falls back to
  -- the alphabetically first currency so the choice is deterministic
  -- rather than whatever the planner returns.
  LEFT JOIN LATERAL (
    SELECT h.price, h.currency, h.qty
    FROM holdings h
    WHERE entries.entryable_type = 'Trade'
      AND h.account_id = entries.account_id
      AND h.security_id = trades.security_id
      AND h.date = entries.date
    ORDER BY (h.currency = COALESCE(entries.currency, entry_accounts.currency)) DESC, h.currency
    LIMIT 1
  ) journal_holdings ON TRUE
  -- For a sale of a security with no holdings row that day, the units
  -- all of that day's trades in it moved on net and the units its
  -- sales moved, both negative when it sold more than it bought. Read
  -- only on the account's first row, as openings_by_date reads it.
  LEFT JOIN LATERAL (
    SELECT SUM(day_trades.qty) AS net_qty,
           SUM(day_trades.qty) FILTER (WHERE day_trades.qty < 0) AS sold_qty
    FROM entries day_entries
    JOIN trades day_trades ON day_trades.id = day_entries.entryable_id
    WHERE entries.entryable_type = 'Trade'
      AND journal_holdings.price IS NULL
      AND trades.qty < 0
      AND entries.date = (SELECT MIN(first_b.date) FROM balances first_b
                          WHERE first_b.account_id = entries.account_id
                            AND first_b.currency = entry_accounts.currency)
      AND day_entries.entryable_type = 'Trade'
      AND day_entries.account_id = entries.account_id
      AND day_entries.date = entries.date
      AND day_trades.security_id = trades.security_id
      AND NOT EXISTS (SELECT 1 FROM entries split_children WHERE split_children.parent_entry_id = day_entries.id)
  ) unheld_day ON TRUE
  -- Converted from the HOLDING's currency, which is the one its price
  -- is quoted in, in the two steps the balance takes: into the
  -- account's currency at the holding's date, as Balance::SyncCache
  -- converts a holding, then on at the previous day's rate (`fx`) for
  -- the same reason every other start-of-day flow is.
  LEFT JOIN LATERAL (
    SELECT {fx_journal_holdings} * fx.rate AS rate
  ) journal_fx ON TRUE
  -- The account's last row for the security BEFORE the entry's date:
  -- the price the balance carried the position at going into the day.
  -- Read only for a journal out on a day with no price (see
  -- #journal_value_sql). Any price, zero included: a position the
  -- balance carried at nothing left at nothing.
  LEFT JOIN LATERAL (
    SELECT h.date, h.price, h.currency
    FROM holdings h
    WHERE entries.entryable_type = 'Trade'
      AND h.account_id = entries.account_id
      AND h.security_id = trades.security_id
      AND h.date < entries.date
    ORDER BY h.date DESC, (h.currency = COALESCE(entries.currency, entry_accounts.currency)) DESC, h.currency
    LIMIT 1
  ) journal_prior ON TRUE
  LEFT JOIN LATERAL (
    SELECT {fx_journal_prior} * fx.rate AS rate
  ) journal_prior_fx ON TRUE
  -- The splits between that row and the journal, which the prior
  -- price predates and the journal's quantity does not.
  LEFT JOIN LATERAL (
    {splits_journal_prior}
  ) journal_prior_splits ON TRUE
  WHERE entries.account_id = ANY(array[:account_ids]::uuid[])
    -- Never after today: Balance::SyncCache applies nothing dated after
    -- it, so a scheduled entry has not moved the balance yet.
    AND entries.date BETWEEN :start_date AND LEAST(DATE :end_date, DATE :today)
    AND (flow_windows.active_until_date IS NULL OR entries.date <= flow_windows.active_until_date)
    -- Excluded entries count: excluding one hides it from budgets, but
    -- Balance::SyncCache still applies it, so it moved the balance and
    -- belongs in the denominator (the classifier is built with
    -- include_excluded). A split parent is the exception: SyncCache
    -- skips it and its children carry the amount.
    AND {not_split_parent_sql}
    {journals_only_filter}
  GROUP BY entries.account_id, entries.date
),
flows_by_date AS (
  SELECT
    date,
    SUM(external_flow) AS external_flow,
    SUM(journal_flow) AS journal_flow,
    SUM(income) AS income,
    SUM(fees) AS fees,
    SUM(trade_fees) AS trade_fees,
    BOOL_OR(flow_rate_missing) AS flow_rate_missing,
    BOOL_OR(contribution_rate_missing) AS contribution_rate_missing,
    BOOL_OR(journal_unpriced) AS journal_unpriced,
    BOOL_OR(contribution_journal_unpriced) AS contribution_journal_unpriced
  FROM flows_by_account_date
  GROUP BY date
),
-- A journal that could not be valued on its own date, carried to the
-- first later day on which the account's holding of that security has
-- a price, and settled THERE when that day is in the period, whether
-- or not the journal itself is.
--
-- Suppressing the journal day alone is not enough. The journal day's
-- row prices the WHOLE position at zero, and Holding.gapfill carries
-- that forward, so every unit held sits in the balance at nothing until
-- a price arrives; on that first priced day those units jump from 0 to
-- qty x price, and Balance::BaseCalculator books the jump as
-- net_market_flows. None of it is a return.
--
-- Units journalled IN FROM OUTSIDE the scope are a flow arriving, so
-- they join that day's start-of-day capital and leave `market`, exactly
-- as a priced journal does on its own day. Any other unit in the jump --
-- one held before an inbound journal, one left behind by a journal out,
-- one moved in from another selected account -- is the zero price
-- undoing itself, which is no flow either. Its fall to zero was on the
-- suppressed journal day, so the first priced day is suppressed too
-- (carry_incomplete), and an internal move adds nothing to
-- external_flow.
--
-- The units repriced are what the zero-priced row held going into the
-- day, not what the first priced row holds: units that arrived and
-- left again before any price never reached the balance at a value,
-- and a unit bought on the first priced day was bought at its price.
-- The carried units are capped at that, shared by every journal
-- waiting for the same row (carried_journals_by_date). A journal whose
-- day wrote no zero-priced row leaves nothing to read that from; its
-- carry is capped at what the first priced row holds. With no earlier
-- row at all, in any currency, every unit that row holds appeared from
-- nothing, so any of them not journalled in from outside leaves the
-- carry incomplete -- a unit bought on that day included, which
-- suppresses a day that could have been valued rather than guess.
--
-- Units journalled out on or after the first external arrival are
-- netted against it: they may be the arrivals leaving again, and a
-- later arrival from another selected account must not take their
-- place. Out of order on the same day, or out of units held before,
-- the netting carries too little, so a netted carry is incomplete
-- whenever there is no zero-priced row to measure the shortfall by.
--
-- Both quantities are scaled through the splits between them and the
-- first priced row. The calculators apply a split at the open of its
-- ex-date, so the row counts post-split shares at a post-split price; a
-- split on a quantity's own date has already applied to it. Numerators
-- and denominators are multiplied separately (both integers, so the
-- products are exact) and applied as Security::Split.scale does, then
-- rounded to the stored quantity scale.
--
-- Valued from the same holdings row the calculator read that day, in
-- its currency, converted in journal_fx's two steps from that row's
-- date.
carried_journals AS (
  SELECT
    entries.account_id,
    trades.security_id,
    first_priced.date,
    first_priced.currency,
    first_priced.price,
    first_priced.qty AS held_qty,
    carry_fx.rate,
    CASE WHEN trades.qty < 0 OR (trades.qty > 0 AND /* fragment flow_class_sql */ = 'external_inflow')
         THEN ROUND(trades.qty * carry_splits.numerator / carry_splits.denominator, {qty_scale})
         ELSE 0 END AS qty,
    trades.qty IS NULL AS qty_unknown,
    entries.date AS journal_date,
    MIN(CASE WHEN trades.qty > 0 AND /* fragment flow_class_sql */ = 'external_inflow' THEN entries.date END)
      OVER (PARTITION BY entries.account_id, trades.security_id, first_priced.date, first_priced.currency) AS first_in_date,
    CASE WHEN before_priced.price <= 0
         THEN ROUND(before_priced.qty * zero_splits.numerator / zero_splits.denominator, {qty_scale})
         WHEN NOT EXISTS (SELECT 1 FROM holdings h
                          WHERE h.account_id = entries.account_id
                            AND h.security_id = trades.security_id
                            AND h.date < first_priced.date)
         THEN first_priced.qty
         END AS zero_qty
  FROM entries
  /* fragment flow_class_joins */
  JOIN accounts entry_accounts ON entry_accounts.id = entries.account_id
  LEFT JOIN account_windows carry_windows ON carry_windows.account_id = entries.account_id
  LEFT JOIN LATERAL (
    SELECT h.price
    FROM holdings h
    WHERE h.account_id = entries.account_id
      AND h.security_id = trades.security_id
      AND h.date = entries.date
    ORDER BY (h.currency = COALESCE(entries.currency, entry_accounts.currency)) DESC, h.currency
    LIMIT 1
  ) journal_day ON TRUE
  JOIN LATERAL (
    SELECT h.date, h.price, h.currency, h.qty
    FROM holdings h
    WHERE h.account_id = entries.account_id
      AND h.security_id = trades.security_id
      AND h.date > entries.date
      AND h.date <= DATE :end_date
      AND h.price > 0
    ORDER BY h.date, (h.currency = COALESCE(entries.currency, entry_accounts.currency)) DESC, h.currency
    LIMIT 1
  ) first_priced ON TRUE
  -- The row the first priced day opens from: the last one before it,
  -- in any currency, since a quantity does not depend on one and the
  -- journal's zero price can be stored in the trade's currency rather
  -- than the price's. On a date with rows in several currencies a
  -- zero-priced one is read first, then the first priced row's. Its
  -- units are repriced from zero only when it is itself priced at zero.
  LEFT JOIN LATERAL (
    SELECT h.date, h.qty, h.price
    FROM holdings h
    WHERE h.account_id = entries.account_id
      AND h.security_id = trades.security_id
      AND h.date < first_priced.date
    ORDER BY h.date DESC, (h.price <= 0) DESC, (h.currency = first_priced.currency) DESC, h.currency
    LIMIT 1
  ) before_priced ON TRUE
  LEFT JOIN LATERAL (
    SELECT {fx_first_priced_entry}
           * {rate_first_priced_prev} AS rate
  ) carry_fx ON TRUE
  LEFT JOIN LATERAL (
    {splits_entries}
  ) carry_splits ON TRUE
  LEFT JOIN LATERAL (
    {splits_before_priced}
  ) zero_splits ON TRUE
  -- Selected by the day the carry lands on, not by the journal's own
  -- date: a journal dated before the period whose first priced day
  -- falls inside it moved that day's balance as much as one dated in
  -- the period. A journal inside the period still qualifies, since its
  -- first priced day is after its own date.
  WHERE entries.account_id = ANY(array[:account_ids]::uuid[])
    AND entries.date < DATE :end_date
    AND first_priced.date >= DATE :start_date
    AND /* fragment journal_predicate */
    -- A NULL quantity is carried too, contributing no units: it
    -- suppressed its own day (flows_by_date), and whatever its
    -- zero-priced row left at nothing is settled here, through
    -- carry_incomplete, like any other unit not journalled in. With
    -- no zero-priced row to measure that by, its unknown units leave
    -- the carry incomplete on their own (qty_unknown).
    AND (trades.qty <> 0 OR trades.qty IS NULL)
    AND (journal_day.price IS NULL OR journal_day.price <= 0)
    AND (carry_windows.active_until_date IS NULL OR first_priced.date <= carry_windows.active_until_date)
),
-- One row per first priced holdings row: the units carried to it,
-- kept per account so openings_by_date can take one account's carry
-- out of its first row.
carried_journal_rows AS (
  SELECT
    cj.account_id,
    cj.date,
    cj.price,
    cj.rate,
    cj.zero_qty,
    BOOL_OR(cj.qty < 0 AND cj.journal_date >= cj.first_in_date) AS netted,
    BOOL_OR(cj.qty_unknown) AS qty_unknown,
    GREATEST(LEAST(COALESCE(SUM(cj.qty) FILTER (WHERE cj.qty > 0 OR cj.journal_date >= cj.first_in_date), 0),
                   COALESCE(cj.zero_qty, cj.held_qty)), 0) AS carried_qty
  FROM carried_journals cj
  GROUP BY cj.account_id, cj.security_id, cj.date, cj.currency, cj.price, cj.held_qty, cj.rate, cj.zero_qty
),
-- One settlement per first priced row: the external journals waiting
-- for it, capped together at what was repriced from zero, and whether
-- anything else was repriced with them.
carried_journals_by_date AS (
  SELECT
    per_row.date,
    COALESCE(SUM(per_row.carried_qty * per_row.price * per_row.rate), 0) AS carried_flow,
    BOOL_OR(per_row.rate IS NULL AND per_row.carried_qty > 0) AS carry_rate_missing,
    COALESCE(BOOL_OR(per_row.zero_qty > per_row.carried_qty
                     OR (per_row.zero_qty IS NULL AND (per_row.netted OR per_row.qty_unknown))), false) AS carry_incomplete,
    -- The part of carry_incomplete that is the external journals' own
    -- shortfall: a journal with no quantity (always external, since no
    -- counterpart can match it) or a netted arrival, short either with
    -- nothing to measure it by or by what the zero-priced row held.
    COALESCE(BOOL_OR(per_row.qty_unknown
                     OR (per_row.netted AND (per_row.zero_qty IS NULL
                                             OR per_row.zero_qty > per_row.carried_qty))), false) AS carry_contribution_incomplete
  FROM carried_journal_rows per_row
  GROUP BY per_row.date
),
-- What an account held at the open of its first-ever balance row, when
-- that row opens with nothing in start_non_cash_balance. The reverse
-- calculator writes the previous day's holdings value there; the
-- forward calculator carries it from day to day and seeds the first
-- row from the opening anchor's holdings, or 0 when history starts
-- before the anchor. Either way a linked account whose history starts
-- after its positions were bought opens at 0 and books them as
-- net_market_flows. Nothing in that was
-- earned that day: the positions arrive, like the row's start_balance
-- in arrivals_by_date.
--
-- Valued at the open as the units held at the close less the units
-- traded that day, at the day's price. With nothing in
-- start_non_cash_balance, net_market_flows plus the day's buys less
-- its sales is the close's holdings value; traded_value is the traded
-- units at the same prices. What `market` keeps is the gain on the
-- traded units: a bought unit's move from its price, a journal's value
-- (already a flow, or offset by the other leg between two selected
-- accounts). A journal carried to this row is the same: its units are
-- in the close but traded on an earlier day, and carried_flow already
-- makes them a flow.
--
-- Converted at the previous day's rate, as `market` is. A missing rate
-- leaves the value NULL, out of both, and flagged in balances_by_date;
-- a trade whose units could not be converted leaves the opening
-- unknown, and is flagged here.
openings_by_date AS (
  SELECT
    fb.date,
    COALESCE(SUM((fb.net_market_flows + fb.non_cash_inflows - fb.non_cash_outflows) * fb.flows_factor * op.rate
                 - COALESCE(fa.traded_value, 0) - COALESCE(fc.carried_flow, 0)), 0) AS opened_value,
    BOOL_OR((fb.net_market_flows + fb.non_cash_inflows - fb.non_cash_outflows <> 0
             AND sa.currency <> :target_currency AND op.rate IS NULL)
            OR COALESCE(fa.traded_rate_missing, false)) AS opening_rate_missing,
    -- Its holdings valued at 1:1 for want of a rate, so the value
    -- that opened is unknown. Kept apart from opening_rate_missing,
    -- which rate_missing already has from holdings_at_parity.
    BOOL_OR(fb.holdings_valued_at_parity) AS opening_at_parity,
    BOOL_OR(COALESCE(fa.traded_unpriced, false)) AS opening_journal_unpriced
  FROM scoped_accounts sa
  JOIN LATERAL (
    SELECT b.date, b.start_non_cash_balance, b.non_cash_inflows, b.non_cash_outflows, b.net_market_flows, b.flows_factor,
           b.holdings_valued_at_parity
    FROM balances b
    WHERE b.account_id = sa.id
      AND b.currency = sa.currency
    ORDER BY b.date ASC
    LIMIT 1
  ) fb ON TRUE
  LEFT JOIN flows_by_account_date fa ON fa.account_id = sa.id AND fa.date = fb.date
  LEFT JOIN LATERAL (
    SELECT SUM(cr.carried_qty * cr.price * cr.rate) AS carried_flow
    FROM carried_journal_rows cr
    WHERE cr.account_id = sa.id AND cr.date = fb.date
  ) fc ON TRUE
  LEFT JOIN LATERAL (
    SELECT {rate_first_balance_prev} AS rate
  ) op ON TRUE
  WHERE fb.start_non_cash_balance = 0
    AND fb.date >= DATE :start_date
    AND fb.date <= DATE :end_date
    AND (sa.active_until_date IS NULL OR fb.date <= sa.active_until_date)
  GROUP BY fb.date
)"####
    )
}

pub(super) fn query() -> String {
    let daily_ctes = daily_ctes(false);
    format!(
        r####"{daily_ctes}
SELECT
  b.date,
  b.value_close,
  -- On the period's first day an opening reaches the series here, as
  -- that first row's start_balance does; later it arrives.
  b.value_open + CASE WHEN b.date = DATE :start_date THEN COALESCE(o.opened_value, 0) ELSE 0 END AS value_open,
  -- The journal is now an external flow, so it must stop being a
  -- market move. Same value, same row, taken out of the driver that
  -- double-counted it.
  -- A commission on a trade is a fee, not a market loss: added back
  -- here and counted in `fees` below, so the identity is unchanged.
  -- An opening is value arriving (openings_by_date), not a market move.
  b.market - COALESCE(f.journal_flow, 0) - COALESCE(cj.carried_flow, 0) + COALESCE(f.trade_fees, 0)
    - COALESCE(o.opened_value, 0) AS market,
  b.revaluations,
  b.fx_effect,
  -- An opening that could not be valued leaves the day's capital
  -- unknown, as an arrival's balance with no rate does.
  (b.rate_missing OR COALESCE(f.flow_rate_missing, false) OR COALESCE(cj.carry_rate_missing, false)
   OR COALESCE(b.holdings_at_parity, false) OR COALESCE(dep.departed_at_parity, false)
   OR COALESCE(o.opening_rate_missing, false)) AS rate_missing,
  -- Only the deposits and withdrawals external_flow counts. A carry
  -- settles external journals alone, so its missing rate is one; of
  -- what else it repriced from zero, only the external journals' own
  -- shortfall is. An account arriving or departing at no rate is one
  -- too: its value is the composition_flow the line adds. So are the
  -- positions a first row opened holding, short of a rate or valued
  -- at 1:1, on the period's first day as well, where they are the
  -- value_open the line starts from.
  (COALESCE(f.contribution_rate_missing, false) OR COALESCE(cj.carry_rate_missing, false)
   OR COALESCE(arr.arrival_rate_missing, false) OR COALESCE(dep.departure_rate_missing, false)
   OR COALESCE(o.opening_rate_missing, false) OR COALESCE(o.opening_at_parity, false)) AS contribution_rate_missing,
  (COALESCE(f.contribution_journal_unpriced, false)
   OR COALESCE(cj.carry_contribution_incomplete, false)
   OR COALESCE(o.opening_journal_unpriced, false)) AS contribution_journal_unpriced,
  COALESCE(arr.arrived_value, 0)
    + CASE WHEN b.date > DATE :start_date THEN COALESCE(o.opened_value, 0) ELSE 0 END AS arrived_value,
  COALESCE(dep.departed_value, 0) AS departed_value,
  -- A first priced day that repriced units other than an external
  -- journal's is suppressed for the same reason as the journal day,
  -- and so is one whose carry had no rate: it converted to nothing,
  -- which leaves the arrival in `market`, as a journal on its own day
  -- with no rate would be.
  (COALESCE(f.journal_unpriced, false) OR COALESCE(cj.carry_incomplete, false)
   OR COALESCE(cj.carry_rate_missing, false)) AS journal_unpriced,
  COALESCE(f.external_flow, 0) + COALESCE(cj.carried_flow, 0) AS external_flow,
  COALESCE(f.income, 0) AS income,
  COALESCE(f.fees, 0) + COALESCE(f.trade_fees, 0) AS fees
FROM balances_by_date b
LEFT JOIN flows_by_date f ON f.date = b.date
LEFT JOIN carried_journals_by_date cj ON cj.date = b.date
LEFT JOIN arrivals_by_date arr ON arr.date = b.date
LEFT JOIN departures_by_date dep ON dep.date = b.date
LEFT JOIN openings_by_date o ON o.date = b.date
ORDER BY b.date"####
    )
}

pub(super) fn entry_fx_joins() -> String {
    let fx_entry = entry_rate_lookup(
        "entries.currency",
        "entries.date",
        "entry_accounts.currency",
    );
    let rate_entries_prev = rate_lookup(
        "entry_accounts.currency",
        "entries.date - 1",
        TARGET_CURRENCY,
    );
    format!(
        r####"-- Two steps, the same two the balance takes. First into the
-- ACCOUNT's currency on the entry's own date, preferring a rate the
-- entry carries itself, as Balance::SyncCache converts it before the
-- calculators apply it -- so the flow is the amount the balance
-- actually moved by. A stored rate is found the way SyncCache finds
-- it (see #entry_rate_lookup), so an entry the balance dropped for
-- want of a rate is NULL here too, and flagged.
LEFT JOIN LATERAL (
  SELECT CASE
    WHEN COALESCE(entries.currency, entry_accounts.currency) = entry_accounts.currency THEN 1::numeric
    WHEN /* fragment entry_custom_rate */ IS NOT NULL
      THEN CASE WHEN /* fragment entry_custom_rate */ > 0 THEN /* fragment entry_custom_rate */ END
    ELSE {fx_entry}
  END AS rate
) entry_fx ON TRUE
-- Then into the family's currency at the PREVIOUS day's rate,
-- because a start-of-day flow joins the opening capital, which is
-- itself valued at that rate. Mixing rates here is what would leave
-- a residual in `unexplained`. NULL at either step when the pair has
-- no rate: the amount then drops out of every sum and
-- flow_rate_missing says so.
LEFT JOIN LATERAL (
  SELECT {rate_entries_prev} AS rate
) fx ON TRUE"####
    )
}

pub(super) fn income_by_security_query() -> String {
    let entry_fx_joins = entry_fx_joins();
    let not_split_parent_sql = NOT_SPLIT_PARENT_SQL;
    format!(
        r####"WITH account_windows AS (
  SELECT
    account_window.account_id::uuid AS account_id,
    account_window.active_until_date::date AS active_until_date
  FROM jsonb_each_text(CAST(:active_until_json AS jsonb))
    AS account_window(account_id, active_until_date)
)
SELECT
  COALESCE(
    trades.security_id::text,
    LOWER(NULLIF(transactions.extra->>'security_id', '')),
    LOWER(NULLIF(transactions.extra->'security'->>'id', '')),
    -- A split part carries neither the label nor `extra`; the
    -- classifier reads the parent's label, and this its security.
    LOWER(NULLIF(flow_parent_transactions.extra->>'security_id', '')),
    LOWER(NULLIF(flow_parent_transactions.extra->'security'->>'id', ''))
  ) AS security_id,
  SUM(-entries.amount * entry_fx.rate * fx.rate) AS income
FROM entries
JOIN accounts entry_accounts ON entry_accounts.id = entries.account_id
LEFT JOIN account_windows flow_windows ON flow_windows.account_id = entries.account_id
/* fragment flow_class_joins */
{entry_fx_joins}
WHERE entries.account_id = ANY(array[:account_ids]::uuid[])
  -- The flows' window, so a scheduled dividend is in neither.
  AND entries.date BETWEEN :start_date AND LEAST(DATE :end_date, DATE :today)
  AND (flow_windows.active_until_date IS NULL OR entries.date <= flow_windows.active_until_date)
  AND {not_split_parent_sql}
  AND entry_fx.rate IS NOT NULL
  AND fx.rate IS NOT NULL
  AND /* fragment flow_class_sql */ = 'income'
GROUP BY 1"####
    )
}
