//! Category and tag badges: Sure's `categories/_badge`, `_badge_mobile`, `_color_avatar`,
//! `tags/_badge`, `tags/_initial`, `tags/_summary` and `tags/_summary_tooltip`.

use std::{collections::HashMap, sync::LazyLock};

use kernel::{
    localize::SUPPORTED_LOCALES,
    models::{Category, Tag},
};
use ui::{
    ds::{controls::Tooltip, pill::Pill},
    html::{Attrs, Html, class_names, content_tag, escape},
    i18n::{t, t_or, t_with},
    icons::Icon,
};
use uuid::Uuid;

/// Sure's `Category::UNCATEGORIZED_COLOR`.
const UNCATEGORIZED_COLOR: &str = "#737373";
/// Sure's `Category::UNCATEGORIZED_NAME_KEY`.
const UNCATEGORIZED_NAME_KEY: &str = "models.category.uncategorized";
/// Translation keys of the names Sure stores translated (`Category::localized_default_name_for`).
const DEFAULT_NAME_KEYS: [&str; 24] = [
    "models.category.defaults.income",
    "models.category.defaults.food_and_drink",
    "models.category.defaults.groceries",
    "models.category.defaults.shopping",
    "models.category.defaults.transportation",
    "models.category.defaults.travel",
    "models.category.defaults.entertainment",
    "models.category.defaults.healthcare",
    "models.category.defaults.personal_care",
    "models.category.defaults.home_improvement",
    "models.category.defaults.mortgage_rent",
    "models.category.defaults.utilities",
    "models.category.defaults.subscriptions",
    "models.category.defaults.insurance",
    "models.category.defaults.sports_and_fitness",
    "models.category.defaults.gifts_and_donations",
    "models.category.defaults.taxes",
    "models.category.defaults.loan_payments",
    "models.category.defaults.services",
    "models.category.defaults.fees",
    "models.category.defaults.savings_and_investments",
    UNCATEGORIZED_NAME_KEY,
    "models.category.other_investments",
    "models.category.investment_contributions",
];

/// The size of every pill in the taxonomy badges (`size: :md`).
const PILL_SIZE: &str = "md";

/// Which summary a transaction row renders (`variant:` in `tags/_summary`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryVariant {
    Desktop,
    Mobile,
}

impl SummaryVariant {
    fn as_str(self) -> &'static str {
        match self {
            SummaryVariant::Desktop => "desktop",
            SummaryVariant::Mobile => "mobile",
        }
    }
}

/// `Category.uncategorized`: the synthetic category shown when a transaction has none. It is not
/// persisted, so its id and family are nil.
pub fn uncategorized() -> Category {
    let epoch = chrono::DateTime::UNIX_EPOCH.naive_utc();
    Category {
        id: Uuid::nil(),
        classification_unused: String::new(),
        color: UNCATEGORIZED_COLOR.into(),
        created_at: epoch,
        family_id: Uuid::nil(),
        last_used_at: None,
        lucide_icon: "circle-dashed".into(),
        name: t(UNCATEGORIZED_NAME_KEY),
        parent_id: None,
        updated_at: epoch,
    }
}

/// Each translated default name (in any supported locale) mapped to its translation key. Built once,
/// as Sure memoizes `default_category_translation_keys_by_name`; the first key wins on a clash.
static KEYS_BY_STORED_NAME: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    kernel::i18n::ensure_loaded();
    let mut keys = HashMap::new();
    for locale in SUPPORTED_LOCALES {
        for key in DEFAULT_NAME_KEYS {
            if kernel::i18n::has_key(locale, key) {
                let translated = kernel::i18n::t_in(locale, key);
                if !translated.is_empty() {
                    keys.entry(translated).or_insert(key);
                }
            }
        }
    }
    keys
});

/// `Category#display_name`: a default category whose stored name is a translation in any supported
/// locale is shown in the current locale; every other name is shown as stored.
pub fn display_name(category: &Category) -> String {
    match KEYS_BY_STORED_NAME.get(&category.name) {
        Some(key) => t_or(key, &category.name),
        None => category.name.clone(),
    }
}

/// `categories/_badge`: the category's display name in a truncating pill tinted with its color.
pub fn category_badge(category: &Category) -> Html {
    let name = display_name(category);
    let mut pill = Pill::new()
        .label(&name)
        .custom_color(&category.color)
        .icon_size("sm")
        .marker(false)
        .size(PILL_SIZE)
        .truncate()
        .label_testid("category-name")
        .title(&name);
    if !category.lucide_icon.is_empty() {
        pill = pill.icon(&category.lucide_icon);
    }
    content_tag("div", &Attrs::new().set("class", "min-w-0"), &pill.render())
}

