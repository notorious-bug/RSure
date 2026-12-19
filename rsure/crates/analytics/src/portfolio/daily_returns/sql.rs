//! The SQL helpers `Portfolio::DailyReturns` builds its queries from, as plain functions. The ones
//! the Ruby class exposes as class methods (`entry_custom_rate_sql`, `entry_rate_lookup`,
//! `journal_sql`, `unpriced_journal_out_sql`) are public: the investment statement reads them too.

use crate::portfolio::flow_classifier::TRANSFER_LABEL;

/// The bind the family's currency goes in.
pub(super) const TARGET_CURRENCY: &str = ":target_currency";

/// `Security::Split::QTY_SCALE`.
pub(super) const SPLIT_QTY_SCALE: u32 = 18;

/// Excluded entries count as flows (the balance still applied them); a split parent does not,
/// because the balance skips it and its children carry the amount.
pub(super) const NOT_SPLIT_PARENT_SQL: &str = "NOT EXISTS (SELECT 1 FROM entries split_children WHERE split_children.parent_entry_id = entries.id)";

/// Collapse every run of whitespace to one space, as Rails' `squish` does.
pub(super) fn squish(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The rate an entry carries itself (`extra["exchange_rate"]` on its trade or transaction, read from
/// the jsonb expression `extra`), which the balance sync prefers to the table's. Stored as a number,
/// but a row written to `extra` directly can hold a decimal string, which is accepted too; anything
/// else is not cast, so it cannot fail the query.
pub fn entry_custom_rate_sql(extra: &str) -> String {
    squish(&format!(
        "(CASE jsonb_typeof({extra}->'exchange_rate')
           WHEN 'number' THEN ({extra}->>'exchange_rate')::numeric
           WHEN 'string' THEN CASE WHEN {extra}->>'exchange_rate' ~ '^[[:space:]]*[+-]?([0-9]{{1,20}}([.][0-9]{{0,20}})?|[.][0-9]{{1,20}})[[:space:]]*$'
                                   THEN ({extra}->>'exchange_rate')::numeric END
         END)"
    ))
}

/// A stored rate as the balance sync finds one for an entry: the entry's own date, else the nearest
/// rate up to `NEAREST_RATE_LOOKBACK_DAYS` before it. Never carried further forward and never back.
/// A non-positive rate is NULL too.
pub fn entry_rate_lookup(currency: &str, date: &str, to: &str) -> String {
    let lookback = kernel::fx::NEAREST_RATE_LOOKBACK_DAYS;
    squish(&format!(
        "CASE
           WHEN {currency} = {to} THEN 1::numeric
           ELSE (SELECT CASE WHEN r.rate > 0 THEN r.rate END FROM exchange_rates r
                  WHERE r.from_currency = {currency}
                    AND r.to_currency = {to}
                    AND r.date BETWEEN {date} - {lookback} AND {date}
                  ORDER BY r.date DESC LIMIT 1)
         END"
    ))
}

/// A security journal: a Transfer-labelled trade with no cash amount. Deliberately not every trade
/// classified external: a Contribution or Withdrawal trade carries a real cash amount that must keep
/// flowing at its amount rather than being revalued from a position.
pub fn journal_sql(entry: &str, trade: &str) -> String {
    format!(
        "{entry}.entryable_type = 'Trade' AND {trade}.investment_activity_label = '{TRANSFER_LABEL}' AND {entry}.amount = 0"
    )
}

/// A journal out that nothing prices on its day: no holdings row and no price on the trade, its units
/// then counting in the day's net sale, or a holdings row at 0. Narrower than
/// [`journal_out_unpriced_sql`].
pub fn unpriced_journal_out_sql(
    entry: &str,
    trade: &str,
    holding: &str,
    unheld_day: &str,
) -> String {
    let journal = journal_sql(entry, trade);
    squish(&format!(
        "({journal}
           AND {trade}.qty < 0
           AND (({holding}.price IS NULL AND NOT COALESCE({trade}.price > 0, false)
                 AND {unheld_day}.net_qty < 0)
                OR {holding}.price <= 0))"
    ))
}

/// Carry the last known rate forward, then fall back to the earliest one ahead. Both halves matter:
/// without the first a weekend converts at parity, and without the second an account that predates
/// the family's rate history does. NULL when the pair has no rate at all.
pub(super) fn rate_lookup(currency: &str, date: &str, to: &str) -> String {
    squish(&format!(
        "CASE
           WHEN {currency} = {to} THEN 1::numeric
           ELSE COALESCE(
             (SELECT r.rate FROM exchange_rates r
               WHERE r.from_currency = {currency}
                 AND r.to_currency = {to}
                 AND r.date <= {date}
               ORDER BY r.date DESC LIMIT 1),
             (SELECT r.rate FROM exchange_rates r
               WHERE r.from_currency = {currency}
                 AND r.to_currency = {to}
                 AND r.date > {date}
               ORDER BY r.date ASC LIMIT 1)
           )
         END"
    ))
}

