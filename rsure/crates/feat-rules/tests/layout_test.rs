//! `Rule::LayoutTest`.

mod common;

use common::*;
use feat_rules::groups;
use feat_rules::layout::{self, ReorderError};
use feat_rules::model::Rule;
use feat_rules::save::{self, RuleInput, SaveOptions};
use uuid::Uuid;

async fn move_rule(db: &kernel::db::Db, family: Uuid, rule: Uuid, group: Option<Uuid>) {
    let input = RuleInput {
        rule_group_id: Some(group),
        ..Default::default()
    };
    save::save_rule(db, family, Some(rule), &input, SaveOptions::default())
        .await
        .expect("rule moved");
}

async fn keys(db: &kernel::db::Db, family: Uuid) -> Vec<String> {
    layout::items(db, family)
        .await
        .expect("items")
        .iter()
        .map(layout::Item::key)
        .collect()
}

fn rule_key(rule: &Rule) -> String {
    format!("rule:{}", rule.id)
}

#[tokio::test]
async fn lists_groups_and_rules_without_a_group_by_position() {
    let db = fixture_db().await;
    let family = empty_family();
    let loose = simple_rule(&db, family, "Loose", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let grouped = simple_rule(&db, family, "Grouped", Some(group.id)).await;
    let later = simple_rule(&db, family, "Later", None).await;

    assert_eq!(
        keys(&db, family).await,
        vec![
            rule_key(&loose),
            format!("group:{}", group.id),
            rule_key(&later)
        ]
    );
    let items = layout::items(&db, family).await.expect("items");
    match &items[1] {
        layout::Item::Group { rules, .. } => {
            assert_eq!(
                rules.iter().map(|r| r.id).collect::<Vec<_>>(),
                vec![grouped.id]
            );
        }
        layout::Item::Rule(_) => panic!("a group is second"),
    }
}

#[tokio::test]
async fn a_rule_joining_a_group_runs_at_the_end_of_that_group() {
    let db = fixture_db().await;
    let family = empty_family();
    let group = groups::create(&db, family, "Food").await.expect("group");
    let _first = simple_rule(&db, family, "First in group", Some(group.id)).await;
    let _loose = simple_rule(&db, family, "Loose", None).await;
    let joining = simple_rule(&db, family, "Joining", None).await;

    move_rule(&db, family, joining.id, Some(group.id)).await;

    assert_eq!(
        ordered_names(&db, family).await,
        vec!["First in group", "Joining", "Loose"]
    );
}

#[tokio::test]
async fn a_rule_leaving_a_group_stays_right_below_it() {
    let db = fixture_db().await;
    let family = empty_family();
    let group = groups::create(&db, family, "Food").await.expect("group");
    let _staying = simple_rule(&db, family, "Staying", Some(group.id)).await;
    let leaving = simple_rule(&db, family, "Leaving", Some(group.id)).await;
    let loose = simple_rule(&db, family, "Loose", None).await;

    move_rule(&db, family, leaving.id, None).await;

    assert_eq!(
        keys(&db, family).await,
        vec![
            format!("group:{}", group.id),
            rule_key(&leaving),
            rule_key(&loose)
        ]
    );
    assert_eq!(
        ordered_names(&db, family).await,
        vec!["Staying", "Leaving", "Loose"]
    );
}

#[tokio::test]
async fn placing_a_rule_in_a_group_leaves_the_items_above_it_alone() {
    let db = fixture_db().await;
    let family = empty_family();
    let above = simple_rule(&db, family, "Above", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let joining = simple_rule(&db, family, "Joining", None).await;

    move_rule(&db, family, joining.id, Some(group.id)).await;

    let position: i32 = sqlx::query_scalar("SELECT position FROM rules WHERE id = $1")
        .bind(above.id)
        .fetch_one(&*db)
        .await
        .expect("position");
    assert_eq!(position, above.position);
    assert_eq!(
        keys(&db, family).await,
        vec![rule_key(&above), format!("group:{}", group.id)]
    );
}

#[tokio::test]
async fn reorder_moves_a_group_together_with_its_rules() {
    let db = fixture_db().await;
    let family = empty_family();
    let loose = simple_rule(&db, family, "Loose", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let _first = simple_rule(&db, family, "First", Some(group.id)).await;
    let _second = simple_rule(&db, family, "Second", Some(group.id)).await;

    let order = vec![format!("group:{}", group.id), rule_key(&loose)];
    layout::reorder(&db, family, &order)
        .await
        .expect("reordered");

    assert_eq!(
        ordered_names(&db, family).await,
        vec!["First", "Second", "Loose"]
    );
    assert_eq!(keys(&db, family).await, order);
}

#[tokio::test]
async fn reorder_rejects_stale_foreign_and_duplicate_keys() {
    let db = fixture_db().await;
    let family = empty_family();
    let loose = simple_rule(&db, family, "Loose", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let grouped = simple_rule(&db, family, "Grouped", Some(group.id)).await;
    let foreign = format!("rule:{}", label("one"));
    let before = ordered_names(&db, family).await;

    let stale = vec![rule_key(&loose)];
    let with_foreign = vec![rule_key(&loose), format!("group:{}", group.id), foreign];
    let duplicate = vec![rule_key(&loose), rule_key(&loose)];
    let inside_group = vec![rule_key(&loose), rule_key(&grouped)];
    for keys in [stale, with_foreign, duplicate, inside_group] {
        assert!(matches!(
            layout::reorder(&db, family, &keys).await,
            Err(ReorderError::Items)
        ));
    }

    assert_eq!(ordered_names(&db, family).await, before);
    let position: i32 = sqlx::query_scalar("SELECT position FROM rules WHERE id = $1")
        .bind(label("one"))
        .fetch_one(&*db)
        .await
        .expect("position");
    assert_eq!(position, 1);
}

#[tokio::test]
async fn reorder_group_orders_the_rules_inside_a_group_and_keeps_its_place() {
    let db = fixture_db().await;
    let family = empty_family();
    simple_rule(&db, family, "Before", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let first = simple_rule(&db, family, "First", Some(group.id)).await;
    let second = simple_rule(&db, family, "Second", Some(group.id)).await;
    simple_rule(&db, family, "After", None).await;

    layout::reorder_group(&db, family, group.id, &[second.id, first.id])
        .await
        .expect("reordered");

    assert_eq!(
        ordered_names(&db, family).await,
        vec!["Before", "Second", "First", "After"]
    );
}

#[tokio::test]
async fn reorder_group_rejects_rules_outside_the_group() {
    let db = fixture_db().await;
    let family = empty_family();
    let group = groups::create(&db, family, "Food").await.expect("group");
    let grouped = simple_rule(&db, family, "Grouped", Some(group.id)).await;
    let loose = simple_rule(&db, family, "Loose", None).await;

    assert!(matches!(
        layout::reorder_group(&db, family, group.id, &[grouped.id, loose.id]).await,
        Err(ReorderError::GroupRules)
    ));
    assert!(matches!(
        layout::reorder_group(&db, family, group.id, &[]).await,
        Err(ReorderError::GroupRules)
    ));
}

#[tokio::test]
async fn deleting_a_group_keeps_its_rules_in_place_without_a_group() {
    let db = fixture_db().await;
    let family = empty_family();
    simple_rule(&db, family, "Before", None).await;
    let group = groups::create(&db, family, "Food").await.expect("group");
    let first = simple_rule(&db, family, "First", Some(group.id)).await;
    simple_rule(&db, family, "Second", Some(group.id)).await;
    simple_rule(&db, family, "After", None).await;

    groups::destroy(&db, family, group.id)
        .await
        .expect("destroyed");

    assert_eq!(
        ordered_names(&db, family).await,
        vec!["Before", "First", "Second", "After"]
    );
    assert!(
        keys(&db, family)
            .await
            .iter()
            .all(|key| key.starts_with("rule:"))
    );
    let group_id: Option<Uuid> =
        sqlx::query_scalar("SELECT rule_group_id FROM rules WHERE id = $1")
            .bind(first.id)
            .fetch_one(&*db)
            .await
            .expect("group id");
    assert_eq!(group_id, None);
}

#[tokio::test]
async fn an_empty_group_keeps_its_place() {
    let db = fixture_db().await;
    let family = empty_family();
    let first = simple_rule(&db, family, "First", None).await;
    let group = groups::create(&db, family, "Empty").await.expect("group");
    let last = simple_rule(&db, family, "Last", None).await;

    let order = vec![
        rule_key(&last),
        format!("group:{}", group.id),
        rule_key(&first),
    ];
    layout::reorder(&db, family, &order)
        .await
        .expect("reordered");

    assert_eq!(keys(&db, family).await, order);
}
