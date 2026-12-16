//! `Security` (Sure's app/models/security.rb): the instrument row, its validations, the MIC alias
//! rules, the cash security, and the Brandfetch crypto URL.
//!
//! Everything that calls a provider or the network stays out of this crate's port. Settings that
//! Sure reads from `Setting` (the Brandfetch client id and logo size) are passed in as arguments.

pub mod exchanges;
pub mod manual_price_import;
pub mod price;
pub mod search;
pub mod split;

use kernel::db::Db;
use kernel::models::Security as Row;
use kernel::money::Money;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;

/// `Security::KINDS`.
pub const KINDS: &[&str] = &["standard", "cash"];

/// `Security::ASSET_CLASSES`. The database's `chk_securities_asset_class` lists the same values.
pub const ASSET_CLASSES: &[&str] = &[
    "alternative_investment",
    "commodity",
    "equity",
    "fixed_income",
    "liquidity",
    "real_estate",
];

/// `Security::ASSET_SUB_CLASSES`. The database's `chk_securities_asset_sub_class` lists the same values.
pub const ASSET_SUB_CLASSES: &[&str] = &[
    "bond",
    "cash",
    "collectible",
    "commodity",
    "cryptocurrency",
    "etf",
    "loan",
    "mutual_fund",
    "precious_metal",
    "private_equity",
    "real_estate",
    "stock",
];

/// `Security::CLASSIFICATION_SOURCES`. The database's `chk_securities_classification_source` lists the same values.
pub const CLASSIFICATION_SOURCES: &[&str] = &["provider", "manual", "ai", "default"];

/// `Provider::BinancePublic::BINANCE_MIC`.
pub const BINANCE_MIC: &str = "BNCX";

/// `Security::MIC_ALIASES`: legacy MIC values mapped to their ISO MIC.
pub const MIC_ALIASES: &[(&str, &str)] = &[
    ("WAR", "XWAR"),
    ("GER", "XETR"),
    ("VAN", "XTSX"),
    ("CNQ", "XCNQ"),
    ("NEO", "NEOE"),
    ("F", "XFRA"),
    ("BR", "XBRU"),
    ("LS", "XLIS"),
    ("VI", "XWBO"),
    ("IR", "XDUB"),
    ("BE", "XBER"),
    ("DU", "XDUS"),
    ("HM", "XHAM"),
    ("HA", "XHAN"),
    ("MU", "XMUN"),
    ("STU", "XSTU"),
];

/// One validation failure: the attribute and the Rails message for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

