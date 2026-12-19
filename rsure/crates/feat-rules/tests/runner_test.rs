//! `Rule::RunnerTest`. The AI cases are left out with the AI actions (see the PR).

mod common;

use common::*;
use feat_rules::runner::{ExecutionType, RunError, Runner};
use uuid::Uuid;

struct World {
    db: kernel::test_support::TestDb,
    family: Uuid,
    groceries: Uuid,
    dining: Uuid,
    tag_a: Uuid,
    tag_b: Uuid,
    whole_foods: Uuid,
    other: Uuid,
    account: Uuid,
}

async fn world() -> World {
    let db = fixture_db().await;
    let family = empty_family();
    let account = insert_account(&db, family, "Runner test").await;
    let groceries = create_category(&db, family, "Groceries").await;
    let dining = create_category(&db, family, "Dining").await;
    let tag_a = create_tag(&db, family, "Tag A").await;
    let tag_b = create_tag(&db, family, "Tag B").await;
    let whole_foods = create_transaction(&db, account, "Whole Foods Market").await;
    let other = create_transaction(&db, account, "Hardware store").await;
    World {
        db,
        family,
        groceries,
        dining,
        tag_a,
        tag_b,
        whole_foods,
        other,
        account,
    }
}

fn with_category(category: Uuid) -> RuleSpec {
    RuleSpec {
        category: Some(category),
        ..Default::default()
    }
}

async fn category_of(world: &World, transaction: Uuid) -> Option<Uuid> {
    transaction_category(&world.db, transaction).await
}

async fn run_single(
    world: &World,
    rule: Uuid,
    ignoring_locks: bool,
) -> Vec<feat_rules::model::RuleRun> {
    let mut runner = Runner::new(world.family, [rule], ExecutionType::Manual);
    if ignoring_locks {
        runner = runner.ignoring_attribute_locks();
    }
    runner.run(&world.db).await.expect("rule ran")
}

#[tokio::test]
async fn the_rule_higher_up_wins_when_two_rules_set_the_same_field() {
    let w = world().await;
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
}

