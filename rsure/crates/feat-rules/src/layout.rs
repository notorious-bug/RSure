//! The rules page as a list of top-level items (Sure's `Rule::Layout`): rules without a group
//! and rule groups, in any mix. A group holds its rules as one block, so the list still reads as
//! the order the rules run in.
//!
//! Rules and groups share one position sequence. A group's position marks its place among the
//! top-level items, and its rules follow it directly, so ordering rules by position is the order
//! the page shows. Every change that moves a rule into or out of a group places it to keep it
//! that way. Position writes take the family's advisory lock first, in the order every writer
//! takes it, so two of them cannot deadlock.

use kernel::db::{self, Db, lock_namespace};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::model::{Rule, RuleGroup};

/// A top-level item: a group with its rules, or a rule without a group.
#[derive(Debug, Clone)]
pub enum Item {
    Group { group: RuleGroup, rules: Vec<Rule> },
    Rule(Rule),
}

impl Item {
    /// `Rule::Layout::Item#key`.
    pub fn key(&self) -> String {
        match self {
            Item::Group { group, .. } => format!("group:{}", group.id),
            Item::Rule(rule) => format!("rule:{}", rule.id),
        }
    }
}

/// `Rule.lock_positions!`: serializes position changes per family with a transaction-scoped
/// advisory lock. Without it, two rules created at the same time both read the same maximum
/// position and share one.
pub async fn lock_positions(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<()> {
    db::advisory_xact_lock(conn, lock_namespace::RULE_POSITION, &family_id.to_string()).await
}

/// `Rule.next_position_for`: the position after every rule and group of the family. Takes the
/// lock, so call it inside the transaction that writes the position.
pub async fn next_position(conn: &mut PgConnection, family_id: Uuid) -> sqlx::Result<i32> {
    lock_positions(conn, family_id).await?;
    let rules: Option<i32> =
        sqlx::query_scalar("SELECT MAX(position) FROM rules WHERE family_id = $1")
            .bind(family_id)
            .fetch_one(&mut *conn)
            .await?;
    let groups: Option<i32> =
        sqlx::query_scalar("SELECT MAX(position) FROM rule_groups WHERE family_id = $1")
            .bind(family_id)
            .fetch_one(&mut *conn)
            .await?;
    Ok(rules.unwrap_or(0).max(groups.unwrap_or(0)) + 1)
}

/// The family's top-level items in the order the page shows them. A group sorts before a rule on
/// the same position, so a rule that just left a group stays below it.
pub async fn items(db: &Db, family_id: Uuid) -> sqlx::Result<Vec<Item>> {
    let rules: Vec<Rule> = sqlx::query_as(
        "SELECT * FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    let groups: Vec<RuleGroup> = sqlx::query_as(
        "SELECT * FROM rule_groups WHERE family_id = $1 ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .fetch_all(db)
    .await?;
    Ok(arrange(groups, rules))
}

/// The items for already loaded groups and rules.
pub fn arrange(groups: Vec<RuleGroup>, rules: Vec<Rule>) -> Vec<Item> {
    let mut keyed: Vec<((i32, u8, usize), Item)> = Vec::new();
    let mut index = 0;
    for group in groups {
        let members: Vec<Rule> = rules
            .iter()
            .filter(|rule| rule.rule_group_id == Some(group.id))
            .cloned()
            .collect();
        keyed.push((
            (group.position, 0, index),
            Item::Group {
                group,
                rules: members,
            },
        ));
        index += 1;
    }
    for rule in rules
        .into_iter()
        .filter(|rule| rule.rule_group_id.is_none())
    {
        keyed.push(((rule.position, 1, index), Item::Rule(rule)));
        index += 1;
    }
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, item)| item).collect()
}

/// Moves a rule to right after the group's last other rule: the end of the group it joined, or
/// right below the group it left. The items after that spot shift down by one.
pub async fn place_after_group(
    conn: &mut PgConnection,
    family_id: Uuid,
    rule_id: Uuid,
    group_id: Uuid,
) -> sqlx::Result<()> {
    lock_positions(conn, family_id).await?;
    let group_position: Option<i32> =
        sqlx::query_scalar("SELECT position FROM rule_groups WHERE id = $1 AND family_id = $2")
            .bind(group_id)
            .bind(family_id)
            .fetch_optional(&mut *conn)
            .await?;
    let last_rule: Option<i32> = sqlx::query_scalar(
        "SELECT MAX(position) FROM rules WHERE family_id = $1 AND rule_group_id = $2 AND id <> $3",
    )
    .bind(family_id)
    .bind(group_id)
    .bind(rule_id)
    .fetch_one(&mut *conn)
    .await?;
    let anchor = group_position.unwrap_or(0).max(last_rule.unwrap_or(0));
    place_after_position(conn, family_id, rule_id, anchor).await
}

