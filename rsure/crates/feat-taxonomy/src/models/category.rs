//! Categories (Sure's `Category`): validation, the default set, deletion with reassignment,
//! the family's hierarchy and the names filters show for uncategorized transactions.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use chrono::NaiveDateTime;
use kernel::db::Db;
use kernel::i18n;
use kernel::localize::SUPPORTED_LOCALES;
use kernel::models::Category;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{FAMILY_TRANSACTION_IDS_SQL, Result, TaxonomyError, ValidationError, is_hex_color};

/// The palette Sure offers for categories and merchants.
pub const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];
pub const UNCATEGORIZED_COLOR: &str = "#737373";
pub const OTHER_INVESTMENTS_COLOR: &str = "#e99537";
pub const TRANSFER_COLOR: &str = "#444CE7";
pub const PAYMENT_COLOR: &str = "#db5a54";
pub const TRADE_COLOR: &str = "#e99537";

/// Stable, non-localized filter value for the synthetic "Uncategorized" option. A real category
/// can never be named this (see the reserved-name validation).
pub const UNCATEGORIZED_FILTER_VALUE: &str = "__uncategorized__";

pub const UNCATEGORIZED_NAME_KEY: &str = "models.category.uncategorized";
pub const OTHER_INVESTMENTS_NAME_KEY: &str = "models.category.other_investments";
pub const INVESTMENT_CONTRIBUTIONS_NAME_KEY: &str = "models.category.investment_contributions";

/// The categories `bootstrap` creates, in Sure's order: translation key, color and icon.
const DEFAULT_CATEGORIES: [(&str, &str, &str); 22] = [
    (
        "models.category.defaults.income",
        "#22c55e",
        "circle-dollar-sign",
    ),
    (
        "models.category.defaults.food_and_drink",
        "#f97316",
        "utensils",
    ),
    (
        "models.category.defaults.groceries",
        "#407706",
        "shopping-bag",
    ),
    (
        "models.category.defaults.shopping",
        "#3b82f6",
        "shopping-cart",
    ),
    ("models.category.defaults.transportation", "#0ea5e9", "bus"),
    ("models.category.defaults.travel", "#2563eb", "plane"),
    ("models.category.defaults.entertainment", "#a855f7", "drama"),
    ("models.category.defaults.healthcare", "#4da568", "pill"),
    (
        "models.category.defaults.personal_care",
        "#14b8a6",
        "scissors",
    ),
    (
        "models.category.defaults.home_improvement",
        "#d97706",
        "hammer",
    ),
    ("models.category.defaults.mortgage_rent", "#b45309", "home"),
    ("models.category.defaults.utilities", "#eab308", "lightbulb"),
    ("models.category.defaults.subscriptions", "#6366f1", "wifi"),
    ("models.category.defaults.insurance", "#0284c7", "shield"),
    (
        "models.category.defaults.sports_and_fitness",
        "#10b981",
        "dumbbell",
    ),
    (
        "models.category.defaults.gifts_and_donations",
        "#61c9ea",
        "hand-helping",
    ),
    ("models.category.defaults.taxes", "#dc2626", "landmark"),
    (
        "models.category.defaults.loan_payments",
        "#e11d48",
        "credit-card",
    ),
    ("models.category.defaults.services", "#7c3aed", "briefcase"),
    ("models.category.defaults.fees", "#6b7280", "receipt"),
    (
        "models.category.defaults.savings_and_investments",
        "#059669",
        "piggy-bank",
    ),
    (INVESTMENT_CONTRIBUTIONS_NAME_KEY, "#0d9488", "trending-up"),
];

