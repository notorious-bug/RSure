//! Sure's `BudgetCategory`: one line of a budget, its group, and the move between two lines.

use std::ops::Deref;

use analytics::category::CategoryKind;
use analytics::income_statement::CategoryKey;
use kernel::db::Db;
use kernel::money::{ExchangeError, Money};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sqlx::FromRow;
use uuid::Uuid;

use crate::budget::{Budget, DonutSegment};

pub const NEAR_LIMIT_PERCENT: u32 = 90;

/// The category of a line: a real one, or the synthetic Uncategorized.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryInfo {
    pub id: Option<Uuid>,
    pub kind: CategoryKind,
    pub name: String,
    pub color: String,
    pub lucide_icon: String,
    pub parent_id: Option<Uuid>,
}

impl CategoryInfo {
    /// `Category.uncategorized`.
    pub fn uncategorized() -> Self {
        let synthetic = analytics::category::Category::uncategorized();
        Self {
            id: None,
            kind: CategoryKind::Uncategorized,
            name: synthetic.name,
            color: synthetic.color,
            lucide_icon: synthetic.lucide_icon,
            parent_id: None,
        }
    }

    /// `Category#display_name`.
    pub fn display_name(&self) -> String {
        feat_taxonomy::models::category::display_name(&self.name)
    }

    /// `Category#filter_value`.
    pub fn filter_value(&self) -> String {
        if self.kind == CategoryKind::Uncategorized {
            analytics::category::UNCATEGORIZED_FILTER_VALUE.to_string()
        } else {
            self.name.clone()
        }
    }
}

/// What a line's open bills still reserve inside the period (`bills_reservation`).
#[derive(Debug, Clone, PartialEq)]
pub struct Reservation {
    pub total: Decimal,
    pub currency: String,
    pub unconvertible: i64,
}

/// A `budget_categories` row with its category.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetCategory {
    pub id: Uuid,
    pub budget_id: Uuid,
    pub category_id: Option<Uuid>,
    /// The stored allocation (`self[:budgeted_spending]`).
    pub budgeted_spending: Decimal,
    pub currency: String,
    /// The stored carry (`self[:rolled_over_amount]`); see [`Bc::rolled_over_amount`].
    pub rolled_over_amount_stored: Decimal,
    pub rollover_enabled: bool,
    pub category: CategoryInfo,
    /// False for the synthetic Uncategorized line.
    pub persisted: bool,
}

#[derive(FromRow)]
struct LineRow {
    id: Uuid,
    budget_id: Uuid,
    category_id: Uuid,
    budgeted_spending: Decimal,
    currency: String,
    rolled_over_amount: Decimal,
    rollover_enabled: bool,
    name: String,
    color: String,
    lucide_icon: String,
    parent_id: Option<Uuid>,
}

impl BudgetCategory {
    /// `BudgetCategory.uncategorized`: the id is the UUIDv5 of "uncategorized" in the URL namespace.
    pub fn uncategorized(budget_id: Uuid, currency: &str) -> Self {
        Self {
            id: uncategorized_id(),
            budget_id,
            category_id: None,
            budgeted_spending: Decimal::ZERO,
            currency: currency.to_string(),
            rolled_over_amount_stored: Decimal::ZERO,
            rollover_enabled: false,
            category: CategoryInfo::uncategorized(),
            persisted: false,
        }
    }

    /// The lines of a budget with their categories (`budget_categories.includes(:category)`).
    pub async fn for_budget(db: &Db, budget_id: Uuid) -> sqlx::Result<Vec<BudgetCategory>> {
        let rows: Vec<LineRow> = sqlx::query_as(
            "SELECT bc.id, bc.budget_id, bc.category_id, bc.budgeted_spending, bc.currency, \
                    bc.rolled_over_amount, bc.rollover_enabled, c.name, c.color, c.lucide_icon, c.parent_id \
             FROM budget_categories bc JOIN categories c ON c.id = bc.category_id \
             WHERE bc.budget_id = $1 ORDER BY bc.created_at, bc.id",
        )
        .bind(budget_id)
        .fetch_all(db)
        .await?;
        Ok(rows.into_iter().map(Self::from_row).collect())
    }

