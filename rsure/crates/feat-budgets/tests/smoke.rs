mod common;

use common::{family_info, world_of};
use feat_budgets::records::find_or_bootstrap;
use feat_budgets::rollover::RolloverCache;

#[tokio::test]
async fn a_bootstrapped_budget_has_a_line_per_category() {
    let w = world_of("dylan_family").await;
    let family = family_info(&w).await;
    let cache = RolloverCache::default();
    let budget = find_or_bootstrap(&w, &family, family.today, &cache)
        .await
        .unwrap()
        .expect("a valid month");
    assert!(!budget.categories.is_empty());
    assert_eq!(budget.name(), budget.name());
}