/// Words that suggest an icon for a category name (Sure's `ICON_KEYWORDS`). A name matches when
/// it contains any of the words of the first entry that matches.
const ICON_KEYWORDS: &[(&[&str], &str)] = &[
    (
        &["income", "salary", "paycheck", "wage", "earning"],
        "circle-dollar-sign",
    ),
    (&["groceries", "grocery", "supermarket"], "shopping-bag"),
    (
        &[
            "food",
            "dining",
            "restaurant",
            "meal",
            "lunch",
            "dinner",
            "breakfast",
        ],
        "utensils",
    ),
    (&["coffee", "cafe", "café"], "coffee"),
    (&["shopping", "retail"], "shopping-cart"),
    (
        &["transport", "transit", "commute", "subway", "metro"],
        "bus",
    ),
    (&["parking"], "circle-parking"),
    (&["car", "auto", "vehicle"], "car"),
    (&["gas", "fuel", "petrol"], "fuel"),
    (&["flight", "airline"], "plane"),
    (&["travel", "trip", "vacation", "holiday"], "plane"),
    (&["hotel", "lodging", "accommodation"], "hotel"),
    (&["movie", "cinema", "film", "theater", "theatre"], "film"),
    (&["music", "concert"], "music"),
    (&["game", "gaming"], "gamepad-2"),
    (&["entertainment", "leisure"], "drama"),
    (
        &["sport", "fitness", "gym", "workout", "exercise"],
        "dumbbell",
    ),
    (
        &[
            "pharmacy",
            "drug",
            "medicine",
            "pill",
            "medication",
            "dental",
            "dentist",
        ],
        "pill",
    ),
    (
        &["health", "medical", "clinic", "doctor", "physician"],
        "stethoscope",
    ),
    (
        &["personal care", "beauty", "salon", "spa", "hair"],
        "scissors",
    ),
    (&["mortgage", "rent"], "home"),
    (&["home", "house", "apartment", "housing"], "home"),
    (&["improvement", "renovation", "remodel"], "hammer"),
    (&["repair", "maintenance"], "wrench"),
    (&["electric", "power", "energy"], "zap"),
    (&["water", "sewage"], "waves"),
    (
        &[
            "internet",
            "cable",
            "broadband",
            "subscription",
            "streaming",
        ],
        "wifi",
    ),
    (&["utilities", "utility"], "lightbulb"),
    (&["phone", "telephone"], "phone"),
    (&["mobile", "cell"], "smartphone"),
    (&["insurance"], "shield"),
    (&["gift", "present"], "gift"),
    (&["donat", "charity", "nonprofit"], "hand-helping"),
    (&["tax", "irs", "revenue"], "landmark"),
    (&["loan", "debt", "credit card"], "credit-card"),
    (&["service", "professional"], "briefcase"),
    (&["fee", "charge"], "receipt"),
    (&["bank", "banking"], "landmark"),
    (&["saving"], "piggy-bank"),
    (&["invest", "stock", "fund", "portfolio"], "trending-up"),
    (&["pet", "dog", "cat", "animal", "vet"], "paw-print"),
    (
        &["education", "school", "university", "college", "tuition"],
        "graduation-cap",
    ),
    (&["book", "reading", "library"], "book"),
    (&["child", "kid", "baby", "infant", "daycare"], "baby"),
    (&["cloth", "apparel", "fashion", "wear"], "shirt"),
    (&["ticket"], "ticket"),
];

/// The icons the icon picker offers (Sure's `Category.icon_codes`).
const ICON_CODES: &[&str] = &[
    "ambulance",
    "apple",
    "award",
    "baby",
    "badge-dollar-sign",
    "banknote",
    "barcode",
    "bar-chart-3",
    "bath",
    "battery",
    "bed-single",
    "beer",
    "bike",
    "bluetooth",
    "bone",
    "book",
    "book-open",
    "briefcase",
    "building",
    "bus",
    "cake",
    "calculator",
    "calendar-heart",
    "calendar-range",
    "camera",
    "car",
    "cat",
    "chart-line",
    "circle-dollar-sign",
    "circle-parking",
    "coffee",
    "coins",
    "compass",
    "cookie",
    "cooking-pot",
    "credit-card",
    "dices",
    "dog",
    "drama",
    "drill",
    "droplet",
    "drum",
    "dumbbell",
    "film",
    "flame",
    "flower",
    "flower-2",
    "fuel",
    "gamepad-2",
    "gem",
    "gift",
    "glasses",
    "globe",
    "graduation-cap",
    "hammer",
    "hand-heart",
    "hand-helping",
    "heart-handshake",
    "handshake",
    "headphones",
    "heart",
    "heart-pulse",
    "home",
    "hotel",
    "house",
    "ice-cream-cone",
    "key",
    "landmark",
    "laptop",
    "leaf",
    "lightbulb",
    "luggage",
    "mail",
    "map-pin",
    "martini",
    "mic",
    "monitor",
    "moon",
    "music",
    "package",
    "palette",
    "party-popper",
    "paw-print",
    "pen",
    "pencil",
    "percent",
    "phone",
    "pie-chart",
    "piggy-bank",
    "pill",
    "pizza",
    "plane",
    "plug",
    "popcorn",
    "power",
    "printer",
    "puzzle",
    "receipt",
    "receipt-text",
    "ribbon",
    "scale",
    "scissors",
    "settings",
    "shield",
    "shield-plus",
    "shirt",
    "shopping-bag",
    "shopping-basket",
    "shopping-cart",
    "smartphone",
    "sparkles",
    "sprout",
    "stethoscope",
    "store",
    "sun",
    "tablet-smartphone",
    "tag",
    "target",
    "tent",
    "thermometer",
    "ticket",
    "train",
    "trees",
    "tree-palm",
    "trending-up",
    "trophy",
    "truck",
    "tv",
    "umbrella",
    "undo-2",
    "unplug",
    "users",
    "utensils",
    "video",
    "wallet",
    "wallet-cards",
    "waves",
    "wifi",
    "wine",
    "wrench",
    "zap",
];

