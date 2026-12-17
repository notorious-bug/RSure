//! Sure's `BudgetsHelper`: which lines the budget page shows under "over budget" and "on track".
//! (`budget_owner_query` is not ported: there is one household budget and no `owner` param.)

use crate::budget::Budget;
use crate::budget_category::{Bc, Group};

/// `budget_has_over_budget?`.
pub fn budget_has_over_budget(budget: &Budget) -> bool {
    budget.initialized()
        && (budget.category_views().any(|bc| bc.any_over_budget())
            || budget.uncategorized_view().any_over_budget())
}

/// `budget_categories_view_state`.
pub struct ViewState<'a> {
    pub uncategorized_budget_category: Bc<'a>,
    pub visible_expenses_empty: bool,
    pub over_budget_groups: Vec<Group<'a>>,
    pub show_over_budget_uncategorized: bool,
    pub over_budget_count: usize,
    pub on_track_groups: Vec<Group<'a>>,
    pub show_on_track_uncategorized: bool,
    pub on_track_count: usize,
}

fn filtered_groups_for<'a>(groups: &[Group<'a>], keep: impl Fn(&Bc<'a>) -> bool) -> Vec<Group<'a>> {
    groups
        .iter()
        .filter_map(|group| {
            let visible: Vec<Bc<'a>> = group
                .budget_subcategories
                .iter()
                .filter(|bc| keep(bc))
                .copied()
                .collect();
            (keep(&group.budget_category) || !visible.is_empty())
                .then(|| Group::new(group.budget_category, visible))
        })
        .collect()
}

fn visible_count_for(groups: &[Group<'_>], keep: impl Fn(&Bc<'_>) -> bool) -> usize {
    groups
        .iter()
        .map(|group| usize::from(keep(&group.budget_category)) + group.budget_subcategories.len())
        .sum()
}

pub fn budget_categories_view_state(budget: &Budget) -> ViewState<'_> {
    let uncategorized = budget.uncategorized_view();
    let lines: Vec<Bc<'_>> = budget.category_views().collect();
    let all_groups = Group::for_categories(&lines);
    let initialized = budget.initialized();

    let over_budget_groups = if initialized {
        filtered_groups_for(&all_groups, |bc| bc.any_over_budget())
    } else {
        Vec::new()
    };
    let show_over_budget_uncategorized = initialized && uncategorized.any_over_budget();
    let mut over_budget_count = visible_count_for(&over_budget_groups, |bc| bc.any_over_budget());
    if show_over_budget_uncategorized {
        over_budget_count += 1;
    }

    let on_track_groups = if initialized {
        filtered_groups_for(&all_groups, |bc| bc.visible_on_track())
    } else {
        Group::for_categories(&lines)
    };
    let show_on_track_uncategorized =
        !all_groups.is_empty() && (!initialized || uncategorized.on_track());
    let mut on_track_count = visible_count_for(&on_track_groups, |bc| {
        if initialized {
            bc.visible_on_track()
        } else {
            true
        }
    });
    if show_on_track_uncategorized {
        on_track_count += 1;
    }

    ViewState {
        uncategorized_budget_category: uncategorized,
        visible_expenses_empty: on_track_count == 0,
        over_budget_groups,
        show_over_budget_uncategorized,
        over_budget_count,
        on_track_groups,
        show_on_track_uncategorized,
        on_track_count,
    }
}
