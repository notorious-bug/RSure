use analytics::category::{Category, CategoryKind, UNCATEGORIZED_FILTER_VALUE};
use chrono::NaiveDate;
use feat_reports::calculations::{CategorySelection, Granularity, bucket_periods};
use kernel::period::Period;
use uuid::Uuid;

fn category(id: u128, parent: Option<u128>) -> Category {
    let mut category = Category::uncategorized();
    category.id = Some(Uuid::from_u128(id));
    category.kind = CategoryKind::Persisted;
    category.name = id.to_string();
    category.parent_id = parent.map(Uuid::from_u128);
    category
}

#[test]
fn blank_selection_is_inactive() {
    assert!(!CategorySelection::new(&[], &[]).active());
}

#[test]
fn parent_checks_children_and_deduplicates_group() {
    let categories = [category(1, None), category(2, Some(1))];
    let ids = categories
        .iter()
        .map(|c| c.id.unwrap().to_string())
        .collect::<Vec<_>>();
    let selection = CategorySelection::new(&categories, &ids);
    assert!(selection.checked(&categories[1]));
    assert_eq!(selection.groups(), &ids[..1]);
}

#[test]
fn child_alone_and_uncategorized_remain_selected() {
    let categories = [category(1, None), category(2, Some(1))];
    let selection = CategorySelection::new(
        &categories,
        &[
            categories[1].id.unwrap().to_string(),
            UNCATEGORIZED_FILTER_VALUE.into(),
            "foreign".into(),
        ],
    );
    assert_eq!(selection.groups().len(), 2);
    assert!(selection.checked(&categories[1]));
    assert!(!selection.checked(&categories[0]));
}

#[test]
fn buckets_clamp_custom_ranges_and_years() {
    let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let period = Period::custom(date(2026, 1, 15), date(2026, 3, 10)).unwrap();
    let buckets = bucket_periods(&period, Granularity::Month);
    assert_eq!(buckets.len(), 3);
    assert_eq!(buckets[0].1.start_date(), date(2026, 1, 15));
    assert_eq!(buckets[2].1.end_date(), date(2026, 3, 10));
    assert_eq!(bucket_periods(&period, Granularity::Year).len(), 1);
}

#[test]
fn single_id_and_duplicate_values_are_preserved_once() {
    let categories = [category(1, None)];
    let id = categories[0].id.unwrap().to_string();
    let selection = CategorySelection::new(&categories, &[id.clone(), id.clone()]);
    assert!(selection.active());
    assert_eq!(selection.values(), &[id]);
}

#[test]
fn parent_checks_unselected_child() {
    let categories = [category(1, None), category(2, Some(1))];
    let selection = CategorySelection::new(&categories, &[categories[0].id.unwrap().to_string()]);
    assert!(selection.checked(&categories[1]));
    assert_eq!(selection.groups().len(), 1);
}

#[test]
fn foreign_and_blank_values_are_ignored() {
    let categories = [category(1, None)];
    let foreign_id = Uuid::from_u128(2).to_string();
    let selection = CategorySelection::new(&categories, &[foreign_id, String::new()]);
    assert!(!selection.active());
    assert!(selection.groups().is_empty());
}

#[test]
fn uncategorized_is_a_distinct_group() {
    let selection = CategorySelection::new(&[], &[UNCATEGORIZED_FILTER_VALUE.into()]);
    assert!(selection.checked(&Category::uncategorized()));
    assert_eq!(
        selection.groups(),
        &[UNCATEGORIZED_FILTER_VALUE.to_string()]
    );
}