/// What a create can fail with.
#[derive(Debug, thiserror::Error)]
pub enum SecurityError {
    #[error("validation failed")]
    Invalid(Vec<FieldError>),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl SecurityError {
    /// The messages on `field`, as Rails' `errors[field]` lists them.
    pub fn errors_on(&self, field: &str) -> Vec<String> {
        match self {
            SecurityError::Invalid(errors) => errors
                .iter()
                .filter(|e| e.field == field)
                .map(|e| e.message.clone())
                .collect(),
            SecurityError::Db(_) => Vec::new(),
        }
    }
}

/// The inclusion rule the classification columns share: a set value must be in the list.
fn inclusion(
    field: &'static str,
    value: Option<&str>,
    allowed: &[&str],
    errors: &mut Vec<FieldError>,
) {
    if let Some(value) = value
        && !allowed.contains(&value)
    {
        errors.push(FieldError {
            field,
            message: "is not included in the list".into(),
        });
    }
}

/// The three classification validations (`inclusion ... allow_nil: true`).
pub fn classification_errors(
    asset_class: Option<&str>,
    asset_sub_class: Option<&str>,
    classification_source: Option<&str>,
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    inclusion("asset_class", asset_class, ASSET_CLASSES, &mut errors);
    inclusion(
        "asset_sub_class",
        asset_sub_class,
        ASSET_SUB_CLASSES,
        &mut errors,
    );
    inclusion(
        "classification_source",
        classification_source,
        CLASSIFICATION_SOURCES,
        &mut errors,
    );
    errors
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// `Security.canonical_exchange_operating_mic`: upper case, then the legacy alias mapped to its
/// canonical MIC. None for a blank value.
pub fn canonical_exchange_operating_mic(mic: Option<&str>) -> Option<String> {
    let key = present(mic)?.to_uppercase();
    let canonical = MIC_ALIASES
        .iter()
        .find(|(legacy, _)| *legacy == key)
        .map(|(_, canonical)| (*canonical).to_string())
        .unwrap_or(key);
    Some(canonical)
}

/// `Security.exchange_operating_mic_lookup_values`: the canonical MIC and every legacy alias of it.
pub fn exchange_operating_mic_lookup_values(mic: Option<&str>) -> Vec<String> {
    let Some(canonical) = canonical_exchange_operating_mic(mic) else {
        return Vec::new();
    };
    let mut values = vec![canonical.clone()];
    for (legacy, target) in MIC_ALIASES {
        if *target == canonical && !values.iter().any(|v| v == legacy) {
            values.push((*legacy).to_string());
        }
    }
    values
}

/// `Security.parse_combobox_id`: the `SYMBOL|EXCHANGE|PROVIDER` form, blank parts as None.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComboboxId {
    pub ticker: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub price_provider: Option<String>,
}

pub fn parse_combobox_id(value: &str) -> ComboboxId {
    let mut parts = value.splitn(3, '|').map(|part| {
        if part.is_empty() {
            None
        } else {
            Some(part.to_string())
        }
    });
    ComboboxId {
        ticker: parts.next().flatten(),
        exchange_operating_mic: parts.next().flatten(),
        price_provider: parts.next().flatten(),
    }
}

/// `Security#crypto?`: the Binance MIC is the only crypto signal today.
pub fn is_crypto(exchange_operating_mic: Option<&str>) -> bool {
    exchange_operating_mic == Some(BINANCE_MIC)
}

/// `Security::SAFE_CRYPTO_SYMBOL`: `/\A[A-Za-z0-9][A-Za-z0-9.\-]{0,31}\z/`.
pub fn is_safe_crypto_symbol(symbol: &str) -> bool {
    let mut chars = symbol.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    let rest = chars.as_str();
    rest.len() <= 31
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// `Security.brandfetch_crypto_url`: the `/crypto/` Brandfetch icon for a base asset. None when
/// the symbol is blank or unsafe for a URL path, or when Brandfetch has no client id.
pub fn brandfetch_crypto_url(
    base_asset: Option<&str>,
    client_id: Option<&str>,
    logo_size: u32,
) -> Option<String> {
    let base = present(base_asset)?;
    if !is_safe_crypto_symbol(base) {
        return None;
    }
    let client_id = present(client_id)?;
    Some(format!(
        "https://cdn.brandfetch.io/crypto/{base}/icon/fallback/lettermark/w/{logo_size}/h/{logo_size}?c={client_id}"
    ))
}

/// `current_price_with_quote`: the price in `converted` (the currency the trade or position is
/// carried in) with the quote in its listing currency beside it. `converted` is None when no rate
/// was found, and the quote shows alone under its own currency. Nothing shows without a quote.
pub fn current_price_with_quote(
    quote: Option<&Money>,
    converted: Option<&Money>,
) -> Option<String> {
    let quote = quote?;
    match converted {
        Some(converted) if converted.currency().iso_code != quote.currency().iso_code => {
            Some(format!(
                "{} <span class=\"text-secondary\">({})</span>",
                converted.format(),
                quote.format()
            ))
        }
        _ => Some(quote.format()),
    }
}

/// The attributes `Security.create!` is given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewSecurity {
    pub ticker: String,
    pub name: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub kind: Option<String>,
    pub offline: bool,
}

/// `Security.create!`: the ticker is upper-cased, the MIC canonicalized, and a ticker already
/// held on the same MIC (case-insensitively, blank MICs included) is refused.
pub async fn create(db: &Db, new: NewSecurity) -> Result<Row, SecurityError> {
    let ticker = new.ticker.trim().to_uppercase();
    let mic = canonical_exchange_operating_mic(new.exchange_operating_mic.as_deref());
    let kind = new.kind.unwrap_or_else(|| "standard".to_string());

    let mut errors = Vec::new();
    if ticker.is_empty() {
        errors.push(FieldError {
            field: "ticker",
            message: "can't be blank".into(),
        });
    }
    if !KINDS.contains(&kind.as_str()) {
        errors.push(FieldError {
            field: "kind",
            message: "is not included in the list".into(),
        });
    }
    if errors.is_empty() {
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM securities \
             WHERE UPPER(ticker) = $1 AND COALESCE(UPPER(exchange_operating_mic), '') = COALESCE($2, ''))",
        )
        .bind(&ticker)
        .bind(&mic)
        .fetch_one(db)
        .await?;
        if taken {
            errors.push(FieldError {
                field: "ticker",
                message: "has already been taken".into(),
            });
        }
    }
    if !errors.is_empty() {
        return Err(SecurityError::Invalid(errors));
    }

    let row = sqlx::query_as(
        "INSERT INTO securities (ticker, name, exchange_operating_mic, kind, offline, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, now(), now()) RETURNING *",
    )
    .bind(&ticker)
    .bind(&new.name)
    .bind(&mic)
    .bind(&kind)
    .bind(new.offline)
    .fetch_one(db)
    .await?;
    Ok(row)
}