    /// One line by id, with its category.
    pub async fn find(db: &Db, id: Uuid) -> sqlx::Result<Option<BudgetCategory>> {
        let row: Option<LineRow> = sqlx::query_as(
            "SELECT bc.id, bc.budget_id, bc.category_id, bc.budgeted_spending, bc.currency, \
                    bc.rolled_over_amount, bc.rollover_enabled, c.name, c.color, c.lucide_icon, c.parent_id \
             FROM budget_categories bc JOIN categories c ON c.id = bc.category_id WHERE bc.id = $1",
        )
        .bind(id)
        .fetch_optional(db)
        .await?;
        Ok(row.map(Self::from_row))
    }

    fn from_row(row: LineRow) -> Self {
        Self {
            id: row.id,
            budget_id: row.budget_id,
            category_id: Some(row.category_id),
            budgeted_spending: row.budgeted_spending,
            currency: row.currency,
            rolled_over_amount_stored: row.rolled_over_amount,
            rollover_enabled: row.rollover_enabled,
            category: CategoryInfo {
                id: Some(row.category_id),
                kind: CategoryKind::Persisted,
                name: row.name,
                color: row.color,
                lucide_icon: row.lucide_icon,
                parent_id: row.parent_id,
            },
            persisted: true,
        }
    }

    /// `subcategory?`.
    pub fn subcategory(&self) -> bool {
        self.category.parent_id.is_some()
    }

    /// The key the line's spending is indexed by.
    pub fn key(&self) -> CategoryKey {
        match self.category_id {
            Some(id) => CategoryKey::Persisted(id),
            None => CategoryKey::Uncategorized,
        }
    }

    /// `Budget` has no money type of its own: lines are in the line's currency.
    pub fn money(&self, amount: Decimal) -> Money {
        Money::new(amount, &self.currency)
    }

    /// `near_limit_outside_bills?`: the near-limit test on spending outside bills, shared by a
    /// line and the whole budget.
    pub fn near_limit_outside_bills(
        spent: Decimal,
        bills_paid: Decimal,
        available: Decimal,
    ) -> bool {
        let unplanned = spent - bills_paid;
        unplanned > Decimal::ZERO
            && unplanned * Decimal::from(100)
                >= Decimal::from(NEAR_LIMIT_PERCENT) * (available + unplanned)
    }
}

/// `Digest::UUID.uuid_v5(Digest::UUID::URL_NAMESPACE, "uncategorized")`.
pub fn uncategorized_id() -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_URL, b"uncategorized")
}

/// A line seen through its budget: the methods that need the parent, the children or the
/// period's spending.
#[derive(Clone, Copy)]
pub struct Bc<'a> {
    pub budget: &'a Budget,
    pub bc: &'a BudgetCategory,
}

impl Deref for Bc<'_> {
    type Target = BudgetCategory;
    fn deref(&self) -> &BudgetCategory {
        self.bc
    }
}

