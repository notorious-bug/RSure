-- Identical read-only projection on the independently processed Rails and Rust databases.
-- Sort on typed columns, not the rendered JSON: jsonb ordering compares amounts as text, which
-- follows the database collation and differs between servers. Keep decimals exact.
SELECT jsonb_build_object(
  'currency', a.currency, 'balance', a.balance::text, 'cash_balance', a.cash_balance::text,
  'holdings', ARRAY(
    SELECT jsonb_build_object('date', h.date, 'ticker', s.ticker, 'currency', h.currency,
      'quantity', h.qty::text, 'price', h.price::text, 'value', h.amount::text,
      'cost_basis', h.cost_basis::text)
    FROM holdings h JOIN securities s ON s.id = h.security_id
    WHERE h.account_id = a.id ORDER BY h.date, s.ticker, h.qty, h.price
  ),
  'trades', ARRAY(
    SELECT jsonb_build_object('date', e.date, 'ticker', s.ticker, 'currency', e.currency,
      'quantity', t.qty::text, 'price', t.price::text, 'amount', e.amount::text, 'fee', t.fee::text)
    FROM entries e JOIN trades t ON t.id = e.entryable_id JOIN securities s ON s.id = t.security_id
    WHERE e.account_id = a.id AND e.entryable_type = 'Trade' ORDER BY e.date, s.ticker, e.amount, t.qty
  ),
  'cash', ARRAY(
    SELECT jsonb_build_object('date', e.date, 'currency', e.currency, 'amount', e.amount::text)
    FROM entries e WHERE e.account_id = a.id AND e.entryable_type = 'Transaction' ORDER BY e.date, e.currency, e.amount
  ),
  'historical_balances', ARRAY(
    SELECT jsonb_build_object('date', b.date, 'currency', b.currency,
      'balance', b.balance::text, 'cash_balance', b.cash_balance::text)
    FROM balances b WHERE b.account_id = a.id ORDER BY b.date, b.currency, b.balance
  )
) FROM accounts a WHERE a.id = $1