/// `categories/_badge_mobile`: the icon alone, in a round tinted chip shown below `lg`.
pub fn category_badge_mobile(category: &Category) -> Html {
    let icon = if category.lucide_icon.is_empty() {
        Html::default()
    } else {
        Icon::new(&category.lucide_icon)
            .size("sm")
            .color("current")
            .render()
    };
    let chip = content_tag(
        "span",
        &Attrs::new()
            .set(
                "class",
                "flex lg:hidden items-center gap-1 text-sm font-medium rounded-full px-1.5 py-1 border truncate focus-visible:outline-none focus-visible:ring-0 w-8 h-8 justify-center",
            )
            .set("style", tinted_style(&category.color)),
        &icon,
    );
    content_tag("div", &Attrs::new(), &chip)
}

/// `categories/_color_avatar`: the large icon that `color-icon-picker` tints.
pub fn category_color_avatar(category: &Category) -> Html {
    let icon = Icon::new(&category.lucide_icon)
        .size("2xl")
        .color("current")
        .render();
    let attrs = Attrs::new()
        .set("data-color-icon-picker-target", "avatar")
        .set(
            "class",
            "w-14 h-14 flex items-center justify-center rounded-full",
        )
        .set(
            "style",
            format!(
                "--avatar-color: {}; background-color: color-mix(in oklab, var(--avatar-color) 10%, transparent); color: var(--avatar-color)",
                category.color
            ),
        );
    content_tag("span", &attrs, &icon)
}

/// `tags/_badge`: a tag as a tinted pill with a dot.
pub fn tag_badge(tag: &Tag) -> Html {
    let dot = content_tag(
        "span",
        &Attrs::new()
            .set("class", "size-1.5 rounded-full")
            .set("style", format!("background-color: {};", tag.color)),
        &Html::default(),
    );
    let attrs = Attrs::new()
        .set(
            "class",
            "border text-sm font-medium px-3 py-1 rounded-full inline-flex items-center gap-2",
        )
        .set("style", tinted_style(&tag.color));
    content_tag(
        "span",
        &attrs,
        &Html(format!("{dot}{}", escape(&tag_name(tag)))),
    )
}

/// `tags/_initial`: the tag's first letter on a soft round badge, so overlapping badges stay legible.
pub fn tag_initial(tag: &Tag) -> Html {
    let initial: String = tag_name(tag).chars().take(1).collect();
    let attrs = Attrs::new()
        .set(
            "class",
            "inline-flex items-center justify-center size-5 shrink-0 rounded-full text-xs font-semibold leading-none uppercase",
        )
        .set(
            "style",
            format!(
                "background-color: color-mix(in oklab, {} 20%, var(--color-container)); color: {};",
                tag.color, tag.color
            ),
        )
        .flag("data-tag-initial", true)
        .set("aria-hidden", "true");
    content_tag("span", &attrs, &Html::text(initial))
}

/// `tags/_summary`: a transaction's tags as pills, or as a summary when they do not fit (the
/// `tag-fit` controller chooses). With no tags, an add affordance shows on the editable desktop row.
pub fn tag_summary(
    tags: &[Tag],
    transaction_id: Uuid,
    variant: SummaryVariant,
    editable: bool,
) -> Html {
    let sorted = sorted_by_name(tags);
    let id = format!(
        "tag_summary_{}_transaction_{transaction_id}",
        variant.as_str()
    );
    let attrs = Attrs::new()
        .set("id", id)
        .set("class", "inline-flex min-w-0 max-w-full")
        .flag("data-tag-empty", sorted.is_empty());

    let inner = match sorted.as_slice() {
        [] if editable && variant == SummaryVariant::Desktop => add_affordance(),
        [] => Html::default(),
        [single] => tag_summary_tooltip(std::slice::from_ref(single), editable),
        many => fitted_summary(many, editable),
    };
    content_tag("span", &attrs, &inner)
}

/// `tags/_summary_tooltip`: one tag as a truncating pill, several as a neutral pill of letter
/// badges (the first two, plus "+N" beyond three). Hovering lists the full names.
pub fn tag_summary_tooltip(tags: &[Tag], editable: bool) -> Html {
    let trigger_attrs = {
        let attrs = Attrs::new().set(
            "class",
            class_names([
                "inline-flex min-w-0",
                if editable {
                    ""
                } else {
                    "rounded-full focus-ring"
                },
            ]),
        );
        if editable {
            attrs
        } else {
            attrs.set("tabindex", "0")
        }
    };
    let trigger_inner = match tags {
        [single] => Pill::new()
            .label(&tag_name(single))
            .custom_color(&single.color)
            .marker(false)
            .size(PILL_SIZE)
            .truncate()
            .title("")
            .render(),
        _ => letter_badges(tags),
    };
    let trigger = content_tag("span", &trigger_attrs, &trigger_inner);

    let items: String = tags
        .iter()
        .map(|tag| {
            content_tag(
                "li",
                &Attrs::new().set("class", "flex max-w-full min-w-0"),
                &pill_truncated(tag),
            )
            .0
        })
        .collect();
    let list = content_tag(
        "ul",
        &Attrs::new()
            .set("class", "flex flex-col items-start gap-1 py-0.5")
            .flag("data-tag-summary-tooltip", true),
        &Html(items),
    );

    Tooltip::new()
        .placement("top")
        .variant("surface")
        .html_class("min-w-0 max-w-full")
        .trigger(trigger)
        .content(list)
        .render()
}

