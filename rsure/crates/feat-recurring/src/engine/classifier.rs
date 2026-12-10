//! Rule-based first guess at what a detected charge is: a subscription (a service auto-charging a
//! card on file), an installment plan, or a bill (an obligation the user pays). Port of Sure's
//! `RecurringTransaction::Classifier`.
//!
//! Transparent by design: keyword lists and three heuristics, no scoring. The result is only a
//! default, since the kind stays user-editable and detection never reclassifies after creation.

use kernel::models::{Account, BillType};
use rust_decimal::Decimal;
use uuid::Uuid;

/// Services that are subscriptions essentially always.
pub const SUBSCRIPTION_KEYWORDS: &[&str] = &[
    "netflix",
    "spotify",
    "hulu",
    "disney",
    "hbo",
    "hbo max",
    "paramount",
    "peacock",
    "crunchyroll",
    "youtube",
    "prime",
    "audible",
    "kindle",
    "icloud",
    "apple.com/bill",
    "google one",
    "playstation",
    "xbox",
    "nintendo",
    "twitch",
    "patreon",
    "substack",
    "onlyfans",
    "dropbox",
    "github",
    "openai",
    "anthropic",
    "claude",
    "chatgpt",
    "midjourney",
    "canva",
    "adobe",
    "microsoft 365",
    "office 365",
    "notion",
    "slack",
    "zoom",
    "1password",
    "lastpass",
    "bitwarden",
    "nordvpn",
    "expressvpn",
    "sirius",
    "pandora",
    "tidal",
    "deezer",
    "duolingo",
    "headspace",
    "calm",
    "grammarly",
    "peloton",
    "planet fitness",
    "la fitness",
    "grok",
    "x.ai",
    "xai",
];

/// Wording that marks classic push-payment obligations: utilities, telecom, insurance, housing,
/// taxes. A trailing `*` marks a stem that may carry a suffix (`utilit*` reaches "utilities").
pub const BILL_KEYWORDS: &[&str] = &[
    "electric",
    "power",
    "energy",
    "gas",
    "water",
    "sewer",
    "utility",
    "utilit*",
    "insurance",
    "insur*",
    "mortgage",
    "rent",
    "lease",
    "loan",
    "hoa",
    "property",
    "tax",
    "comcast",
    "xfinity",
    "spectrum",
    "cox",
    "centurylink",
    "frontier",
    "at&t",
    "verizon",
    "t-mobile",
    "tmobile",
    "mint mobile",
    "wireless",
    "phone",
    "internet",
    "interest",
    "finance charge",
];

/// Buy-now-pay-later and financing: a fixed run of payments, then done.
pub const INSTALLMENT_KEYWORDS: &[&str] = &[
    "klarna", "affirm", "afterpay", "sezzle", "zip pay", "uplift",
];

/// Push-payment fingerprints in raw descriptors.
pub const ACH_MARKERS: &[&str] = &[
    "ach",
    "web pmt",
    "webpmt",
    "billpay",
    "bill pay",
    "online pmt",
    "e-pay",
    "epay",
];

/// Explicit autopay wording banks stamp onto a descriptor. "auto pay" and "auto pmt" are left out:
/// on a car loan or policy they read as "automobile payment", and a false match would drop the
/// bill off the needs-action list.
pub const AUTOPAY_MARKERS: &[&str] = &[
    "autopay",
    "autopmt",
    "autodraft",
    "auto draft",
    "auto-draft",
    "autodebit",
    "auto debit",
    "auto-debit",
];

/// Above this, a flat recurring charge is more likely rent-or-service than a streaming plan.
pub const SUBSCRIPTION_AMOUNT_CEILING: Decimal = Decimal::from_parts(150, 0, 0, false, 0);

/// One entry of the cluster being classified: its amount and its transaction's category. The
/// category lives on the transaction row, not on the entry, so the caller pairs the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterEntry {
    pub amount: Decimal,
    pub category_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub bill_type: BillType,
    pub category_id: Option<Uuid>,
    pub autopay: bool,
}