/// `Security.find_by_ticker_and_exchange`: the security on `ticker` and the venue, treating legacy
/// MIC aliases as the same venue. A legacy row found is upgraded to the canonical MIC unless a
/// canonical row already exists, which then wins.
///
/// With a blank MIC, `match_blank_mic` limits the search to rows with no MIC.
pub async fn find_by_ticker_and_exchange(
    db: &Db,
    ticker: &str,
    exchange_operating_mic: Option<&str>,
    country_code: Option<&str>,
    match_blank_mic: bool,
) -> sqlx::Result<Option<Row>> {
    let ticker = ticker.trim().to_uppercase();
    if ticker.is_empty() {
        return Ok(None);
    }
    let canonical = canonical_exchange_operating_mic(exchange_operating_mic);
    let mics: Vec<String> = exchange_operating_mic_lookup_values(exchange_operating_mic)
        .into_iter()
        .map(|m| m.to_uppercase())
        .collect();

    let mut query =
        QueryBuilder::<Postgres>::new("SELECT * FROM securities WHERE UPPER(ticker) = ");
    query.push_bind(ticker.clone());
    if canonical.is_some() {
        query
            .push(" AND UPPER(exchange_operating_mic) = ANY(")
            .push_bind(mics)
            .push(")");
    } else if match_blank_mic {
        query.push(" AND (exchange_operating_mic IS NULL OR exchange_operating_mic = '')");
    }
    if let Some(country) = country_code {
        query
            .push(" AND country_code = ")
            .push_bind(country.to_string());
    }
    match &canonical {
        Some(canonical) => {
            query
                .push(" ORDER BY CASE WHEN UPPER(COALESCE(exchange_operating_mic, '')) = ")
                .push_bind(canonical.clone())
                .push(" THEN 0 ELSE 1 END, id LIMIT 1");
        }
        None => {
            query.push(" ORDER BY id LIMIT 1");
        }
    }
    let Some(security) = query.build_query_as::<Row>().fetch_optional(db).await? else {
        return Ok(None);
    };

    let Some(canonical) = canonical else {
        return Ok(Some(security));
    };
    if security
        .exchange_operating_mic
        .as_deref()
        .unwrap_or("")
        .to_uppercase()
        == canonical
    {
        return Ok(Some(security));
    }

    let existing_canonical: Option<Row> = sqlx::query_as(
        "SELECT * FROM securities WHERE ticker = $1 AND exchange_operating_mic = $2 LIMIT 1",
    )
    .bind(&security.ticker)
    .bind(&canonical)
    .fetch_optional(db)
    .await?;
    if existing_canonical.is_some() {
        return Ok(existing_canonical);
    }

    let upgraded = sqlx::query_as(
        "UPDATE securities SET exchange_operating_mic = $2, updated_at = now() WHERE id = $1 RETURNING *",
    )
    .bind(security.id)
    .bind(&canonical)
    .fetch_one(db)
    .await?;
    Ok(Some(upgraded))
}

/// `Security.cash_for(account, currency:)`: the synthetic cash security of an account, created on
/// first use. A currency other than the account's gets its own cash security.
pub async fn cash_for(
    db: &Db,
    account_id: Uuid,
    account_currency: &str,
    currency: Option<&str>,
) -> sqlx::Result<Row> {
    let currency = currency.map(str::to_uppercase);
    let distinct = currency
        .as_deref()
        .is_some_and(|c| !c.is_empty() && c != account_currency.to_uppercase());
    let ticker = match (&currency, distinct) {
        (Some(c), true) => format!("CASH-{account_id}-{c}"),
        _ => format!("CASH-{account_id}"),
    }
    .to_uppercase();
    let name = match (&currency, distinct) {
        (Some(c), true) => format!("Cash ({c})"),
        _ => "Cash".to_string(),
    };

    if let Some(existing) = sqlx::query_as::<_, Row>(
        "SELECT * FROM securities WHERE ticker = $1 AND kind = 'cash' LIMIT 1",
    )
    .bind(&ticker)
    .fetch_optional(db)
    .await?
    {
        return Ok(existing);
    }

    sqlx::query_as(
        "INSERT INTO securities (ticker, kind, name, offline, created_at, updated_at) \
         VALUES ($1, 'cash', $2, true, now(), now()) RETURNING *",
    )
    .bind(&ticker)
    .bind(&name)
    .fetch_one(db)
    .await
}

/// `Security#destroy`: its splits and prices go with it (`dependent: :destroy`), its trades keep
/// their entries with the security unset (`dependent: :nullify`).
pub async fn destroy(db: &Db, security_id: Uuid) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM security_splits WHERE security_id = $1")
        .bind(security_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM security_prices WHERE security_id = $1")
        .bind(security_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE trades SET security_id = NULL WHERE security_id = $1")
        .bind(security_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM securities WHERE id = $1")
        .bind(security_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// `Security::ComboboxOption`: a search result the picker shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComboboxOption {
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub logo_url: Option<String>,
    pub exchange_operating_mic: Option<String>,
    pub country_code: Option<String>,
    pub price_provider: Option<String>,
    pub currency: Option<String>,
    pub isin: Option<String>,
}

impl ComboboxOption {
    /// `id`: `symbol|mic|provider`, with a missing part as an empty string.
    pub fn id(&self) -> String {
        format!(
            "{}|{}|{}",
            self.symbol.as_deref().unwrap_or(""),
            self.exchange_operating_mic.as_deref().unwrap_or(""),
            self.price_provider.as_deref().unwrap_or("")
        )
    }
}
