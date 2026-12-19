//! `RuleGroupTest`.

mod common;

use common::*;
use feat_rules::groups::{self, GroupError};

#[tokio::test]
async fn names_are_unique_per_family_and_stripped() {
    let db = fixture_db().await;
    groups::create(&db, empty_family(), "Food")
        .await
        .expect("group");

    assert!(matches!(
        groups::create(&db, empty_family(), " Food ").await,
        Err(GroupError::Invalid(_))
    ));
    assert!(groups::create(&db, dylan_family(), "Food").await.is_ok());
}

#[tokio::test]
async fn rejects_text_the_database_cannot_store() {
    let db = fixture_db().await;

    assert!(matches!(
        groups::create(&db, empty_family(), "Fo\0od").await,
        Err(GroupError::Invalid(_))
    ));
}

#[tokio::test]
async fn switch_rules_switches_every_rule_of_the_group_and_only_those() {
    let db = fixture_db().await;
    let family = empty_family();
    let group = groups::create(&db, family, "Food").await.expect("group");
    let first = simple_rule(&db, family, "first", Some(group.id)).await;
    let second = simple_rule(&db, family, "second", Some(group.id)).await;
    let outside = simple_rule(&db, family, "outside", None).await;
    let active = |id| {
        let db = db.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT active FROM rules WHERE id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .expect("active")
        }
    };

    assert!(
        groups::switch_rules(&db, family, group.id, true)
            .await
            .expect("switched")
            .is_empty()
    );
    assert!(active(first.id).await);
    assert!(active(second.id).await);
    assert!(!active(outside.id).await);

    assert!(
        groups::switch_rules(&db, family, group.id, false)
            .await
            .expect("switched")
            .is_empty()
    );
    assert!(!active(first.id).await);
}
