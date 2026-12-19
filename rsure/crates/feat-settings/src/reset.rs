//! `Family::FinancialDataReset` and `FamilyResetJob`: the profile page's "Reset account", which
//! deletes a family's accounts, categories, merchants, tags and the rest of its financial data and
//! keeps its users. Sure's "reset and preload sample data" variant is not ported: demo data is a
//! hosted-service extra.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::{self, Flash};
use kernel::models::{EntryableType, Role};
use serde_json::{Value, json};
use sqlx::PgConnection;
use ui::i18n::t_or;
use uuid::Uuid;

/// The job that runs the reset. Its arguments are `{"family_id"}`.
pub const RESET_JOB: &str = "family_reset";

/// SQLSTATE of a foreign key violation: the statement ran before the rows that reference its rows
/// were deleted.
const FOREIGN_KEY_VIOLATION: &str = "23503";

/// The tables whose rows belong to a family through their own `family_id`, and whose rows no other
/// financial data references once the accounts are gone. `$1` is the family id.
const FAMILY_TABLES: &[&str] = &[
    "DELETE FROM family_merchant_associations WHERE family_id = $1",
    "DELETE FROM import_source_mappings WHERE family_id = $1",
    "DELETE FROM import_mappings WHERE import_id IN (SELECT id FROM imports WHERE family_id = $1)",
    "DELETE FROM import_rows WHERE import_id IN (SELECT id FROM imports WHERE family_id = $1)",
    "DELETE FROM family_exports WHERE family_id = $1",
    "DELETE FROM imports WHERE family_id = $1",
    "DELETE FROM account_statements WHERE family_id = $1",
    "DELETE FROM import_sessions WHERE family_id = $1",
    "DELETE FROM recurring_occurrences WHERE family_id = $1",
    "DELETE FROM recurring_transaction_suggestions WHERE family_id = $1",
    "DELETE FROM recurring_transactions WHERE family_id = $1",
    "DELETE FROM rule_runs WHERE rule_id IN (SELECT id FROM rules WHERE family_id = $1)",
    "DELETE FROM rule_actions WHERE rule_id IN (SELECT id FROM rules WHERE family_id = $1)",
    "DELETE FROM rule_conditions WHERE rule_id IN (SELECT id FROM rules WHERE family_id = $1)",
    "DELETE FROM rules WHERE family_id = $1",
    "DELETE FROM rule_groups WHERE family_id = $1",
    "DELETE FROM budget_categories WHERE budget_id IN (SELECT id FROM budgets WHERE family_id = $1)",
    "DELETE FROM budgets WHERE family_id = $1",
    "DELETE FROM categories WHERE family_id = $1",
    "DELETE FROM tags WHERE family_id = $1",
    "DELETE FROM merchants WHERE family_id = $1",
    "DELETE FROM financekit_conflicts WHERE family_id = $1",
    "DELETE FROM financekit_account_lineages WHERE family_id = $1",
];