async fn place_after_position(
    conn: &mut PgConnection,
    family_id: Uuid,
    rule_id: Uuid,
    anchor: i32,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE rules SET position = position + 1 WHERE family_id = $1 AND id <> $2 AND position > $3",
    )
    .bind(family_id)
    .bind(rule_id)
    .bind(anchor)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE rule_groups SET position = position + 1 WHERE family_id = $1 AND position > $2",
    )
    .bind(family_id)
    .bind(anchor)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE rules SET position = $2 WHERE id = $1")
        .bind(rule_id)
        .bind(anchor + 1)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The keys did not name every item exactly once.
#[derive(Debug, thiserror::Error)]
pub enum ReorderError {
    #[error("keys must list every top-level item exactly once")]
    Items,
    #[error("rule_ids must list every rule of the group exactly once")]
    GroupRules,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `Rule::Layout#reorder!`: sets the order of the top-level items. `keys` lists every group and
/// every rule without a group exactly once, so a stale page cannot drop an item or put a rule
/// outside its group.
pub async fn reorder(db: &Db, family_id: Uuid, keys: &[String]) -> Result<(), ReorderError> {
    let mut tx = db.begin().await?;
    lock_positions(&mut tx, family_id).await?;
    let current = {
        let rules: Vec<Rule> = sqlx::query_as(
            "SELECT * FROM rules WHERE family_id = $1 ORDER BY position, created_at, id",
        )
        .bind(family_id)
        .fetch_all(&mut *tx)
        .await?;
        let groups: Vec<RuleGroup> = sqlx::query_as(
            "SELECT * FROM rule_groups WHERE family_id = $1 ORDER BY position, created_at, id",
        )
        .bind(family_id)
        .fetch_all(&mut *tx)
        .await?;
        arrange(groups, rules)
    };
    let mut wanted: Vec<&String> = keys.iter().collect();
    wanted.sort();
    let mut have: Vec<String> = current.iter().map(Item::key).collect();
    have.sort();
    if wanted.len() != have.len() || wanted.iter().zip(&have).any(|(a, b)| *a != b) {
        return Err(ReorderError::Items);
    }

    let mut rule_positions: Vec<(Uuid, i32)> = Vec::new();
    let mut group_positions: Vec<(Uuid, i32)> = Vec::new();
    let mut position = 0;
    for key in keys {
        let item = current
            .iter()
            .find(|item| &item.key() == key)
            .ok_or(ReorderError::Items)?;
        match item {
            Item::Group { group, rules } => {
                position += 1;
                group_positions.push((group.id, position));
                for rule in rules {
                    position += 1;
                    rule_positions.push((rule.id, position));
                }
            }
            Item::Rule(rule) => {
                position += 1;
                rule_positions.push((rule.id, position));
            }
        }
    }
    update_positions(&mut tx, "rules", family_id, &rule_positions).await?;
    update_positions(&mut tx, "rule_groups", family_id, &group_positions).await?;
    tx.commit().await?;
    Ok(())
}

/// `Rule::Layout#reorder_group!`: sets the order of the rules inside a group. `rule_ids` lists
/// every rule of the group exactly once. The group keeps its place in the list.
pub async fn reorder_group(
    db: &Db,
    family_id: Uuid,
    group_id: Uuid,
    rule_ids: &[Uuid],
) -> Result<(), ReorderError> {
    let mut tx = db.begin().await?;
    lock_positions(&mut tx, family_id).await?;
    let members: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, position FROM rules WHERE family_id = $1 AND rule_group_id = $2 \
         ORDER BY position, created_at, id",
    )
    .bind(family_id)
    .bind(group_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut wanted: Vec<Uuid> = rule_ids.to_vec();
    wanted.sort();
    let mut have: Vec<Uuid> = members.iter().map(|(id, _)| *id).collect();
    have.sort();
    if wanted != have {
        return Err(ReorderError::GroupRules);
    }
    let pairs: Vec<(Uuid, i32)> = rule_ids
        .iter()
        .copied()
        .zip(members.iter().map(|(_, position)| *position))
        .collect();
    update_positions(&mut tx, "rules", family_id, &pairs).await?;
    tx.commit().await?;
    Ok(())
}

async fn update_positions(
    conn: &mut PgConnection,
    table: &'static str,
    family_id: Uuid,
    pairs: &[(Uuid, i32)],
) -> sqlx::Result<()> {
    if pairs.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = pairs.iter().map(|(id, _)| *id).collect();
    let positions: Vec<i32> = pairs.iter().map(|(_, position)| *position).collect();
    let sql = format!(
        "UPDATE {table} SET position = new_positions.position \
         FROM unnest($1::uuid[], $2::integer[]) AS new_positions(id, position) \
         WHERE {table}.id = new_positions.id AND {table}.family_id = $3"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .bind(positions)
        .bind(family_id)
        .execute(conn)
        .await?;
    Ok(())
}
