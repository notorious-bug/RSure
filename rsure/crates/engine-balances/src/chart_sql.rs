//! The series queries, as in Sure's `Balance::ChartSeriesBuilder`, with positional binds:
//! `$1` start date, `$2` end date, `$3` interval, `$4` target currency, `$5` sign multiplier (balance
//! query only), `$6` account active-until dates as JSON, `$7` account ids. The gains query has
//! no sign multiplier, so its last two are `$5` and `$6`.

pub const BALANCE_SQL: &str = r#"WITH dates AS (
  SELECT generate_series($1::date, $2::date, $3::text::interval)::date AS date
  UNION DISTINCT
  SELECT $2::date  -- Ensure end date is included
),
account_windows AS (
  SELECT
    account_window.account_id::uuid AS account_id,
    account_window.active_until_date::date AS active_until_date
  FROM jsonb_each_text(CAST($6::text AS jsonb))
    AS account_window(account_id, active_until_date)
),
selected_accounts AS (
  SELECT accounts.*, account_windows.active_until_date
  FROM accounts
  LEFT JOIN account_windows ON account_windows.account_id = accounts.id
  WHERE accounts.id = ANY($7::uuid[])
)
SELECT
  d.date,
  BOOL_OR(last_bal.end_balance IS NOT NULL AND (CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END) IS NOT NULL) AS has_valued_balance,
  ARRAY_AGG(DISTINCT accounts.currency) FILTER (
    WHERE accounts.currency <> $4
      AND last_bal.end_balance <> 0 AND (er.rate IS NULL OR er.rate <= 0)
  ) AS missing_currencies,
  -- Use flows_factor: already handles asset (+1) vs liability (-1)
  COALESCE(SUM(last_bal.end_balance * last_bal.flows_factor * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer), 0) AS end_balance,
  COALESCE(SUM(last_bal.end_cash_balance * last_bal.flows_factor * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer), 0) AS end_cash_balance,
  -- Holdings only for assets (flows_factor = 1)
  COALESCE(SUM(
    CASE WHEN last_bal.flows_factor = 1
      THEN last_bal.end_non_cash_balance
      ELSE 0
    END * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer
  ), 0) AS end_holdings_balance,
  -- Previous balances: the level at the start of the date. A row dated on the date gives its
  -- start columns. A row carried forward from an earlier day is a level already reached, so its
  -- end columns are the opening level; its start columns describe that earlier day.
  COALESCE(SUM(
    CASE WHEN last_bal.date = d.date THEN last_bal.start_balance ELSE last_bal.end_balance END
      * last_bal.flows_factor * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer
  ), 0) AS start_balance,
  COALESCE(SUM(
    CASE WHEN last_bal.date = d.date THEN last_bal.start_cash_balance ELSE last_bal.end_cash_balance END
      * last_bal.flows_factor * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer
  ), 0) AS start_cash_balance,
  COALESCE(SUM(
    CASE WHEN last_bal.flows_factor = 1
      THEN CASE WHEN last_bal.date = d.date THEN last_bal.start_non_cash_balance ELSE last_bal.end_non_cash_balance END
      ELSE 0
    END * CASE WHEN accounts.currency = $4 THEN 1 WHEN er.rate > 0 THEN er.rate END * $5::integer
  ), 0) AS start_holdings_balance
FROM dates d
LEFT JOIN selected_accounts accounts
  ON accounts.active_until_date IS NULL OR d.date <= accounts.active_until_date
LEFT JOIN LATERAL (
  SELECT b.date,
         b.end_balance,
         b.end_cash_balance,
         b.end_non_cash_balance,
         b.start_balance,
         b.start_cash_balance,
         b.start_non_cash_balance,
         b.flows_factor
  FROM balances b
  WHERE b.account_id = accounts.id
    AND b.currency = accounts.currency
    AND b.date <= d.date
  ORDER BY b.date DESC
  LIMIT 1
) last_bal ON TRUE
LEFT JOIN LATERAL (
  SELECT COALESCE(
    (SELECT er.rate
     FROM exchange_rates er
     WHERE er.from_currency = accounts.currency
       AND er.to_currency = $4
       AND er.date <= d.date
       AND er.rate > 0
     ORDER BY er.date DESC
     LIMIT 1),
    (SELECT er.rate
     FROM exchange_rates er
     WHERE er.from_currency = accounts.currency
       AND er.to_currency = $4
       AND er.date > d.date
       AND er.rate > 0
     ORDER BY er.date ASC
     LIMIT 1)
  ) AS rate
) er ON TRUE
GROUP BY d.date
ORDER BY d.date"#;