/// A journal out with no positive price on its holdings row. Broader than
/// [`unpriced_journal_out_sql`]: no trade-price or net-sale arms, and the caller adds the journal
/// predicate.
pub(super) fn journal_out_unpriced_sql() -> &'static str {
    "(trades.qty < 0 AND (journal_holdings.price IS NULL OR journal_holdings.price <= 0))"
}

pub(super) fn entry_custom_rate() -> String {
    entry_custom_rate_sql("COALESCE(trades.extra, transactions.extra)")
}

/// A journal's value, as the flow it is. Priced on its own day, qty times that day's holding price.
/// A journal out on a day with no price is valued from the day before, scaled through any split
/// going ex after that row and on or before the journal.
pub(super) fn journal_value_sql() -> String {
    squish(&format!(
        "CASE
           WHEN journal_holdings.price > 0 THEN trades.qty * journal_holdings.price * journal_fx.rate
           WHEN {out}
             THEN trades.qty * journal_prior_splits.denominator / journal_prior_splits.numerator * journal_prior.price * journal_prior_fx.rate
         END",
        out = journal_out_unpriced_sql()
    ))
}

/// The product of the ratios of a security's splits going ex after `from` and on or before `to`, as
/// an exact numerator and denominator (1 and 1 when there are none).
pub(super) fn split_product_sql(from: &str, to: &str) -> String {
    squish(&format!(
        "SELECT COALESCE(ROUND(EXP(SUM(LN(s.numerator::numeric)))), 1) AS numerator,
                COALESCE(ROUND(EXP(SUM(LN(s.denominator::numeric)))), 1) AS denominator
         FROM security_splits s
         WHERE s.security_id = trades.security_id
           AND s.ex_date > {from}
           AND s.ex_date <= {to}"
    ))
}

/// A buy's or sell's commission that its entry amount includes: amount = qty x price + fee, within
/// half the fee.
pub(super) fn trade_commission_sql() -> String {
    squish(
        "(entries.entryable_type = 'Trade'
           AND /* fragment flow_class_sql */ = 'internal'
           AND trades.fee > 0
           AND trades.qty <> 0
           AND trades.currency = entries.currency
           AND ABS(entries.amount - (trades.qty * trades.price + trades.fee)) < trades.fee / 2)",
    )
}

pub(super) fn entry_rate_missing_sql() -> String {
    squish(&format!(
        "((entry_fx.rate IS NULL OR fx.rate IS NULL)
           AND (entries.amount <> 0 OR {commission})
           AND NOT COALESCE(({predicate}), false))",
        commission = trade_commission_sql(),
        predicate = "/* fragment journal_predicate */"
    ))
}

pub(super) fn journal_rate_missing_sql() -> String {
    squish(&format!(
        "((journal_fx.rate IS NULL
            AND journal_holdings.price > 0
            AND trades.qty <> 0
            AND /* fragment journal_predicate */)
          OR (journal_prior_fx.rate IS NULL
            AND journal_prior.currency IS NOT NULL
            AND journal_prior.price > 0
            AND {out}
            AND /* fragment journal_predicate */))",
        out = journal_out_unpriced_sql()
    ))
}

pub(super) fn journal_unpriced_sql() -> String {
    squish(&format!(
        "(/* fragment journal_predicate */
           AND (trades.qty IS NULL
                OR (trades.qty <> 0
                    AND NOT COALESCE((journal_holdings.price > 0 AND journal_fx.rate IS NOT NULL)
                                     OR ({out}
                                         AND journal_holdings.qty = 0
                                         AND journal_prior.price IS NOT NULL
                                         AND (journal_prior.price = 0 OR journal_prior_fx.rate IS NOT NULL)), false))))",
        out = journal_out_unpriced_sql()
    ))
}

/// The journal's own flow has no value: [`journal_unpriced_sql`] without its requirement that an
/// outbound journal emptied the position, since the units that stayed do not change what left.
pub(super) fn journal_flow_unvalued_sql() -> String {
    squish(&format!(
        "(/* fragment journal_predicate */
           AND (trades.qty IS NULL
                OR (trades.qty <> 0
                    AND NOT COALESCE((journal_holdings.price > 0 AND journal_fx.rate IS NOT NULL)
                                     OR ({out}
                                         AND journal_prior.price IS NOT NULL
                                         AND (journal_prior.price = 0 OR journal_prior_fx.rate IS NOT NULL)), false))))",
        out = journal_out_unpriced_sql()
    ))
}

pub(super) fn external_flow_class_sql() -> &'static str {
    "/* fragment flow_class_sql */ IN ('external_inflow', 'external_outflow')"
}