#[tokio::test]
async fn reordering_changes_which_rule_wins() {
    let w = world().await;
    let top = create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    let bottom = create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;
    let order = vec![format!("rule:{}", bottom.id), format!("rule:{}", top.id)];
    feat_rules::layout::reorder(&w.db, w.family, &order)
        .await
        .expect("reordered");

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn rules_in_a_group_run_where_the_group_stands_in_the_list() {
    let w = world().await;
    let loose = create_rule(
        &w.db,
        w.family,
        "Loose",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    let grouped = create_rule(
        &w.db,
        w.family,
        "Grouped",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;
    let group = feat_rules::groups::create(&w.db, w.family, "Dining")
        .await
        .expect("group");
    let input = feat_rules::save::RuleInput {
        rule_group_id: Some(Some(group.id)),
        ..Default::default()
    };
    feat_rules::save::save_rule(
        &w.db,
        w.family,
        Some(grouped.id),
        &input,
        Default::default(),
    )
    .await
    .expect("moved");

    run_active_rules(&w.db, w.family).await;
    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));

    sqlx::query("UPDATE transactions SET category_id = NULL WHERE id = $1")
        .bind(w.whole_foods)
        .execute(&*w.db)
        .await
        .expect("cleared");
    let order = vec![format!("group:{}", group.id), format!("rule:{}", loose.id)];
    feat_rules::layout::reorder(&w.db, w.family, &order)
        .await
        .expect("reordered");

    run_active_rules(&w.db, w.family).await;
    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn a_rule_higher_up_claims_the_field_even_when_it_changes_nothing() {
    let w = world().await;
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(w.whole_foods)
        .bind(w.groceries)
        .execute(&*w.db)
        .await
        .expect("categorized");
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
}

#[tokio::test]
async fn rules_further_down_still_set_fields_the_rules_above_leave_alone() {
    let w = world().await;
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    let renaming = RuleSpec {
        name: Some("Whole Foods".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole", renaming).await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
    assert_eq!(entry_name(&w.db, w.whole_foods).await, "Whole Foods");
}

#[tokio::test]
async fn a_rule_above_whose_category_was_deleted_does_not_claim_the_field() {
    let w = world().await;
    let deleted = create_category(&w.db, w.family, "Deleted").await;
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(deleted),
    )
    .await;
    create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;
    sqlx::query("DELETE FROM categories WHERE id = $1")
        .bind(deleted)
        .execute(&*w.db)
        .await
        .expect("deleted");

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn a_rule_above_with_a_blank_name_does_not_claim_the_name() {
    let w = world().await;
    let top = RuleSpec {
        name: Some("Placeholder".into()),
        ..Default::default()
    };
    let top = create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    sqlx::query("UPDATE rule_actions SET value = '' WHERE rule_id = $1")
        .bind(top.id)
        .execute(&*w.db)
        .await
        .expect("blanked");
    let bottom = RuleSpec {
        name: Some("Whole Foods".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole", bottom).await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(entry_name(&w.db, w.whole_foods).await, "Whole Foods");
}

#[tokio::test]
async fn stop_processing_keeps_rules_further_down_away_from_matched_transactions() {
    let w = world().await;
    let top = RuleSpec {
        category: Some(w.groceries),
        stop_processing: true,
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "o", bottom).await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(entry_name(&w.db, w.whole_foods).await, "Whole Foods Market");
    assert_eq!(entry_name(&w.db, w.other).await, "Renamed");
}

#[tokio::test]
async fn tags_from_several_rules_add_up() {
    let w = world().await;
    let top = RuleSpec {
        tags: vec![w.tag_a],
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        tags: vec![w.tag_b],
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole Foods", bottom).await;

    run_active_rules(&w.db, w.family).await;

    let mut expected = vec![w.tag_a, w.tag_b];
    expected.sort();
    assert_eq!(tag_ids(&w.db, w.whole_foods).await, expected);
}

#[tokio::test]
async fn locked_fields_stay_unchanged_in_the_scheduled_run() {
    let w = world().await;
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1")
        .bind(w.whole_foods)
        .bind(w.dining)
        .execute(&*w.db)
        .await
        .expect("categorized");
    lock_transaction_attribute(&w.db, w.whole_foods, "category_id").await;
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn applying_a_single_rule_runs_the_active_rules_above_it_first() {
    let w = world().await;
    let top = create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    let bottom = create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;

    let runs = run_single(&w, bottom.id, false).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
    assert_eq!(
        runs.iter().map(|run| run.rule_id).collect::<Vec<_>>(),
        vec![top.id, bottom.id]
    );
}

#[tokio::test]
async fn applying_a_single_rule_does_not_run_the_rules_below_it() {
    let w = world().await;
    let top = create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Hardware",
        with_category(w.dining),
    )
    .await;

    run_single(&w, top.id, false).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
    assert_eq!(category_of(&w, w.other).await, None);
}

#[tokio::test]
async fn ignoring_locks_only_applies_to_the_applied_rule_not_the_rules_above() {
    let w = world().await;
    lock_entry_attribute(&w.db, w.whole_foods, "name").await;
    let top = RuleSpec {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;

    run_single(&w, bottom.id, true).await;

    assert_eq!(entry_name(&w.db, w.whole_foods).await, "Whole Foods Market");
    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn applying_a_single_rule_respects_stop_processing_above_it() {
    let w = world().await;
    let top = RuleSpec {
        category: Some(w.groceries),
        stop_processing: true,
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let renaming = RuleSpec {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    let bottom = create_rule(&w.db, w.family, "Bottom", "Whole Foods", renaming).await;

    run_single(&w, bottom.id, false).await;

    assert_eq!(entry_name(&w.db, w.whole_foods).await, "Whole Foods Market");
}

#[tokio::test]
async fn inactive_rules_above_do_not_claim_fields() {
    let w = world().await;
    let top = RuleSpec {
        category: Some(w.groceries),
        inactive: true,
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = create_rule(
        &w.db,
        w.family,
        "Bottom",
        "Whole Foods",
        with_category(w.dining),
    )
    .await;

    run_single(&w, bottom.id, false).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.dining));
}

#[tokio::test]
async fn the_effective_date_still_limits_which_transactions_a_rule_touches() {
    let w = world().await;
    let mut old = Tx::named("Whole Foods old");
    old.date = now().date() - chrono::Months::new(24);
    let (old, _) = create_tx(&w.db, w.account, old).await;
    let spec = RuleSpec {
        category: Some(w.groceries),
        effective_date: Some(now().date() - chrono::Months::new(12)),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", spec).await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(category_of(&w, w.whole_foods).await, Some(w.groceries));
    assert_eq!(category_of(&w, old).await, None);
}

#[tokio::test]
async fn records_a_rule_run_per_executed_rule_with_the_scheduled_type() {
    let w = world().await;
    let top = RuleSpec {
        category: Some(w.groceries),
        stop_processing: true,
        ..Default::default()
    };
    let top = create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        name: Some("Renamed".into()),
        ..Default::default()
    };
    let bottom = create_rule(&w.db, w.family, "Bottom", "o", bottom).await;

    let runs = run_active_rules(&w.db, w.family).await;

    assert_eq!(
        runs.iter().map(|run| run.rule_id).collect::<Vec<_>>(),
        vec![top.id, bottom.id]
    );
    assert!(runs.iter().all(|run| run.execution_type == "scheduled"));
    // The bottom rule no longer sees the transaction the top rule stopped.
    assert_eq!(runs.last().map(|run| run.transactions_queued), Some(1));
}

#[tokio::test]
async fn a_run_never_records_more_modified_than_it_matched() {
    let w = world().await;
    let spec = RuleSpec {
        name: Some("Renamed".into()),
        category: Some(w.groceries),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Two actions", "o", spec).await;

    let runs = run_active_rules(&w.db, w.family).await;

    let run = runs.first().expect("a run");
    assert!(run.transactions_modified <= run.transactions_queued);
}

#[tokio::test]
async fn a_rule_without_matches_records_a_successful_run() {
    let w = world().await;
    create_rule(
        &w.db,
        w.family,
        "Nothing",
        "no such name",
        with_category(w.groceries),
    )
    .await;

    let runs = run_active_rules(&w.db, w.family).await;

    let run = runs.first().expect("a run");
    assert_eq!(
        (
            run.status.as_str(),
            run.transactions_queued,
            run.transactions_modified
        ),
        ("success", 0, 0)
    );
}

#[tokio::test]
async fn raises_lock_busy_while_another_run_holds_the_family_lock() {
    let w = world().await;
    create_rule(
        &w.db,
        w.family,
        "Top",
        "Whole Foods",
        with_category(w.groceries),
    )
    .await;
    let mut holder = w.db.acquire().await.expect("a connection");
    let key = feat_rules::runner::advisory_lock_key(w.family);
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .expect("locked");

    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM rules WHERE family_id = $1")
        .bind(w.family)
        .fetch_all(&*w.db)
        .await
        .expect("ids");
    let result = Runner::new(w.family, ids, ExecutionType::Scheduled)
        .run(&w.db)
        .await;

    assert!(matches!(result, Err(RunError::LockBusy(_))));
    assert_eq!(category_of(&w, w.whole_foods).await, None);
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut *holder)
        .await
        .expect("unlocked");
}

#[tokio::test]
async fn the_rule_higher_up_wins_the_notes_field() {
    let w = world().await;
    let top = RuleSpec {
        notes: Some("Groceries run".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        append_notes: Some("Check receipt".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole Foods", bottom).await;

    run_active_rules(&w.db, w.family).await;

    assert_eq!(
        entry_notes(&w.db, w.whole_foods).await.as_deref(),
        Some("Groceries run")
    );
}

#[tokio::test]
async fn lines_from_several_appending_rules_add_up() {
    let w = world().await;
    let top = RuleSpec {
        append_notes: Some("Check receipt".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        append_notes: Some("Reimbursable".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole", bottom).await;

    run_active_rules(&w.db, w.family).await;
    run_active_rules(&w.db, w.family).await;

    assert_eq!(
        entry_notes(&w.db, w.whole_foods).await.as_deref(),
        Some("Check receipt\nReimbursable")
    );
}

#[tokio::test]
async fn an_appended_note_keeps_a_rule_further_down_from_replacing_the_notes() {
    let w = world().await;
    let top = RuleSpec {
        append_notes: Some("Check receipt".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Top", "Whole Foods", top).await;
    let bottom = RuleSpec {
        notes: Some("Groceries run".into()),
        ..Default::default()
    };
    create_rule(&w.db, w.family, "Bottom", "Whole Foods", bottom).await;

    run_active_rules(&w.db, w.family).await;
    run_active_rules(&w.db, w.family).await;

    assert_eq!(
        entry_notes(&w.db, w.whole_foods).await.as_deref(),
        Some("Check receipt")
    );
}
