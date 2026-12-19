//! Rule groups (Sure's `RuleGroup`): a folder for rules, so a long rule list stays readable. It
//! only arranges the list: rules still run as one list from top to bottom (see `layout`), and a
//! group has no state of its own.

use chrono::Utc;
use kernel::db::Db;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::layout;
use crate::model::RuleGroup;
use crate::save;

pub const NAME_MAX: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum GroupError {
    /// The full messages of a refused save.
    #[error("{}", .0.join(", "))]
    Invalid(Vec<String>),
    #[error("rule group not found")]
    NotFound,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// What `normalize_name` does: strips a name that is storable text.
pub fn normalize_name(name: &str) -> String {
    if name.contains('\0') {
        name.to_string()
    } else {
        name.trim().to_string()
    }
}

/// The messages `RuleGroup`'s validations add for `name`, for a family that already holds the
/// groups in `taken` (excluding the group being saved).
pub fn name_errors(name: &str, taken: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    if name.contains('\0') {
        errors.push("Name is invalid".to_string());
        return errors;
    }
    if name.is_empty() {
        errors.push("Name can't be blank".to_string());
    } else if name.chars().count() > NAME_MAX {
        errors.push(format!("Name is too long (maximum is {NAME_MAX} characters)"));
    }
    if taken.iter().any(|other| other == name) {
        errors.push("Name has already been taken".to_string());
    }
    errors
}

async fn taken_names(
    conn: &mut PgConnection,
    family_id: Uuid,
    except: Option<Uuid>,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT name FROM rule_groups WHERE family_id = $1 AND ($2::uuid IS NULL OR id <> $2)",
    )
    .bind(family_id)
    .bind(except)
    .fetch_all(conn)
    .await
}

/// `family.rule_groups.create`: validates and appends the group after every rule and group.
pub async fn create(db: &Db, family_id: Uuid, name: &str) -> Result<RuleGroup, GroupError> {
    let mut tx = db.begin().await?;
    let group = create_in(&mut tx, family_id, name).await?;
    tx.commit().await?;
    Ok(group)
}

pub(crate) async fn create_in(
    conn: &mut PgConnection,
    family_id: Uuid,
    name: &str,
) -> Result<RuleGroup, GroupError> {
    let name = normalize_name(name);
    let errors = name_errors(&name, &taken_names(conn, family_id, None).await?);
    if !errors.is_empty() {
        return Err(GroupError::Invalid(errors));
    }
    let position = layout::next_position(conn, family_id).await?;
    let now = Utc::now().naive_utc();
    let group = sqlx::query_as(
        "INSERT INTO rule_groups (family_id, name, position, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $4) RETURNING *",
    )
    .bind(family_id)
    .bind(&name)
    .bind(position)
    .bind(now)
    .fetch_one(conn)
    .await?;
    Ok(group)
}

/// `RuleGroup.find_or_create_named!`: the family's group with that name, created if missing.
pub(crate) async fn find_or_create_named(
    conn: &mut PgConnection,
    family_id: Uuid,
    name: &str,
) -> Result<RuleGroup, GroupError> {
    let existing: Option<RuleGroup> =
        sqlx::query_as("SELECT * FROM rule_groups WHERE family_id = $1 AND name = $2")
            .bind(family_id)
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?;
    match existing {
        Some(group) => Ok(group),
        None => create_in(conn, family_id, name).await,
    }
}

pub async fn rename(
    db: &Db,
    family_id: Uuid,
    id: Uuid,
    name: &str,
) -> Result<RuleGroup, GroupError> {
    let mut tx = db.begin().await?;
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM rule_groups WHERE id = $1 AND family_id = $2 FOR UPDATE")
            .bind(id)
            .bind(family_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(GroupError::NotFound);
    }
    let name = normalize_name(name);
    let errors = name_errors(&name, &taken_names(&mut tx, family_id, Some(id)).await?);
    if !errors.is_empty() {
        return Err(GroupError::Invalid(errors));
    }
    let group = sqlx::query_as(
        "UPDATE rule_groups SET name = $2, updated_at = $3 WHERE id = $1 RETURNING *",
    )
    .bind(id)
    .bind(&name)
    .bind(Utc::now().naive_utc())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(group)
}

/// The rules stay where they are, now without a group (`has_many :rules, dependent: :nullify`).
pub async fn destroy(db: &Db, family_id: Uuid, id: Uuid) -> Result<(), GroupError> {
    let mut tx = db.begin().await?;
    sqlx::query("UPDATE rules SET rule_group_id = NULL WHERE rule_group_id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    let deleted = sqlx::query("DELETE FROM rule_groups WHERE id = $1 AND family_id = $2")
        .bind(id)
        .bind(family_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted == 0 {
        return Err(GroupError::NotFound);
    }
    tx.commit().await?;
    Ok(())
}

/// `RuleGroup#switch_rules`: switches every rule of the group on or off, one by one, each through
/// its own validation. Returns the rules left as they were (invalid ones).
pub async fn switch_rules(
    db: &Db,
    family_id: Uuid,
    group_id: Uuid,
    active: bool,
) -> sqlx::Result<Vec<Uuid>> {
    let rules: Vec<crate::model::Rule> = sqlx::query_as(
        "SELECT * FROM rules WHERE family_id = $1 AND rule_group_id = $2 \
         ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .bind(group_id)
    .fetch_all(db)
    .await?;
    let mut unchanged = Vec::new();
    for rule in rules {
        let id = rule.id;
        if !save::set_active(db, rule, active).await? {
            unchanged.push(id);
        }
    }
    Ok(unchanged)
}
