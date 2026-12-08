//! SQL fragments shared by the balance engine, copied from Sure's `Entry` scopes.

/// `Entry::PENDING_PROVIDERS`, sorted.
pub const PENDING_PROVIDERS: [&str; 10] = [
    "akahu",
    "enable_banking",
    "financekit",
    "lunchflow",
    "mercury",
    "monobank",
    "plaid",
    "redbark",
    "simplefin",
    "up",
];

/// `Transaction::PENDING_FLAG_FALSE_VALUES_SQL`: the stored flag values that don't mark a
/// transaction pending (`ActiveModel::Type::Boolean::FALSE_VALUES` strings, plus the empty one).
const PENDING_FLAG_FALSE_VALUES_SQL: &str = "'0', 'f', 'F', 'false', 'FALSE', 'off', 'OFF', ''";

/// `Transaction::PENDING_CHECK_SQL`: whether the transaction aliased `t` is pending at any provider.
pub fn pending_check() -> String {
    let terms: Vec<String> = PENDING_PROVIDERS
        .iter()
        .map(|provider| {
            format!(
                "COALESCE(t.extra -> '{provider}' ->> 'pending', '') NOT IN ({PENDING_FLAG_FALSE_VALUES_SQL})"
            )
        })
        .collect();
    format!("({})", terms.join(" OR "))
}

/// `Entry.excluding_pending` over the entries table or alias `entries`.
pub fn excluding_pending(entries: &str) -> String {
    format!(
        "({entries}.entryable_type != 'Transaction' OR NOT EXISTS ( \
           SELECT 1 FROM transactions t WHERE t.id = {entries}.entryable_id AND {}))",
        pending_check()
    )
}

/// `Entry.excluding_split_parents`.
pub fn excluding_split_parents(entries: &str) -> String {
    format!("NOT EXISTS (SELECT 1 FROM entries ce WHERE ce.parent_entry_id = {entries}.id)")
}