impl<'a> Bc<'a> {
    pub fn category(&self) -> &'a CategoryInfo {
        &self.bc.category
    }

    pub fn name(&self) -> &str {
        &self.bc.category.name
    }

    pub fn initialized(&self) -> bool {
        self.budget.initialized()
    }

    /// `actual_spending`.
    pub fn actual_spending(&self) -> Decimal {
        self.budget.budget_category_actual_spending(self.bc)
    }

    /// `bills_paid`.
    pub fn bills_paid(&self) -> Decimal {
        self.budget.budget_category_bills_paid(self.bc)
    }

    /// `bills_reserved`: what the line's bills still expect inside the period; zero until
    /// [`Budget::load_bills_reserved`] ran.
    pub fn bills_reserved(&self) -> Money {
        let currency = &self.bc.currency;
        match self.budget.reservations.get(&self.bc.id) {
            Some(reservation) => Money::new(reservation.total, &reservation.currency),
            None => Money::new(Decimal::ZERO, currency),
        }
    }

    /// `bills_reserved_unconvertible_count`.
    pub fn bills_reserved_unconvertible_count(&self) -> i64 {
        self.budget
            .reservations
            .get(&self.bc.id)
            .map_or(0, |reservation| reservation.unconvertible)
    }

    /// `subcategories`: empty for a subcategory and for the synthetic Uncategorized.
    pub fn subcategories(&self) -> Vec<Bc<'a>> {
        if self.bc.category.parent_id.is_some() {
            return Vec::new();
        }
        let Some(id) = self.bc.category.id else {
            return Vec::new();
        };
        self.budget
            .category_views()
            .filter(|other| other.category().parent_id == Some(id))
            .collect()
    }

    /// `siblings`.
    pub fn siblings(&self) -> Vec<Bc<'a>> {
        self.budget
            .category_views()
            .filter(|other| {
                other.category().parent_id == self.bc.category.parent_id && other.id != self.bc.id
            })
            .collect()
    }

    /// `parent_budget_category`.
    pub fn parent_budget_category(&self) -> Option<Bc<'a>> {
        let parent_id = self.bc.category.parent_id?;
        self.budget
            .category_views()
            .find(|other| other.category().id == Some(parent_id))
    }

    /// `inherits_parent_budget?`: a subcategory without an allocation of its own.
    pub fn inherits_parent_budget(&self) -> bool {
        self.bc.subcategory() && self.bc.budgeted_spending.is_zero()
    }

    fn ring_fenced_children(&self) -> Vec<Bc<'a>> {
        self.subcategories()
            .into_iter()
            .filter(|child| !child.inherits_parent_budget())
            .collect()
    }

    /// `rolled_over_amount`: the stored carry, zero without the toggle or for a subcategory that
    /// shares its parent's budget.
    pub fn rolled_over_amount(&self) -> Decimal {
        if !self.bc.rollover_enabled || self.inherits_parent_budget() {
            return Decimal::ZERO;
        }
        self.bc.rolled_over_amount_stored
    }

    /// `rolled_over?`.
    pub fn rolled_over(&self) -> bool {
        self.display_rolled_over_amount() > Decimal::ZERO
    }

    /// `display_budgeted_spending`.
    pub fn display_budgeted_spending(&self) -> Decimal {
        if self.inherits_parent_budget() {
            self.parent_budget_category()
                .map_or(Decimal::ZERO, |parent| parent.bc.budgeted_spending)
        } else {
            self.bc.budgeted_spending
        }
    }

    /// `display_rolled_over_amount`.
    pub fn display_rolled_over_amount(&self) -> Decimal {
        if self.inherits_parent_budget() {
            return self
                .parent_budget_category()
                .map_or(Decimal::ZERO, |parent| parent.rolled_over_amount());
        }
        if self.bc.subcategory() {
            return self.rolled_over_amount();
        }
        self.rolled_over_amount()
            + self
                .ring_fenced_children()
                .iter()
                .map(Bc::rolled_over_amount)
                .sum::<Decimal>()
    }

    /// The shared pool of an inheriting subcategory: its parent's allocation and carry, less what
    /// the ring-fenced siblings keep for themselves.
    fn shared_budget(&self, parent: &Bc<'a>) -> Decimal {
        let children = parent.ring_fenced_children();
        parent.bc.budgeted_spending + parent.rolled_over_amount()
            - children
                .iter()
                .map(|child| child.bc.budgeted_spending)
                .sum::<Decimal>()
    }

    /// `available_to_spend`.
    pub fn available_to_spend(&self) -> Decimal {
        if self.inherits_parent_budget() {
            let Some(parent) = self.parent_budget_category() else {
                return Decimal::ZERO;
            };
            let children = parent.ring_fenced_children();
            let shared_budget = self.shared_budget(&parent);
            let shared_spending = parent.actual_spending()
                - children.iter().map(Bc::actual_spending).sum::<Decimal>();
            (shared_budget - shared_spending).max(Decimal::ZERO)
        } else if self.bc.subcategory() {
            self.bc.budgeted_spending + self.rolled_over_amount() - self.actual_spending()
        } else {
            let child_rollover: Decimal = self
                .ring_fenced_children()
                .iter()
                .map(Bc::rolled_over_amount)
                .sum();
            self.bc.budgeted_spending + self.rolled_over_amount() + child_rollover
                - self.actual_spending()
        }
    }

    /// `percent_of_budget_spent`.
    pub fn percent_of_budget_spent(&self) -> f64 {
        let actual = self.actual_spending();
        if self.inherits_parent_budget() {
            let Some(parent) = self.parent_budget_category() else {
                return 0.0;
            };
            let shared_budget = self.shared_budget(&parent).max(Decimal::ZERO);
            if shared_budget.is_zero() && actual.is_zero() {
                return 0.0;
            }
            if shared_budget.is_zero() && actual > Decimal::ZERO {
                return 100.0;
            }
            return actual.to_f64().unwrap_or(0.0) / shared_budget.to_f64().unwrap_or(1.0) * 100.0;
        }
        let child_rollover: Decimal = if self.bc.subcategory() {
            Decimal::ZERO
        } else {
            self.ring_fenced_children()
                .iter()
                .map(Bc::rolled_over_amount)
                .sum()
        };
        let budget_amount = self.bc.budgeted_spending + self.rolled_over_amount() + child_rollover;
        if budget_amount > Decimal::ZERO && actual > Decimal::ZERO {
            actual.to_f64().unwrap_or(0.0) / budget_amount.to_f64().unwrap_or(1.0) * 100.0
        } else if budget_amount.is_zero() && actual > Decimal::ZERO {
            100.0
        } else {
            0.0
        }
    }

    /// `bar_width_percent`.
    pub fn bar_width_percent(&self) -> f64 {
        self.percent_of_budget_spent().min(100.0)
    }

    pub fn over_budget(&self) -> bool {
        self.available_to_spend() < Decimal::ZERO
    }

    /// `budgeted?`: whether there is money in the envelope, the carry included.
    pub fn budgeted(&self) -> bool {
        (self.display_budgeted_spending() + self.display_rolled_over_amount()) > Decimal::ZERO
    }

    pub fn unbudgeted_with_spending(&self) -> bool {
        !self.budgeted() && self.actual_spending() > Decimal::ZERO
    }

    pub fn over_budget_with_budget(&self) -> bool {
        self.budgeted() && self.over_budget()
    }

    pub fn on_track(&self) -> bool {
        self.budgeted() && !self.over_budget()
    }

    pub fn any_over_budget(&self) -> bool {
        self.unbudgeted_with_spending() || self.over_budget_with_budget()
    }

    /// `visible_on_track?`: inheriting subcategories stay hidden until they have spending.
    pub fn visible_on_track(&self) -> bool {
        if !self.on_track() {
            return false;
        }
        if !(self.bc.subcategory() && self.inherits_parent_budget()) {
            return true;
        }
        self.actual_spending() > Decimal::ZERO
    }

    /// `near_limit?`.
    pub fn near_limit(&self) -> bool {
        !self.over_budget()
            && self.percent_of_budget_spent() >= f64::from(NEAR_LIMIT_PERCENT)
            && BudgetCategory::near_limit_outside_bills(
                self.actual_spending(),
                self.bills_paid(),
                self.available_to_spend(),
            )
    }

    /// `suggested_daily_spending`: the amount and the days it spreads over.
    pub fn suggested_daily_spending(&self) -> Option<(Money, i64)> {
        let available = self.available_to_spend();
        if available <= Decimal::ZERO || !self.budget.current() {
            return None;
        }
        let days = self.budget.days_remaining();
        if days <= 0 {
            return None;
        }
        Some((
            Money::new(
                available / Decimal::from(days),
                &self.budget.family.currency,
            ),
            days,
        ))
    }

    /// `to_donut_segments_json`.
    pub fn to_donut_segments(&self) -> Vec<DonutSegment> {
        let unused = |amount: Decimal| DonutSegment {
            color: "var(--budget-unallocated-fill)".to_string(),
            amount,
            id: "unused".to_string(),
        };
        let actual = self.actual_spending();
        if actual <= Decimal::ZERO {
            return vec![unused(Decimal::ONE)];
        }
        let mut segments = vec![DonutSegment {
            color: self.bc.category.color.clone(),
            amount: actual,
            id: self.bc.id.to_string(),
        }];
        let available = self.available_to_spend();
        if available < Decimal::ZERO {
            segments.push(DonutSegment {
                color: "var(--color-destructive)".to_string(),
                amount: available.abs(),
                id: "overage".to_string(),
            });
        } else {
            segments.push(unused(available));
        }
        segments
    }
}