/// `DELETE /users/:id/reset`: queues the reset of the signed-in admin's family. Only the signed-in
/// user's own id is served, as Sure's `reset_user_path(@user)` only ever names it.
pub(super) async fn reset(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    jar: SignedCookieJar,
) -> Result<Response, kernel::AppError> {
    if id != current.user.id {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if !matches!(current.user.role, Role::Admin | Role::SuperAdmin) {
        let alert = Flash::alert(t_or(
            "users.reset.unauthorized",
            "You are not authorized to perform this action",
        ));
        return Ok((flash::set(jar, &alert), Redirect::to("/settings/profile")).into_response());
    }
    kernel::jobs::enqueue(
        &state.db,
        RESET_JOB,
        &json!({ "family_id": current.family.id }),
    )
    .await?;
    let notice = Flash::notice(t_or(
        "users.reset.success",
        "Your account has been reset. Data will be deleted in the background in some time.",
    ));
    Ok((flash::set(jar, &notice), Redirect::to("/settings/profile")).into_response())
}

pub(super) fn register_jobs(registry: &mut kernel::jobs::Registry) {
    registry.register(RESET_JOB, |state, args| async move {
        let family_id = family_id(&args)?;
        let deleted = reset_family(&state.db, family_id).await?;
        tracing::info!(%family_id, accounts = deleted, "family financial data reset");
        kernel::sync::request_family(&state.db, family_id).await?;
        Ok(())
    });
}

fn family_id(args: &Value) -> anyhow::Result<Uuid> {
    args.get("family_id")
        .and_then(Value::as_str)
        .and_then(|text| Uuid::parse_str(text).ok())
        .ok_or_else(|| anyhow::anyhow!("{RESET_JOB} needs a family_id"))
}

/// Deletes the family's financial data in one transaction and returns how many accounts it had.
///
/// # Errors
///
/// Returns the database error that stopped the reset; nothing is deleted then.
pub async fn reset_family(db: &kernel::db::Db, family_id: Uuid) -> anyhow::Result<u64> {
    let mut tx = db.begin().await?;
    let items = provider_item_tables(&mut tx).await?;
    delete_syncs(&mut tx, family_id, &items).await?;
    delete_transfers(&mut tx, family_id).await?;
    for statement in [
        "DELETE FROM taggings WHERE tag_id IN (SELECT id FROM tags WHERE family_id = $1)",
        "DELETE FROM goal_pledges WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
        "DELETE FROM goal_accounts WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)",
    ] {
        sqlx::query(statement)
            .bind(family_id)
            .execute(&mut *tx)
            .await?;
    }
    delete_entries(&mut tx, family_id).await?;
    let accounts = delete_accounts(&mut tx, family_id).await?;

    let mut statements: Vec<String> = FAMILY_TABLES.iter().map(|s| (*s).to_owned()).collect();
    for table in &items {
        statements.extend(provider_item_statements(&mut tx, table).await?);
    }
    run_until_settled(&mut tx, family_id, statements).await?;
    tx.commit().await?;
    Ok(accounts)
}

/// The tables of provider connections (`plaid_items`, `ibkr_items`, ...): those named `*_items`
/// that carry a `family_id`.
async fn provider_item_tables(conn: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT c.table_name::text FROM information_schema.columns c
         WHERE c.table_schema = current_schema() AND c.column_name = 'family_id'
           AND c.table_name LIKE '%\\_items' ORDER BY c.table_name",
    )
    .fetch_all(conn)
    .await
}

/// `Sync.for_family`: the syncs of the family, its accounts and its provider items.
async fn delete_syncs(
    conn: &mut PgConnection,
    family_id: Uuid,
    items: &[String],
) -> sqlx::Result<()> {
    let mut sql = String::from(
        "DELETE FROM syncs WHERE syncable_id = $1
         OR syncable_id IN (SELECT id FROM accounts WHERE family_id = $1)",
    );
    for table in items {
        sql.push_str(&format!(
            " OR syncable_id IN (SELECT id FROM {table} WHERE family_id = $1)"
        ));
    }
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(family_id)
        .execute(conn)
        .await?;
    Ok(())
}

