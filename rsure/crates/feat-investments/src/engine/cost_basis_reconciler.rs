//! Decides the cost basis and source a holding row takes when a new value
//! arrives. Port of Sure's `Holding::CostBasisReconciler`, plus the source
//! priority rules from `Holding`.
//!
//! Priority hierarchy: manual > calculated > provider > unknown.

use rust_decimal::Decimal;

/// Source priority, higher wins. A source missing from this table, including
/// no source at all, ranks 0.
const COST_BASIS_SOURCE_PRIORITY: [(&str, u8); 3] =
    [("provider", 1), ("calculated", 2), ("manual", 3)];

/// The holding row the reconciler compares an incoming value with.
#[derive(Debug, Clone, PartialEq)]
pub struct ExistingHolding {
    pub cost_basis: Option<Decimal>,
    pub cost_basis_source: Option<String>,
    pub cost_basis_locked: bool,
}

/// The value to store, its source, and whether the row must be written.
#[derive(Debug, Clone, PartialEq)]
pub struct Reconciled {
    pub cost_basis: Option<Decimal>,
    pub cost_basis_source: Option<String>,
    pub should_update: bool,
}

pub fn cost_basis_source_priority(source: Option<&str>) -> u8 {
    let Some(source) = source else {
        return 0;
    };
    COST_BASIS_SOURCE_PRIORITY
        .iter()
        .find(|(name, _)| *name == source)
        .map_or(0, |(_, priority)| *priority)
}

/// Whether `new_source` may overwrite the existing holding's cost basis.
pub fn cost_basis_replaceable_by(existing: &ExistingHolding, new_source: &str) -> bool {
    if existing.cost_basis_locked {
        return false;
    }

    // Unlocking a manual cost basis opts into recalculation, so only a
    // calculated value (from trades) may replace it.
    if existing.cost_basis_source.as_deref() == Some("manual") {
        return new_source == "calculated";
    }

    cost_basis_source_priority(Some(new_source))
        >= cost_basis_source_priority(existing.cost_basis_source.as_deref())
}

/// Reconciles an incoming cost basis with the existing holding, if any.
///
/// A provider value of zero or nil counts as unknown. A nil incoming value
/// never overwrites an existing one.
pub fn reconcile(
    existing: Option<&ExistingHolding>,
    incoming_cost_basis: Option<Decimal>,
    incoming_source: &str,
) -> Reconciled {
    let incoming_cost_basis = if incoming_source == "provider"
        && incoming_cost_basis.is_none_or(|basis| basis.is_zero())
    {
        None
    } else {
        incoming_cost_basis
    };

    let Some(existing) = existing else {
        return Reconciled {
            cost_basis: incoming_cost_basis,
            cost_basis_source: incoming_cost_basis.map(|_| incoming_source.to_owned()),
            should_update: true,
        };
    };

    if existing.cost_basis_locked {
        return keep_existing(existing);
    }

    if cost_basis_replaceable_by(existing, incoming_source)
        && let Some(incoming) = incoming_cost_basis
    {
        // Skip the write when nothing would change, which is common when
        // re-materializing.
        if existing.cost_basis_source.as_deref() == Some(incoming_source)
            && existing.cost_basis == Some(incoming)
        {
            return keep_existing(existing);
        }

        return Reconciled {
            cost_basis: Some(incoming),
            cost_basis_source: Some(incoming_source.to_owned()),
            should_update: true,
        };
    }

    keep_existing(existing)
}

fn keep_existing(existing: &ExistingHolding) -> Reconciled {
    Reconciled {
        cost_basis: existing.cost_basis,
        cost_basis_source: existing.cost_basis_source.clone(),
        should_update: false,
    }
}