/// Classifies a cluster of entries named `name`. `account` is the account they posted to; only its
/// accountable type matters.
pub fn classify(name: &str, entries: &[ClusterEntry], account: Option<&Account>) -> Classification {
    let name = name.to_lowercase();
    let bill_type = if matches_any(&name, INSTALLMENT_KEYWORDS) {
        BillType::Installment
    } else if is_subscription(&name, entries, account) {
        BillType::Subscription
    } else {
        BillType::Bill
    };

    Classification {
        bill_type,
        category_id: modal_category_id(entries),
        // Subscriptions and BNPL plans are auto-charges: on the list, not a task. A bill defaults
        // to needing action, but explicit autopay wording in the descriptor overrides that default.
        // The biller said so directly, so no other heuristic gets a vote.
        autopay: bill_type != BillType::Bill || matches_any(&name, AUTOPAY_MARKERS),
    }
}

fn is_subscription(name: &str, entries: &[ClusterEntry], account: Option<&Account>) -> bool {
    if matches_any(name, BILL_KEYWORDS) || matches_any(name, ACH_MARKERS) {
        return false;
    }
    if matches_any(name, SUBSCRIPTION_KEYWORDS) {
        return true;
    }
    // No name signal: an identical-to-the-cent modest charge on a credit card is the shape of a
    // card-on-file service.
    flat_amounts(entries) && modest_amount(entries) && is_credit_card(account)
}

/// Whole-word keyword matching. A substring test let "max" claim Maxwell Plumbing and "gas" claim a
/// gastropub, and a false subscription match also set autopay. A keyword ending in `*` is a stem
/// that may carry a suffix, so `utilit*` reaches "utilities" without a bare stem matching inside
/// unrelated words.
fn matches_any(name: &str, keywords: &[&str]) -> bool {
    keywords
        .iter()
        .any(|keyword| match keyword.strip_suffix('*') {
            Some(stem) => contains_word_start(name, stem),
            None => contains_word(name, keyword),
        })
}

/// Whether `word` occurs in `name` with a word boundary on both ends (Ruby's `\bword\b`).
fn contains_word(name: &str, word: &str) -> bool {
    let first = word.chars().next().is_some_and(is_word_char);
    let last = word.chars().next_back().is_some_and(is_word_char);
    occurrences(name, word).any(|(before, after)| before != first && after != last)
}

/// Whether `stem` occurs in `name` at a word start (Ruby's `\bstem\w*`).
fn contains_word_start(name: &str, stem: &str) -> bool {
    let first = stem.chars().next().is_some_and(is_word_char);
    occurrences(name, stem).any(|(before, _)| before != first)
}

/// Each occurrence of `needle` in `haystack`, as whether a word character precedes it and whether
/// one follows it. Overlapping occurrences all count, as they do for a regular expression.
fn occurrences<'a>(haystack: &'a str, needle: &'a str) -> impl Iterator<Item = (bool, bool)> + 'a {
    haystack.char_indices().filter_map(move |(start, _)| {
        if !haystack[start..].starts_with(needle) {
            return None;
        }
        let before = haystack[..start]
            .chars()
            .next_back()
            .is_some_and(is_word_char);
        let after = haystack[start + needle.len()..]
            .chars()
            .next()
            .is_some_and(is_word_char);
        Some((before, after))
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Every entry has the same absolute amount.
fn flat_amounts(entries: &[ClusterEntry]) -> bool {
    match entries.first() {
        Some(first) => entries
            .iter()
            .all(|entry| entry.amount.abs() == first.amount.abs()),
        None => false,
    }
}

fn modest_amount(entries: &[ClusterEntry]) -> bool {
    entries
        .first()
        .is_some_and(|entry| entry.amount.abs() <= SUBSCRIPTION_AMOUNT_CEILING)
}

fn is_credit_card(account: Option<&Account>) -> bool {
    account.and_then(|account| account.accountable_type.as_deref()) == Some("CreditCard")
}

/// The most common category across the cluster. A tie goes to the category seen first, as Ruby's
/// `tally.max_by` does.
fn modal_category_id(entries: &[ClusterEntry]) -> Option<Uuid> {
    let mut counts: Vec<(Uuid, usize)> = Vec::new();
    for category_id in entries.iter().filter_map(|entry| entry.category_id) {
        match counts.iter_mut().find(|(id, _)| *id == category_id) {
            Some((_, count)) => *count += 1,
            None => counts.push((category_id, 1)),
        }
    }
    counts
        .into_iter()
        .fold(
            None,
            |best: Option<(Uuid, usize)>, (id, count)| match best {
                Some((_, best_count)) if best_count >= count => best,
                _ => Some((id, count)),
            },
        )
        .map(|(id, _)| id)
}