async fn delete_transfers(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<()> {
    let transactions = "SELECT e.entryable_id FROM entries e
        JOIN accounts a ON a.id = e.account_id
        WHERE a.family_id = $1 AND e.entryable_type = 'Transaction'";
    for table in ["transfers", "rejected_transfers"] {
        let sql = format!(
            "DELETE FROM {table} WHERE inflow_transaction_id IN ({transactions})
             OR outflow_transaction_id IN ({transactions})"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(family_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Deletes the entries with their transactions, valuations and trades (Sure's polymorphic
/// associations have no SQL cascade), then the holdings and balances.
async fn delete_entries(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<()> {
    let entries: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        "DELETE FROM entries WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)
         RETURNING entryable_type, entryable_id",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await?;
    for kind in EntryableType::ALL {
        let ids: Vec<Uuid> = entries
            .iter()
            .filter(|(stored, _)| stored.as_deref() == Some(kind.as_str()))
            .filter_map(|(_, id)| *id)
            .collect();
        let sql = format!("DELETE FROM {} WHERE id = ANY($1)", kind.table());
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .execute(&mut *conn)
            .await?;
    }
    for table in [
        "holdings",
        "balances",
        "account_shares",
        "account_providers",
    ] {
        let sql = format!(
            "DELETE FROM {table} WHERE account_id IN (SELECT id FROM accounts WHERE family_id = $1)"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(family_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Deletes the accounts and their accountable rows (and a property's address).
async fn delete_accounts(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<u64> {
    let accounts: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        "DELETE FROM accounts WHERE family_id = $1 RETURNING accountable_type, accountable_id",
    )
    .bind(family_id)
    .fetch_all(&mut *conn)
    .await?;
    for kind in kernel::models::AccountableType::ALL {
        let ids: Vec<Uuid> = accounts
            .iter()
            .filter(|(stored, _)| stored.as_deref() == Some(kind.as_str()))
            .filter_map(|(_, id)| *id)
            .collect();
        if *kind == kernel::models::AccountableType::Property {
            sqlx::query(
                "DELETE FROM addresses WHERE addressable_type = 'Property' AND addressable_id = ANY($1)",
            )
            .bind(&ids)
            .execute(&mut *conn)
            .await?;
        }
        let sql = format!("DELETE FROM {} WHERE id = ANY($1)", kind.table());
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .execute(&mut *conn)
            .await?;
    }
    Ok(accounts.len() as u64)
}

/// The deletes of a provider item table and of every table with a foreign key to it, such as its
/// provider accounts.
async fn provider_item_statements(
    conn: &mut PgConnection,
    table: &str,
) -> sqlx::Result<Vec<String>> {
    let children: Vec<(String, String)> = sqlx::query_as(
        "SELECT child.relname::text, att.attname::text
         FROM pg_constraint con
         JOIN pg_class child ON child.oid = con.conrelid
         JOIN pg_class parent ON parent.oid = con.confrelid
         JOIN pg_attribute att ON att.attrelid = con.conrelid AND att.attnum = con.conkey[1]
         WHERE con.contype = 'f' AND parent.relname = $1 AND child.relname <> $1
           AND parent.relnamespace = current_schema()::regnamespace
         ORDER BY 1, 2",
    )
    .bind(table)
    .fetch_all(conn)
    .await?;
    let mut statements: Vec<String> = children
        .into_iter()
        .map(|(child, column)| {
            format!(
                "DELETE FROM {child} WHERE {column} IN (SELECT id FROM {table} WHERE family_id = $1)"
            )
        })
        .collect();
    statements.push(format!("DELETE FROM {table} WHERE family_id = $1"));
    Ok(statements)
}

/// Runs the statements, each in a savepoint. One that hits a foreign key goes back in the queue
/// until the rows referencing its rows are gone, so the list's order need not be exact.
async fn run_until_settled(
    conn: &mut PgConnection,
    family_id: Uuid,
    mut pending: Vec<String>,
) -> anyhow::Result<()> {
    while !pending.is_empty() {
        let mut blocked = Vec::new();
        let mut last_error = None;
        for statement in &pending {
            sqlx::query("SAVEPOINT reset_step")
                .execute(&mut *conn)
                .await?;
            let result = sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
                .bind(family_id)
                .execute(&mut *conn)
                .await;
            match result {
                Ok(_) => {
                    sqlx::query("RELEASE SAVEPOINT reset_step")
                        .execute(&mut *conn)
                        .await?;
                }
                Err(sqlx::Error::Database(error))
                    if error.code().as_deref() == Some(FOREIGN_KEY_VIOLATION) =>
                {
                    sqlx::query("ROLLBACK TO SAVEPOINT reset_step")
                        .execute(&mut *conn)
                        .await?;
                    last_error = Some(error.to_string());
                    blocked.push(statement.clone());
                }
                Err(error) => return Err(error.into()),
            }
        }
        if blocked.len() == pending.len() {
            anyhow::bail!(
                "reset is blocked by remaining references: {}",
                last_error.unwrap_or_default()
            );
        }
        pending = blocked;
    }
    Ok(())
}