/// `BudgetCategory::Group`: a top-level line and its subcategories.
pub struct Group<'a> {
    pub budget_category: Bc<'a>,
    pub budget_subcategories: Vec<Bc<'a>>,
}

impl<'a> Group<'a> {
    /// `Group.for`: the top-level lines with their subcategories, both sorted by category name.
    pub fn for_categories(budget_categories: &[Bc<'a>]) -> Vec<Group<'a>> {
        let mut groups: Vec<Group<'a>> = budget_categories
            .iter()
            .filter(|bc| bc.category().parent_id.is_none())
            .map(|top| {
                let mut subs: Vec<Bc<'a>> = budget_categories
                    .iter()
                    .filter(|bc| {
                        top.category_id.is_some() && bc.category().parent_id == top.category_id
                    })
                    .copied()
                    .collect();
                subs.sort_by(|a, b| a.category().name.cmp(&b.category().name));
                Group {
                    budget_category: *top,
                    budget_subcategories: subs,
                }
            })
            .collect();
        groups.sort_by(|a, b| a.name().cmp(b.name()));
        groups
    }

    pub fn new(budget_category: Bc<'a>, budget_subcategories: Vec<Bc<'a>>) -> Self {
        Self {
            budget_category,
            budget_subcategories,
        }
    }

    pub fn name(&self) -> &str {
        &self.budget_category.category().name
    }

    pub fn color(&self) -> &str {
        &self.budget_category.category().color
    }
}

impl Budget {
    /// Reads the open bills of the period once and works out what each line has reserved
    /// (`bills_reserved`). A foreign-currency obligation is converted; one with no rate is counted.
    pub async fn load_bills_reserved(&mut self, db: &Db) -> sqlx::Result<()> {
        let open = crate::budget::open_bills_by_category(
            db,
            self.family.id,
            self.row.start_date,
            self.row.end_date,
        )
        .await?;
        let mut reservations = std::collections::HashMap::new();
        for bc in self
            .categories
            .iter()
            .chain(std::iter::once(&self.uncategorized))
        {
            let bills = open.get(&bc.category_id).map(Vec::as_slice).unwrap_or(&[]);
            let mut total = Money::new(Decimal::ZERO, &bc.currency);
            let mut unconvertible = 0;
            for bill in bills {
                match bill
                    .remaining_spending_money()
                    .exchange_to(db, &bc.currency, self.family.today, None)
                    .await
                {
                    Ok(converted) => total = total + converted,
                    Err(ExchangeError::Database(error)) => return Err(error),
                    Err(_) => unconvertible += 1,
                }
            }
            reservations.insert(
                bc.id,
                Reservation {
                    total: total.amount(),
                    currency: bc.currency.clone(),
                    unconvertible,
                },
            );
        }
        self.reservations = reservations;
        self.open_bills = Some(open);
        Ok(())
    }
}

/// Why a move was refused (`BudgetCategory::InvalidMove`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveReason {
    NonPositiveAmount,
    Uncategorized,
    DifferentBudgets,
    SameCategory,
    ParentChild,
    InsufficientFunds,
}

impl MoveReason {
    pub fn key(self) -> &'static str {
        match self {
            Self::NonPositiveAmount => "non_positive_amount",
            Self::Uncategorized => "uncategorized",
            Self::DifferentBudgets => "different_budgets",
            Self::SameCategory => "same_category",
            Self::ParentChild => "parent_child",
            Self::InsufficientFunds => "insufficient_funds",
        }
    }
}