/// The desktop row with several tags: the full pills (hidden until they fit) and the compact
/// tooltip summary (shown when they do not).
fn fitted_summary(tags: &[Tag], editable: bool) -> Html {
    let wrapper_class = class_names([
        "inline-flex items-center gap-1",
        if editable {
            ""
        } else {
            "rounded-full focus-ring"
        },
    ]);
    let pills: String = tags.iter().map(pill).collect();
    let full = content_tag(
        "span",
        &Attrs::new()
            .set("data-tag-fit-target", "full")
            .flag("hidden", true),
        &content_tag(
            "span",
            &Attrs::new().set("class", wrapper_class),
            &Html(pills),
        ),
    );
    let compact = content_tag(
        "span",
        &Attrs::new()
            .set("class", "inline-flex min-w-0 max-w-full")
            .set("data-tag-fit-target", "compact"),
        &tag_summary_tooltip(tags, editable),
    );
    content_tag(
        "span",
        &Attrs::new()
            .set("class", "inline-flex min-w-0 max-w-full")
            .set("data-controller", "tag-fit"),
        &Html(format!("{full}{compact}")),
    )
}

/// The letter-badge pill: the first two tags beyond three, with a "+N" count and the full names
/// for screen readers.
fn letter_badges(tags: &[Tag]) -> Html {
    let shown = if tags.len() > 3 { &tags[..2] } else { tags };
    let more = tags.len() > shown.len();
    let initials: String = shown
        .iter()
        .map(|tag| {
            content_tag(
                "span",
                &Attrs::new().set(
                    "class",
                    "inline-flex rounded-full ring-2 ring-container-inset",
                ),
                &tag_initial(tag),
            )
            .0
        })
        .collect();
    let stack = content_tag(
        "span",
        &Attrs::new().set("class", "inline-flex items-center -space-x-1"),
        &Html(initials),
    );
    let overflow = if more {
        content_tag(
            "span",
            &Attrs::new()
                .set("class", "text-xs font-medium text-secondary")
                .set("aria-hidden", "true"),
            &Html::text(format!("+{}", tags.len() - shown.len())),
        )
        .0
    } else {
        String::new()
    };
    let names = tags.iter().map(tag_name).collect::<Vec<_>>().join(", ");
    let screen_reader = content_tag(
        "span",
        &Attrs::new().set("class", "sr-only"),
        &Html::text(t_with("tags.summary.title", &[("names", &names)])),
    );
    let class = class_names([
        "inline-flex shrink-0 items-center gap-1 rounded-full border border-secondary bg-container-inset p-0.5 text-sm leading-none",
        if more { "pr-2" } else { "" },
    ]);
    content_tag(
        "span",
        &Attrs::new().set("class", class),
        &Html(format!("{stack}{overflow}{screen_reader}")),
    )
}

/// The add affordance of an empty desktop row: a tag icon that shows on hover, with a tooltip.
fn add_affordance() -> Html {
    let add = t("tags.summary.add");
    let icon = Icon::new("tag").size("sm").color("current").render();
    let label = content_tag(
        "span",
        &Attrs::new().set("class", "sr-only"),
        &Html::text(&add),
    );
    let trigger = content_tag(
        "span",
        &Attrs::new().set(
            "class",
            "invisible group-hover:visible in-focus-visible:visible inline-flex items-center justify-center w-7 h-7 rounded-full text-secondary hover:bg-container-inset-hover",
        ),
        &Html(format!("{icon}{label}")),
    );
    Tooltip::new().text(&add).trigger(trigger).render()
}

/// A tag as a full pill, which keeps its whole name.
fn pill(tag: &Tag) -> String {
    Pill::new()
        .label(&tag_name(tag))
        .custom_color(&tag.color)
        .marker(false)
        .size(PILL_SIZE)
        .title("")
        .render()
        .0
}

/// A tag as a pill that ellipsizes inside a tight list.
fn pill_truncated(tag: &Tag) -> Html {
    Pill::new()
        .label(&tag_name(tag))
        .custom_color(&tag.color)
        .marker(false)
        .size(PILL_SIZE)
        .truncate()
        .title("")
        .render()
}

fn tinted_style(color: &str) -> String {
    format!(
        "background-color: color-mix(in oklab, {color} 10%, transparent); border-color: color-mix(in oklab, {color} 10%, transparent); color: {color};"
    )
}

fn tag_name(tag: &Tag) -> String {
    tag.name.clone().unwrap_or_default()
}

fn sorted_by_name(tags: &[Tag]) -> Vec<Tag> {
    let mut sorted = tags.to_vec();
    sorted.sort_by_key(|tag| (tag_name(tag).to_lowercase(), tag.id));
    sorted
}