/// The attributes a category form submits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryForm<'a> {
    pub name: &'a str,
    pub color: &'a str,
    pub lucide_icon: &'a str,
    pub parent_id: Option<Uuid>,
}

/// A root category and its subcategories (Sure's `Category::Group`).
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryNode {
    pub category: Category,
    pub subcategories: Vec<Category>,
}

/// The translated name of the synthetic "Uncategorized" category, in the current locale.
pub fn uncategorized_name() -> String {
    i18n::t(UNCATEGORIZED_NAME_KEY)
}

/// The translated name of the "Investment Contributions" default, in the current locale.
pub fn investment_contributions_name() -> String {
    i18n::t(INVESTMENT_CONTRIBUTIONS_NAME_KEY)
}

/// `investment_contributions_name` in every supported locale, without duplicates.
pub fn all_investment_contributions_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for locale in SUPPORTED_LOCALES {
        let name = i18n::t_in(locale, INVESTMENT_CONTRIBUTIONS_NAME_KEY);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The value a filter submits for a real category: its stored name.
pub fn filter_value(category: &Category) -> &str {
    &category.name
}

/// The name a category shows in the current locale: a default category's translated name, or
/// the stored name for a custom one.
pub fn display_name(name: &str) -> String {
    display_name_in(&i18n::current_locale(), name)
}

/// [`display_name`] in `locale`.
pub fn display_name_in(locale: &str, name: &str) -> String {
    match default_name_key(name) {
        Some(key) => i18n::t_in(locale, key),
        None => name.to_string(),
    }
}

/// `display_name`, prefixed by the parent's display name for a subcategory.
pub fn display_name_with_parent(name: &str, parent_name: Option<&str>) -> String {
    match parent_name {
        Some(parent_name) => format!("{} > {}", display_name(parent_name), display_name(name)),
        None => display_name(name),
    }
}

/// Each translated default name, in any supported locale, mapped to its translation key. Built once;
/// the first key wins on a clash. Default categories store their translated name, so an older family
/// may hold a name from any locale.
static DEFAULT_KEYS_BY_NAME: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    i18n::ensure_loaded();
    let keys: Vec<&'static str> = DEFAULT_CATEGORIES
        .iter()
        .map(|(key, _, _)| *key)
        .chain([UNCATEGORIZED_NAME_KEY, OTHER_INVESTMENTS_NAME_KEY])
        .collect();
    let mut by_name = HashMap::new();
    for locale in SUPPORTED_LOCALES {
        for key in &keys {
            if i18n::has_key(locale, key) {
                let translated = i18n::t_in(locale, key);
                if !translated.is_empty() {
                    by_name.entry(translated).or_insert(*key);
                }
            }
        }
    }
    by_name
});

/// The translation key of a default category, found by its stored name.
fn default_name_key(name: &str) -> Option<&'static str> {
    DEFAULT_KEYS_BY_NAME.get(name).copied()
}

/// The Lucide icon Sure suggests for a new category with this name.
pub fn suggested_icon(name: &str) -> &'static str {
    let lowered = name.to_lowercase();
    ICON_KEYWORDS
        .iter()
        .find(|(words, _)| words.iter().any(|word| lowered.contains(word)))
        .map_or("shapes", |(_, icon)| *icon)
}