/// `BudgetCategory::InvalidMove`: carries the reason, and the localized sentence as its message.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error("{message}")]
    Invalid { reason: MoveReason, message: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl MoveError {
    pub fn invalid(reason: MoveReason) -> Self {
        Self::Invalid {
            reason,
            message: kernel::i18n::t(&format!("budget_categories.move.errors.{}", reason.key())),
        }
    }

    pub fn reason(&self) -> Option<MoveReason> {
        match self {
            Self::Invalid { reason, .. } => Some(*reason),
            Self::Database(_) => None,
        }
    }
}

/// `update_budgeted_spending!`: sets a line's allocation and, for a subcategory, rebuilds its
/// parent from its children plus the parent's own reserve.
pub async fn update_budgeted_spending(
    db: &Db,
    id: Uuid,
    new_budgeted_spending: Decimal,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    update_budgeted_spending_in(&mut tx, id, new_budgeted_spending).await?;
    tx.commit().await
}

async fn update_budgeted_spending_in(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    new_budgeted_spending: Decimal,
) -> sqlx::Result<()> {
    let (budget_id, previous, parent_id): (Uuid, Decimal, Option<Uuid>) = sqlx::query_as(
        "SELECT bc.budget_id, bc.budgeted_spending, c.parent_id FROM budget_categories bc \
         JOIN categories c ON c.id = bc.category_id WHERE bc.id = $1 FOR UPDATE OF bc",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(id)
    .bind(new_budgeted_spending)
    .execute(&mut *tx)
    .await?;
    let Some(parent_category_id) = parent_id else {
        return Ok(());
    };
    let parent: Option<(Uuid, Decimal)> = sqlx::query_as(
        "SELECT id, budgeted_spending FROM budget_categories WHERE budget_id = $1 AND category_id = $2 \
         LIMIT 1 FOR UPDATE",
    )
    .bind(budget_id)
    .bind(parent_category_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((parent_id, parent_budgeted)) = parent else {
        return Ok(());
    };
    let siblings: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(bc.budgeted_spending), 0) FROM budget_categories bc \
         JOIN categories c ON c.id = bc.category_id \
         WHERE bc.budget_id = $1 AND c.parent_id = $2 AND bc.id <> $3",
    )
    .bind(budget_id)
    .bind(parent_category_id)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let reserve = (parent_budgeted - siblings - previous).max(Decimal::ZERO);
    sqlx::query(
        "UPDATE budget_categories SET budgeted_spending = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(parent_id)
    .bind(siblings + new_budgeted_spending + reserve)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// `set rollover_enabled` on one line.
pub async fn set_rollover_enabled(db: &Db, id: Uuid, enabled: bool) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE budget_categories SET rollover_enabled = $2, updated_at = (now() AT TIME ZONE 'utc') WHERE id = $1",
    )
    .bind(id)
    .bind(enabled)
    .execute(db)
    .await?;
    Ok(())
}

/// `propagate_rollover_choice_forward!`: months after this one that disagree with the choice
/// just made take it over.
pub async fn propagate_rollover_choice_forward(db: &Db, line: &BudgetCategory) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE budget_categories later SET rollover_enabled = $2, updated_at = (now() AT TIME ZONE 'utc') \
         FROM budgets lb, budgets this \
         WHERE later.budget_id = lb.id AND this.id = $3 AND later.category_id = $1 \
           AND lb.family_id = this.family_id AND lb.user_id IS NOT DISTINCT FROM this.user_id \
           AND lb.start_date > this.start_date AND later.rollover_enabled <> $2",
    )
    .bind(line.category_id)
    .bind(line.rollover_enabled)
    .bind(line.budget_id)
    .execute(db)
    .await?;
    Ok(())
}

