//! The account cards Sure's account pages draw: the balance card a list links to
//! (`accounts/_balance_card`) and the scheduled balance tooltip (`accounts/_scheduled_balance_tooltip`).

use ui::ds::controls::Tooltip;
use ui::html::{Html, class_names, escape, when};
use ui::i18n::t;
use ui::partials::color_avatar;

/// What the balance card shows: the account's avatar, name, type and balance, as one link.
pub struct BalanceCard<'a> {
    pub href: &'a str,
    pub name: &'a str,
    pub subtype_label: &'a str,
    /// The balance already formatted in its currency; it never wraps.
    pub balance: &'a str,
    /// The avatar colour (the account type's colour).
    pub color: &'a str,
    /// Keeps a long name and type on one line inside a narrow grid cell.
    pub truncate: bool,
    /// Shows keyboard focus on the link.
    pub focus_ring: bool,
}

/// Sure's `accounts/_balance_card`. A long name wraps beside the balance unless `truncate` is set.
pub fn balance_card(card: &BalanceCard<'_>) -> Html {
    let link = class_names([
        "bg-container-inset rounded-lg p-4 flex items-center justify-between gap-3 hover:bg-container-hover transition-colors",
        when(card.focus_ring, "focus-ring"),
    ]);
    let name_class = class_names([
        "font-medium text-primary text-sm",
        if card.truncate {
            "truncate"
        } else {
            "break-words"
        },
    ]);
    let subtype_class = class_names(["text-xs text-secondary", when(card.truncate, "truncate")]);
    let avatar = color_avatar(Some(card.name), card.color);
    Html(format!(
        "<a href=\"{href}\" class=\"{link}\">\
         <div class=\"flex items-center gap-3 min-w-0\">\
         {avatar}\
         <div class=\"min-w-0\">\
         <p class=\"{name_class}\">{name}</p>\
         <p class=\"{subtype_class}\">{subtype}</p>\
         </div>\
         </div>\
         <p class=\"font-medium text-primary whitespace-nowrap privacy-sensitive\">{balance}</p>\
         </a>",
        href = escape(card.href),
        name = escape(card.name),
        subtype = escape(card.subtype_label),
        balance = escape(card.balance),
        avatar = avatar.0,
    ))
}

/// The amounts the scheduled balance tooltip explains, each already formatted.
pub struct ScheduledBalance<'a> {
    pub current: &'a str,
    /// Signed: a leading `+` when money is coming in.
    pub scheduled: &'a str,
    pub projected: &'a str,
}

/// Sure's `accounts/_scheduled_balance_tooltip`: today's balance, the scheduled entries, and the
/// balance once they have posted, behind an info tooltip.
pub fn scheduled_balance_tooltip(figures: &ScheduledBalance<'_>) -> Html {
    let body = format!(
        "<div>{description}</div>\
         <div class=\"flex pt-3\">\
         <div class=\"opacity-70\">{current_label}</div>\
         <div class=\"ml-auto privacy-sensitive\">{current}</div>\
         </div>\
         <div class=\"flex\">\
         <div class=\"opacity-70\">{scheduled_label}</div>\
         <div class=\"ml-auto privacy-sensitive\">{scheduled}</div>\
         </div>\
         <hr class=\"my-2 border-inverse\">\
         <div class=\"flex\">\
         <div class=\"font-bold opacity-70\">{projected_label}</div>\
         <div class=\"font-bold ml-auto privacy-sensitive\">{projected}</div>\
         </div>",
        description = escape(&t("accounts.scheduled_balance_tooltip.description")),
        current_label = escape(&t("accounts.scheduled_balance_tooltip.current")),
        current = escape(figures.current),
        scheduled_label = escape(&t("accounts.scheduled_balance_tooltip.scheduled")),
        scheduled = escape(figures.scheduled),
        projected_label = escape(&t("accounts.scheduled_balance_tooltip.projected")),
        projected = escape(figures.projected),
    );
    Tooltip::new()
        .placement("right")
        .offset(10)
        .cross_axis(50)
        .content(Html(body))
        .render()
}