pub const GAINS_SQL: &str = r#"WITH dates AS (
  SELECT generate_series($1::date, $2::date, $3::text::interval)::date AS date
  UNION DISTINCT
  SELECT $2::date  -- Ensure end date is included
),
account_windows AS (
  SELECT
    account_window.account_id::uuid AS account_id,
    account_window.active_until_date::date AS active_until_date
  FROM jsonb_each_text(CAST($5::text AS jsonb))
    AS account_window(account_id, active_until_date)
),
selected_accounts AS (
  SELECT accounts.*, account_windows.active_until_date
  FROM accounts
  LEFT JOIN account_windows ON account_windows.account_id = accounts.id
  WHERE accounts.id = ANY($6::uuid[])
),
account_securities AS (
  SELECT DISTINCT h.account_id, h.security_id
  FROM holdings h
  WHERE h.account_id = ANY($6::uuid[])
),
-- Each account's provider snapshot dates, and the date the next one starts.
provider_dates AS MATERIALIZED (
  SELECT
    snapshot.account_id,
    snapshot.date,
    LEAD(snapshot.date) OVER (PARTITION BY snapshot.account_id ORDER BY snapshot.date) AS next_date
  FROM (
    SELECT DISTINCT h.account_id, h.date
    FROM holdings h
    WHERE h.account_id = ANY($6::uuid[])
      AND h.account_provider_id IS NOT NULL
  ) snapshot
),
-- The account's latest provider snapshot on or before each series date. Resolved
-- once per (date, account) here: as a lateral beside the security join, Postgres
-- re-scanned the account's holdings for every (date, security).
provider_snapshots AS MATERIALIZED (
  SELECT d.date, pd.account_id, pd.date AS snapshot_date
  FROM dates d
  JOIN provider_dates pd
    ON pd.date <= d.date
   AND (pd.next_date IS NULL OR d.date < pd.next_date)
),
daily_gains AS (
  SELECT
    d.date,
    COALESCE(SUM(
      CASE
        WHEN last_basis.cost_basis IS NOT NULL
          AND (
            provider_snapshot.snapshot_date IS NULL
            OR EXISTS (
              SELECT 1
              FROM holdings ph
              WHERE ph.account_id = accounts.id
                AND ph.security_id = sec.security_id
                AND ph.account_provider_id IS NOT NULL
                AND ph.date = provider_snapshot.snapshot_date
                AND ph.qty <> 0
            )
            -- Acquired since that snapshot: the reverse calculator rebuilds the
            -- position from its trades until the next snapshot reports it. A sale
            -- cannot open a position the snapshot lacks, so only a buy counts.
            OR EXISTS (
              SELECT 1
              FROM entries te
              JOIN trades t ON t.id = te.entryable_id
              WHERE te.entryable_type = 'Trade'
                AND te.account_id = accounts.id
                AND t.security_id = sec.security_id
                AND t.qty > 0
                AND te.date > provider_snapshot.snapshot_date
                AND te.date <= d.date
            )
          )
        THEN (last_h.amount - (last_basis.cost_basis * last_h.qty)) * CASE WHEN last_h.currency = $4 THEN 1 ELSE er.rate END
        ELSE 0
      END
    ), 0) AS gains
  FROM dates d
  LEFT JOIN selected_accounts accounts
    ON accounts.active_until_date IS NULL OR d.date <= accounts.active_until_date
  LEFT JOIN provider_snapshots provider_snapshot
    ON provider_snapshot.date = d.date
   AND provider_snapshot.account_id = accounts.id
  LEFT JOIN account_securities sec ON sec.account_id = accounts.id
  LEFT JOIN LATERAL (
    SELECT h.date, h.amount, h.qty, h.currency
    FROM holdings h
    WHERE h.account_id = accounts.id
      AND h.security_id = sec.security_id
      AND h.date <= d.date
    ORDER BY h.date DESC
    LIMIT 1
  ) last_h ON TRUE
  -- Cost basis is looked up separately from the latest row that has a usable one:
  -- gap-filled holding rows (weekends, price-history gaps) are persisted without
  -- cost_basis even though the position and basis are unchanged, so the basis is
  -- carried forward from the last real snapshot instead of zeroing those points.
  -- A calculated zero carries the same way, except past a later row the
  -- materializer cleared as unknown (a transfer in): no cost, no source and not
  -- a provider's row. A provider's row is never written by the materializer,
  -- so a missing cost there does not stop the carry.
  LEFT JOIN LATERAL (
    SELECT h2.cost_basis
    FROM holdings h2
    WHERE h2.account_id = accounts.id
      AND h2.security_id = sec.security_id
      AND h2.date <= d.date
      AND h2.cost_basis IS NOT NULL
      AND (
        h2.cost_basis_locked
        OR h2.cost_basis > 0
        OR (
          h2.cost_basis_source = 'calculated'
          AND NOT EXISTS (
            SELECT 1
            FROM holdings cleared
            WHERE cleared.account_id = h2.account_id
              AND cleared.security_id = h2.security_id
              AND cleared.date > h2.date
              AND cleared.date <= last_h.date
              AND cleared.cost_basis IS NULL
              AND cleared.cost_basis_source IS NULL
              AND cleared.account_provider_id IS NULL
          )
        )
      )
    ORDER BY h2.date DESC
    LIMIT 1
  ) last_basis ON TRUE
  LEFT JOIN LATERAL (
    SELECT COALESCE(
      (SELECT er.rate
       FROM exchange_rates er
       WHERE er.from_currency = last_h.currency
         AND er.to_currency = $4
         AND er.date <= d.date
         AND er.rate > 0
       ORDER BY er.date DESC
       LIMIT 1),
      (SELECT er.rate
       FROM exchange_rates er
       WHERE er.from_currency = last_h.currency
         AND er.to_currency = $4
         AND er.date > d.date
         AND er.rate > 0
       ORDER BY er.date ASC
       LIMIT 1)
    ) AS rate
  ) er ON TRUE
  GROUP BY d.date
)
SELECT
  dg.date,
  dg.gains AS end_gains,
  COALESCE(LAG(dg.gains) OVER (ORDER BY dg.date), dg.gains) AS start_gains
FROM daily_gains dg
ORDER BY dg.date"#;