/// The icons the icon picker offers.
pub fn icon_codes() -> &'static [&'static str] {
    ICON_CODES
}

/// Groups categories under their root categories, both sorted by name (Sure's `Category::Group.for`).
/// A subcategory whose parent is not in `categories` is dropped.
pub fn group(categories: &[Category]) -> Vec<CategoryNode> {
    let mut roots: Vec<&Category> = categories
        .iter()
        .filter(|category| category.parent_id.is_none())
        .collect();
    roots.sort_by_cached_key(|category| category.name.to_lowercase());
    roots
        .into_iter()
        .map(|root| {
            let mut subcategories: Vec<Category> = categories
                .iter()
                .filter(|category| category.parent_id == Some(root.id))
                .cloned()
                .collect();
            subcategories.sort_by_cached_key(|category| category.name.to_lowercase());
            CategoryNode {
                category: root.clone(),
                subcategories,
            }
        })
        .collect()
}

/// `(label, id)` pairs for a plain select: each root followed by its subcategories. With
/// `indent`, subcategory labels get an arrow prefix (`Category::Group.select_options`).
pub fn select_options(categories: &[Category], indent: bool) -> Vec<(String, Uuid)> {
    group(categories)
        .into_iter()
        .flat_map(|node| {
            let root = (node.category.name.clone(), node.category.id);
            std::iter::once(root).chain(node.subcategories.into_iter().map(move |sub| {
                let label = if indent {
                    format!("↳ {}", sub.name)
                } else {
                    sub.name.clone()
                };
                (label, sub.id)
            }))
        })
        .collect()
}

/// Every category of the family, ordered as Sure's `alphabetically_by_hierarchy`: a parent sorts
/// with its name and its subcategories follow it.
pub async fn list_by_hierarchy(db: &Db, family_id: Uuid) -> Result<Vec<Category>> {
    let categories: Vec<Category> = sqlx::query_as(
        "SELECT c.* FROM categories c LEFT JOIN categories p ON p.id = c.parent_id \
         WHERE c.family_id = $1 \
         ORDER BY COALESCE(p.name, c.name), (p.name IS NOT NULL), c.name, c.id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(categories)
}

/// The family's categories grouped under their roots (`category_tree`).
pub async fn category_tree(db: &Db, family_id: Uuid) -> Result<Vec<CategoryNode>> {
    let categories = Category::for_family(db, family_id).await?;
    Ok(group(&categories))
}

/// Up to `limit` categories with a recorded use, most recent first, leaving out `excluding`.
pub async fn recently_used_for(
    db: &Db,
    family_id: Uuid,
    excluding: &[Uuid],
    limit: i64,
) -> Result<Vec<Category>> {
    let categories: Vec<Category> = sqlx::query_as(
        "SELECT * FROM categories WHERE family_id = $1 AND last_used_at IS NOT NULL \
         AND NOT (id = ANY($2)) ORDER BY last_used_at DESC, id LIMIT $3",
    )
    .bind(family_id)
    .bind(excluding.to_vec())
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(categories)
}

/// The ids among `ids` that are categories of the family; the others are left out.
pub async fn owned_ids(db: &Db, family_id: Uuid, ids: &[Uuid]) -> Result<Vec<Uuid>> {
    let owned: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM categories WHERE family_id = $1 AND id = ANY($2) ORDER BY name, id",
    )
    .bind(family_id)
    .bind(ids.to_vec())
    .fetch_all(db)
    .await?;
    Ok(owned)
}

