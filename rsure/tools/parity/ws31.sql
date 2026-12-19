-- Identical read-only projection on the independently processed Rails and Rust databases.
-- Sort whole rows to preserve duplicates without comparing generated UUIDs. Keep decimals exact.
SELECT jsonb_build_object(
  'currency', a.currency, 'balance', a.balance::text, 'cash_balance', a.cash_balance::text,
  'holdings', ARRAY(
    SELECT jsonb_build_object('date', h.date, 'ticker', s.ticker, 'currency', h.currency,
      'quantity', h.qty::text, 'price', h.price::text, 'value', h.amount::text,
      'cost_basis', h.cost_basis::text)
    FROM holdings h JOIN securities s ON s.id = h.security_id
    WHERE h.account_id = a.id ORDER BY 1
  ),
  'trades', ARRAY(
    SELECT jsonb_build_object('date', e.date, 'ticker', s.ticker, 'currency', e.currency,
      'quantity', t.qty::text, 'price', t.price::text, 'amount', e.amount::text, 'fee', t.fee::text)
    FROM entries e JOIN trades t ON t.id = e.entryable_id JOIN securities s ON s.id = t.security_id
    WHERE e.account_id = a.id AND e.entryable_type = 'Trade' ORDER BY 1
  ),
  'cash', ARRAY(
    SELECT jsonb_build_object('date', e.date, 'currency', e.currency, 'amount', e.amount::text)
    FROM entries e WHERE e.account_id = a.id AND e.entryable_type = 'Transaction' ORDER BY 1
  ),
  'historical_balances', ARRAY(
    SELECT jsonb_build_object('date', b.date, 'currency', b.currency,
      'balance', b.balance::text, 'cash_balance', b.cash_balance::text)
    FROM balances b WHERE b.account_id = a.id ORDER BY 1
  )
) FROM accounts a WHERE a.id = $1