/// What a line can send away: all of a leaf's allocation; for a parent only its own reserve,
/// because its figure already contains its individually funded subcategories'.
async fn movable_from(
    conn: &mut sqlx::PgConnection,
    line: &BudgetCategory,
    gross: Decimal,
) -> sqlx::Result<Decimal> {
    if line.subcategory() {
        return Ok(gross);
    }
    let ring_fenced: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(bc.budgeted_spending), 0) FROM budget_categories bc \
         JOIN categories c ON c.id = bc.category_id \
         WHERE bc.budget_id = $1 AND c.parent_id = $2 AND bc.budgeted_spending <> 0",
    )
    .bind(line.budget_id)
    .bind(line.category_id)
    .fetch_one(conn)
    .await?;
    Ok((gross - ring_fenced).max(Decimal::ZERO))
}

fn direct_lineage(from: &BudgetCategory, to: &BudgetCategory) -> bool {
    from.category_id == to.category.parent_id && to.category.parent_id.is_some()
        || to.category_id == from.category.parent_id && from.category.parent_id.is_some()
}

/// `BudgetCategory.move_allocation!`: moves `amount` of allocation from one line to another in
/// one step. It does not recompute the rollover chain: the caller runs the calculator after this
/// returns, because the calculator's advisory lock must be taken before row locks, not after.
pub async fn move_allocation(
    db: &Db,
    from: &BudgetCategory,
    to: &BudgetCategory,
    amount: Decimal,
) -> Result<(), MoveError> {
    let invalid = |reason| Err(MoveError::invalid(reason));
    if amount <= Decimal::ZERO {
        return invalid(MoveReason::NonPositiveAmount);
    }
    if [from, to]
        .iter()
        .any(|line| line.category_id.is_none() || !line.persisted)
    {
        return invalid(MoveReason::Uncategorized);
    }
    if from.budget_id != to.budget_id {
        return invalid(MoveReason::DifferentBudgets);
    }
    if from.id == to.id {
        return invalid(MoveReason::SameCategory);
    }
    if direct_lineage(from, to) {
        return invalid(MoveReason::ParentChild);
    }
    let mut conn = db.acquire().await?;
    if amount > movable_from(&mut conn, from, from.budgeted_spending).await? {
        return invalid(MoveReason::InsufficientFunds);
    }
    drop(conn);

    let mut tx = db.begin().await?;
    // Every row the move touches is locked up front, by ascending id: both ends and whichever
    // parents `update_budgeted_spending` will rebuild.
    let parent_category_ids: Vec<Uuid> = [from, to]
        .iter()
        .filter_map(|line| line.category.parent_id)
        .collect();
    let mut ids: Vec<Uuid> = vec![from.id, to.id];
    if !parent_category_ids.is_empty() {
        let parents: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM budget_categories WHERE budget_id = $1 AND category_id = ANY($2)",
        )
        .bind(from.budget_id)
        .bind(&parent_category_ids)
        .fetch_all(&mut *tx)
        .await?;
        ids.extend(parents);
    }
    ids.sort();
    ids.dedup();
    sqlx::query("SELECT id FROM budget_categories WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;

    let from_now: Decimal =
        sqlx::query_scalar("SELECT budgeted_spending FROM budget_categories WHERE id = $1")
            .bind(from.id)
            .fetch_one(&mut *tx)
            .await?;
    let to_now: Decimal =
        sqlx::query_scalar("SELECT budgeted_spending FROM budget_categories WHERE id = $1")
            .bind(to.id)
            .fetch_one(&mut *tx)
            .await?;
    // Re-checked under the lock: the balance read before it may be stale.
    if amount > movable_from(&mut tx, from, from_now).await? {
        return invalid(MoveReason::InsufficientFunds);
    }
    update_budgeted_spending_in(&mut tx, from.id, from_now - amount).await?;
    update_budgeted_spending_in(&mut tx, to.id, to_now + amount).await?;
    tx.commit().await?;
    Ok(())
}