/// The given categories that at least one of the family's transactions uses.
pub async fn ids_with_transactions(
    db: &Db,
    family_id: Uuid,
    category_ids: &[Uuid],
) -> Result<HashSet<Uuid>> {
    if category_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let sql = format!(
        "SELECT DISTINCT t.category_id FROM transactions t \
         WHERE t.category_id = ANY($2) AND t.id IN ({FAMILY_TRANSACTION_IDS_SQL})"
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(family_id)
        .bind(category_ids.to_vec())
        .fetch_all(db)
        .await?;
    Ok(ids.into_iter().collect())
}

/// Changes whenever a category of the family is added, removed or updated. Caches of entry
/// results key on it, since deleting a category can clear a transaction without touching it.
pub async fn categories_version(db: &Db, family_id: Uuid) -> Result<String> {
    let (count, max_at): (i64, Option<NaiveDateTime>) =
        sqlx::query_as("SELECT count(*), max(updated_at) FROM categories WHERE family_id = $1")
            .bind(family_id)
            .fetch_one(db)
            .await?;
    let max_micros = max_at.map_or(0, |at| at.and_utc().timestamp_micros());
    Ok(format!("{count}-{max_micros}"))
}

/// Creates a category. A subcategory takes its parent's color.
pub async fn create(db: &Db, family_id: Uuid, form: CategoryForm<'_>) -> Result<Category> {
    let mut tx = db.begin().await?;
    let category = create_in(&mut tx, family_id, form).await?;
    tx.commit().await?;
    Ok(category)
}

/// [`create`] inside the caller's transaction, so a quick create can assign the category in the same
/// one.
pub async fn create_in(
    conn: &mut PgConnection,
    family_id: Uuid,
    form: CategoryForm<'_>,
) -> Result<Category> {
    let parent = validate(conn, family_id, None, &form).await?;
    let color = parent
        .as_ref()
        .map_or(form.color, |parent| parent.color.as_str());
    let category: Category = sqlx::query_as(
        "INSERT INTO categories (name, color, lucide_icon, parent_id, family_id, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc')) \
         RETURNING *",
    )
    .bind(form.name)
    .bind(color)
    .bind(form.lucide_icon)
    .bind(form.parent_id)
    .bind(family_id)
    .fetch_one(conn)
    .await?;
    Ok(category)
}

/// Updates a category. Changing its color recolors its subcategories.
pub async fn update(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    form: CategoryForm<'_>,
) -> Result<Category> {
    let mut tx = db.begin().await?;
    let current: Option<Category> =
        sqlx::query_as("SELECT * FROM categories WHERE id = $1 AND family_id = $2 FOR UPDATE")
            .bind(id)
            .bind(family_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(current) = current else {
        return Err(TaxonomyError::NotFound);
    };
    let parent = validate(&mut tx, family_id, Some(id), &form).await?;
    let color = parent
        .as_ref()
        .map_or(form.color, |parent| parent.color.as_str());
    let updated: Category = sqlx::query_as(
        "UPDATE categories SET name = $1, color = $2, lucide_icon = $3, parent_id = $4, \
         updated_at = (now() AT TIME ZONE 'utc') WHERE id = $5 AND family_id = $6 RETURNING *",
    )
    .bind(form.name)
    .bind(color)
    .bind(form.lucide_icon)
    .bind(form.parent_id)
    .bind(id)
    .bind(family_id)
    .fetch_one(&mut *tx)
    .await?;
    if updated.color != current.color {
        sqlx::query(
            "UPDATE categories SET color = $1, updated_at = (now() AT TIME ZONE 'utc') \
             WHERE parent_id = $2 AND family_id = $3",
        )
        .bind(&updated.color)
        .bind(id)
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(updated)
}

/// Deletes a category, clearing its transactions' category.
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<()> {
    replace_and_destroy(db, family_id, id, None).await
}

/// Moves a category's transactions to `replacement` (or clears them) and deletes the category.
pub async fn replace_and_destroy(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    replacement: Option<Uuid>,
) -> Result<()> {
    let mut tx = db.begin().await?;
    replace_and_destroy_in(&mut tx, family_id, id, replacement).await?;
    tx.commit().await?;
    Ok(())
}

/// [`replace_and_destroy`] inside the caller's transaction.
pub(crate) async fn replace_and_destroy_in(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Uuid,
    replacement: Option<Uuid>,
) -> Result<()> {
    if !owned(conn, family_id, id).await? {
        return Err(TaxonomyError::NotFound);
    }
    if let Some(replacement) = replacement
        && !owned(conn, family_id, replacement).await?
    {
        return Err(TaxonomyError::NotFound);
    }
    reassign_transactions(conn, id, replacement).await?;
    delete_category(conn, id).await?;
    Ok(())
}

/// Deletes every category of the family (`destroy_all`).
pub async fn destroy_all(db: &Db, family_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM categories WHERE family_id = $1 ORDER BY created_at, id",
    )
    .bind(family_id)
    .fetch_all(&mut *tx)
    .await?;
    for id in ids {
        replace_and_destroy_in(&mut tx, family_id, id, None).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Creates the default categories the family does not have yet, named in the current locale.
pub async fn bootstrap(db: &Db, family_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    for (key, color, icon) in DEFAULT_CATEGORIES {
        let name = i18n::t(key);
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = $1 AND name = $2)",
        )
        .bind(family_id)
        .bind(&name)
        .fetch_one(&mut *tx)
        .await?;
        if exists {
            continue;
        }
        sqlx::query(
            "INSERT INTO categories (name, color, lucide_icon, family_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, (now() AT TIME ZONE 'utc'), (now() AT TIME ZONE 'utc'))",
        )
        .bind(&name)
        .bind(color)
        .bind(icon)
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Sets `families.categories_locked`.
pub async fn set_categories_locked(db: &Db, family_id: Uuid, locked: bool) -> Result<()> {
    let result = sqlx::query(
        "UPDATE families SET categories_locked = $1, updated_at = (now() AT TIME ZONE 'utc') \
         WHERE id = $2",
    )
    .bind(locked)
    .bind(family_id)
    .execute(db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(TaxonomyError::NotFound);
    }
    Ok(())
}

async fn owned(conn: &mut PgConnection, family_id: Uuid, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE id = $1 AND family_id = $2)",
    )
    .bind(id)
    .bind(family_id)
    .fetch_one(conn)
    .await?)
}

/// Validates a category about to be written as `id` (or a new one when `None`). Returns its parent
/// when it has one.
async fn validate(
    conn: &mut PgConnection,
    family_id: Uuid,
    id: Option<Uuid>,
    form: &CategoryForm<'_>,
) -> Result<Option<Category>> {
    let mut errors = Vec::new();
    if form.name.trim().is_empty() {
        errors.push(ValidationError::new("name", "can't be blank"));
    }
    if form.name == UNCATEGORIZED_FILTER_VALUE {
        errors.push(ValidationError::new("name", "is reserved"));
    }
    let name_taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = $1 AND name = $2 \
         AND id IS DISTINCT FROM $3)",
    )
    .bind(family_id)
    .bind(form.name)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    if name_taken {
        errors.push(ValidationError::new("name", "has already been taken"));
    }
    if form.color.trim().is_empty() {
        errors.push(ValidationError::new("color", "can't be blank"));
    }
    if !is_hex_color(form.color) {
        errors.push(ValidationError::new("color", "is invalid"));
    }
    if form.lucide_icon.trim().is_empty() {
        errors.push(ValidationError::new("lucide_icon", "can't be blank"));
    }

    let parent = match form.parent_id {
        None => None,
        Some(parent_id) => {
            let found: Option<Category> = sqlx::query_as("SELECT * FROM categories WHERE id = $1")
                .bind(parent_id)
                .fetch_optional(&mut *conn)
                .await?;
            match found {
                Some(parent) if parent.family_id == family_id => Some(parent),
                _ => {
                    errors.push(ValidationError::new("parent", "is invalid"));
                    None
                }
            }
        }
    };
    if let Some(parent) = &parent {
        let has_children = match id {
            Some(id) => {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM categories WHERE parent_id = $1)",
                )
                .bind(id)
                .fetch_one(&mut *conn)
                .await?
            }
            None => false,
        };
        if parent.parent_id.is_some() || has_children {
            errors.push(ValidationError::new(
                "parent",
                "can't have more than 2 levels of subcategories",
            ));
        }
    }

    if errors.is_empty() {
        Ok(parent)
    } else {
        Err(TaxonomyError::Invalid(errors))
    }
}

/// Moves the transactions of `from` to `to` (or clears them) and touches their entries so caches
/// keyed on entries see the change.
pub(crate) async fn reassign_transactions(
    conn: &mut PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> sqlx::Result<()> {
    let moved: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE transactions SET category_id = $1 WHERE category_id = $2 RETURNING id",
    )
    .bind(to)
    .bind(from)
    .fetch_all(&mut *conn)
    .await?;
    if !moved.is_empty() {
        sqlx::query(
            "UPDATE entries SET updated_at = (now() AT TIME ZONE 'utc') \
             WHERE entryable_type = 'Transaction' AND entryable_id = ANY($1)",
        )
        .bind(moved)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Deletes a category and what depends on it: its budget rows, and the parent link of its
/// subcategories.
pub(crate) async fn delete_category(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM budget_categories WHERE category_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE categories SET parent_id = NULL WHERE parent_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM categories WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}
