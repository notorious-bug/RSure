//! A credit card with its own account in the fixture family, and the entries and balance records a
//! statement test adds to it (Sure's `statement_card` helper).

use chrono::NaiveDate;
use engine_balances::calc::Strategy;
use engine_balances::materializer::Materializer;
use feat_accounts::credit_card_interest::Interest;
use feat_accounts::credit_card_statement::{self as statement, Card, Summary};
use kernel::test_support::identify;
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

use super::SignedIn;

pub fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

pub fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

pub fn some(text: &str) -> Option<Decimal> {
    Some(dec(text))
}

/// A card with its own account in the fixture family, and the entries and balance records a test
/// adds to it. Sure's `statement_card` helper, with `today` as the family's date for the balances.
pub struct Book {
    pub app: SignedIn,
    pub card: Card,
    pub today: NaiveDate,
}

impl Book {
    pub async fn new(
        close: u32,
        due: u32,
        minimum: Option<&str>,
        currency: &str,
        today: NaiveDate,
    ) -> Self {
        let app = SignedIn::new().await;
        let family = super::family_id();
        let card_id = Uuid::new_v4();
        let account = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO credit_cards (id, statement_close_day, due_day, minimum_payment, apr, \
                 available_credit, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 18.99, 5000, now(), now())",
        )
        .bind(card_id)
        .bind(close as i32)
        .bind(due as i32)
        .bind(minimum.map(dec))
        .execute(&*app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO accounts (id, family_id, owner_id, accountable_id, accountable_type, name, \
                 currency, balance, cash_balance, status, created_at, updated_at) \
             VALUES ($1, $2, (SELECT id FROM users WHERE family_id = $2 ORDER BY created_at LIMIT 1), \
                 $3, 'CreditCard', 'Statement Cycle Card', $4, 0, 0, 'active', now(), now())",
        )
        .bind(account)
        .bind(family)
        .bind(card_id)
        .bind(currency)
        .execute(&*app.db)
        .await
        .unwrap();
        let card = Card::load(&app.db, account, family).await.unwrap().unwrap();
        Self { app, card, today }
    }

    /// The card's apr, when the test wants one other than the 18.99 the card is built with.
    pub async fn set_apr(&self, apr: Option<&str>) {
        sqlx::query(
            "UPDATE credit_cards SET apr = $2 WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(self.card.account_id)
        .bind(apr.map(dec))
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    pub async fn set_minimum(&self, minimum: Option<&str>) {
        sqlx::query(
            "UPDATE credit_cards SET minimum_payment = $2 WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)",
        )
        .bind(self.card.account_id)
        .bind(minimum.map(dec))
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// Sure's `charge`: a transaction on the card (positive is a charge, negative a payment),
    /// then the balance records are rebuilt. Returns the entry's id.
    pub async fn charge(&self, on: NaiveDate, amount: &str) -> Uuid {
        self.entry(on, amount, &self.card.currency, "Transaction")
            .await
    }

    /// An entry in any currency, added without rebuilding the balances.
    pub async fn entry(&self, on: NaiveDate, amount: &str, currency: &str, kind: &str) -> Uuid {
        let entryable_id = Uuid::new_v4();
        if kind == "Transaction" {
            sqlx::query(
                "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
            )
            .bind(entryable_id)
            .execute(&*self.app.db)
            .await
            .unwrap();
        } else {
            sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, 'reconciliation', now(), now())")
                .bind(entryable_id)
                .execute(&*self.app.db)
                .await
                .unwrap();
        }
        let entry_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, 'Statement test entry', $6, $7, now(), now())",
        )
        .bind(entry_id)
        .bind(self.card.account_id)
        .bind(dec(amount))
        .bind(currency)
        .bind(on)
        .bind(kind)
        .bind(entryable_id)
        .execute(&*self.app.db)
        .await
        .unwrap();
        self.materialize().await;
        entry_id
    }

    /// A transaction added without rebuilding the balance records, so they do not hold it.
    pub async fn entry_without_records(&self, on: NaiveDate, amount: &str) {
        let entryable_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO transactions (id, created_at, updated_at) VALUES ($1, now(), now())",
        )
        .bind(entryable_id)
        .execute(&*self.app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, 'Statement test entry', 'Transaction', $5, now(), now())",
        )
        .bind(self.card.account_id)
        .bind(dec(amount))
        .bind(&self.card.currency)
        .bind(on)
        .bind(entryable_id)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// Sure's `balance_update`: a reconciliation that states the balance owed on that date.
    pub async fn balance_update(&self, on: NaiveDate, balance: &str) {
        self.entry(on, balance, &self.card.currency, "Valuation")
            .await;
    }

    /// The balance records the account header and the statement read, as sync builds them.
    pub async fn materialize(&self) {
        Materializer::new(self.card.account_id, Strategy::Forward, self.today)
            .materialize_balances(&self.app.db)
            .await
            .unwrap();
    }

    /// The statement as the card stands now, since a test may change its rates after it is built.
    pub async fn summary(&self, as_of: NaiveDate) -> Summary {
        let card = Card::load(&self.app.db, self.card.account_id, self.card.family_id)
            .await
            .unwrap()
            .unwrap();
        statement::summary(&self.app.db, &card, as_of)
            .await
            .unwrap()
            .expect("the card has a statement cycle")
    }

    pub async fn last_close_balance(&self, as_of: NaiveDate) -> Option<Decimal> {
        self.summary(as_of).await.balance
    }

    /// Sure's `interest_card`: an 18% card whose cycle closes on `close`, due on `due` (or by an
    /// offset the test sets), with the balances read through the end of 2026.
    pub async fn interest(close: u32, due: Option<u32>) -> Self {
        let book = Self::new(
            close,
            due.unwrap_or(1),
            Some("100"),
            "USD",
            date(2026, 12, 31),
        )
        .await;
        let due_clause = if due.is_none() {
            ", due_day = NULL"
        } else {
            ""
        };
        book.set(&format!("apr = 18{due_clause}")).await;
        book
    }

    /// Updates the card's own row, as `card.update!` does: `assignments` is a `SET` clause.
    pub async fn set(&self, assignments: &str) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE credit_cards SET {assignments} \
              WHERE id = (SELECT accountable_id FROM accounts WHERE id = $1)"
        )))
        .bind(self.card.account_id)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// The card as it stands now.
    pub async fn fresh(&self) -> Card {
        Card::load(&self.app.db, self.card.account_id, self.card.family_id)
            .await
            .unwrap()
            .unwrap()
    }

    /// `card.cycle_interest(last_close:, as_of:, accrue_to:)`.
    pub async fn cycle_interest(
        &self,
        last_close: NaiveDate,
        as_of: NaiveDate,
        accrue_to: Option<NaiveDate>,
    ) -> Option<Interest> {
        statement::cycle_interest(
            &self.app.db,
            &self.fresh().await,
            last_close,
            as_of,
            accrue_to,
        )
        .await
        .unwrap()
    }

    /// The interest through `as_of` of the cycle after `last_close`, as text.
    pub async fn interest_to(&self, last_close: NaiveDate, as_of: NaiveDate) -> Option<Decimal> {
        self.cycle_interest(last_close, as_of, None)
            .await
            .map(|interest| interest.to_as_of)
    }

    pub async fn next_due(&self, as_of: NaiveDate) -> Option<NaiveDate> {
        statement::next_payment_due_date(&self.app.db, &self.fresh().await, as_of)
            .await
            .unwrap()
    }

    /// The card's statement cycle with its uploaded statements.
    pub async fn cycle(&self) -> feat_accounts::credit_card_cycle::StatementCycle {
        self.fresh()
            .await
            .statement_cycle(&self.app.db)
            .await
            .unwrap()
            .expect("the card has a close day")
    }

    /// A statement uploaded and linked to the card, with what the parser read.
    pub async fn stored_statement(&self, period_end_on: NaiveDate, closing_balance: Option<&str>) {
        self.stored_statement_with(period_end_on, closing_balance, Some("USD"), "stored", None)
            .await;
    }

    pub async fn stored_statement_with(
        &self,
        period_end_on: NaiveDate,
        closing_balance: Option<&str>,
        currency: Option<&str>,
        upload_status: &str,
        created_at: Option<chrono::NaiveDateTime>,
    ) {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO account_statements (id, account_id, family_id, byte_size, checksum, \
                 content_type, filename, period_start_on, period_end_on, closing_balance, currency, \
                 upload_status, review_status, source, sanitized_parser_output, created_at, updated_at) \
             VALUES ($1, $2, $3, 100, $4, 'application/pdf', 'statement.pdf', $5, $6, $7, $8, $9, \
                 'linked', 'manual_upload', '{}', COALESCE($10, now()), now())",
        )
        .bind(id)
        .bind(self.card.account_id)
        .bind(self.card.family_id)
        .bind(id.simple().to_string())
        .bind(period_end_on - chrono::Duration::days(28))
        .bind(period_end_on)
        .bind(closing_balance.map(dec))
        .bind(currency)
        .bind(upload_status)
        .bind(created_at)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// A sync of the account in `status`, with the window it was asked for.
    pub async fn sync(&self, status: &str, window_start: Option<NaiveDate>, full_resync: bool) {
        sqlx::query(
            "INSERT INTO syncs (id, syncable_type, syncable_id, status, window_start_date, \
                 full_resync_requested, created_at, updated_at) \
             VALUES (gen_random_uuid(), 'Account', $1, $2, $3, $4, now(), now())",
        )
        .bind(self.card.account_id)
        .bind(status)
        .bind(window_start)
        .bind(full_resync)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// Links the account to a provider, as a Plaid or other sync does.
    pub async fn link_provider(&self, provider_type: &str) {
        sqlx::query(
            "INSERT INTO account_providers (id, account_id, provider_id, provider_type, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, gen_random_uuid(), $2, now(), now())",
        )
        .bind(self.card.account_id)
        .bind(provider_type)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// An anchor valuation: `opening_anchor` or `current_anchor`, with the balance it states.
    pub async fn anchor(&self, kind: &str, on: NaiveDate, amount: &str) {
        let valuation = Uuid::new_v4();
        sqlx::query("INSERT INTO valuations (id, kind, created_at, updated_at) VALUES ($1, $2, now(), now())")
            .bind(valuation)
            .bind(kind)
            .execute(&*self.app.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO entries (id, account_id, amount, currency, date, name, entryable_type, \
                 entryable_id, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, 'Anchor', 'Valuation', $5, now(), now())",
        )
        .bind(self.card.account_id)
        .bind(dec(amount))
        .bind(&self.card.currency)
        .bind(on)
        .bind(valuation)
        .execute(&*self.app.db)
        .await
        .unwrap();
    }

    /// A linked account's sync calculates its balances back from the provider's.
    pub async fn reverse_materialize(&self) {
        Materializer::new(self.card.account_id, Strategy::Reverse, self.today)
            .materialize_balances(&self.app.db)
            .await
            .unwrap();
    }

    /// The end balances of the account on the days `from` to `to`, whole currency units.
    pub async fn end_balances(&self, from: NaiveDate, to: NaiveDate) -> Vec<Decimal> {
        sqlx::query_scalar(
            "SELECT end_balance FROM balances WHERE account_id = $1 AND currency = $2 \
               AND date BETWEEN $3 AND $4 ORDER BY date",
        )
        .bind(self.card.account_id)
        .bind(&self.card.currency)
        .bind(from)
        .bind(to)
        .fetch_all(&*self.app.db)
        .await
        .unwrap()
    }

    /// A minimum as Plaid's sync records it, with the `last_statement_issue_date` that dates the
    /// statement it belongs to.
    pub async fn report_plaid_minimum(&self, minimum: &str, issued_on: Option<NaiveDate>) {
        sqlx::query(
            "INSERT INTO data_enrichments (id, enrichable_id, enrichable_type, attribute_name, source, \
                 value, metadata, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, 'CreditCard', 'minimum_payment', 'plaid', $2::text::jsonb, $3, now(), now()) \
             ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name) \
             DO UPDATE SET value = EXCLUDED.value, metadata = EXCLUDED.metadata",
        )
        .bind(self.card.id)
        .bind(minimum)
        .bind(serde_json::json!({ "last_statement_issue_date": issued_on.map(|d| d.to_string()) }))
        .execute(&*self.app.db)
        .await
        .unwrap();
        self.set(&format!("minimum_payment = {minimum}")).await;
    }

    /// Sure's `scheduled_payment_series`: a recurring transfer into the card from the fixture
    /// depository, with its occurrences.
    pub async fn scheduled_series(
        &self,
        next_expected: NaiveDate,
        occurrences: &[NaiveDate],
    ) -> Uuid {
        let series = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO recurring_transactions (id, family_id, account_id, destination_account_id, \
                 name, amount, currency, status, bill_type, manual, dedup_scope, expected_day_of_month, \
                 last_occurrence_date, next_expected_date, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'Card payment', 100, 'USD', 'active', 'transfer', true, $5, 1, \
                 $6, $7, now(), now())",
        )
        .bind(series)
        .bind(super::family_id())
        .bind(identify("depository"))
        .bind(self.card.account_id)
        .bind(format!("card-payment-{series}"))
        .bind(next_expected - chrono::Duration::days(30))
        .bind(next_expected)
        .execute(&*self.app.db)
        .await
        .unwrap();
        for due in occurrences {
            sqlx::query(
                "INSERT INTO recurring_occurrences (id, recurring_transaction_id, family_id, currency, \
                     due_on, original_due_on, status, created_at, updated_at) \
                 VALUES (gen_random_uuid(), $1, $2, 'USD', $3, $3, 'scheduled', now(), now())",
            )
            .bind(series)
            .bind(super::family_id())
            .bind(due)
            .execute(&*self.app.db)
            .await
            .unwrap();
        }
        series
    }
}
