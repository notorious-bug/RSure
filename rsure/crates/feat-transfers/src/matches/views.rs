//! The match dialog (`transfer_matches/new` and `_matching_fields`), built on the design system's
//! Dialog and Select, as Sure's ERB builds it with `DS::Dialog` and `DS::Select`.

use kernel::money::Money;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::ds::select::{Select, SelectItem, SelectObject};
use ui::helpers::format_money;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::icon;

use super::http::csrf_field;
use super::transfer_match::{AccountRow, EntryRow};

/// `entry_name_detailed`: date, amount, account and name joined with bullets.
pub(super) fn entry_name_detailed(entry: &EntryRow) -> String {
    let currency = entry.currency.as_deref().unwrap_or("USD");
    let amount = format_money(Some(&Money::new(entry.amount, currency))).unwrap_or_default();
    [
        entry.date.map(|date| date.to_string()).unwrap_or_default(),
        amount,
        entry.account_name.clone().unwrap_or_default(),
        entry.name.clone().unwrap_or_default(),
    ]
    .join(" • ")
}

/// The whole dialog for `entry`: `DS::Dialog` with its header and the match form.
pub(super) fn new_dialog(
    entry: &EntryRow,
    candidates: &[EntryRow],
    accounts: &[AccountRow],
) -> Html {
    let header = DialogHeader::new()
        .title(&t("transfer_matches.new.header.title"))
        .subtitle(&t("transfer_matches.new.header.subtitle"));
    Dialog::new()
        .header(header)
        .body(form(entry, candidates, accounts))
        .render()
}

/// `styled_form_with` the match fields: the two sides, the arrow between them and the submit.
fn form(entry: &EntryRow, candidates: &[EntryRow], accounts: &[AccountRow]) -> Html {
    let positive = entry.amount.is_sign_positive() && !entry.amount.is_zero();
    let from_heading = if positive {
        t_with(
            "transfer_matches.new.from_account_named",
            &[("name", &entry.account_name.clone().unwrap_or_default())],
        )
    } else {
        t("transfer_matches.new.from_account")
    };
    let to_heading = if positive {
        t("transfer_matches.new.to_account")
    } else {
        t_with(
            "transfer_matches.new.to_account_named",
            &[("name", &entry.account_name.clone().unwrap_or_default())],
        )
    };
    let own_select = |label: String| {
        Select::new(
            Some("transfer_match"),
            "entry_id",
            vec![SelectItem::new(entry.entry_id, &entry_name_detailed(entry))],
        )
        .selected(entry.entry_id)
        .variant("logo")
        .disabled()
        .label(&label)
        .render()
    };
    let matching = matching_fields(candidates, accounts);
    let (from_body, to_body) = if positive {
        (
            own_select(t("transfer_matches.new.outflow_transaction")),
            matching,
        )
    } else {
        (
            matching,
            own_select(t("transfer_matches.new.inflow_transaction")),
        )
    };
    let action = format!("/transactions/{}/transfer_match", entry.entry_id);
    let token = csrf_field();
    Html(format!(
        "<form action=\"{action}\" method=\"post\" class=\"space-y-8\" data-turbo-frame=\"_top\">\
         {token}\
         <section class=\"space-y-4\"><div class=\"space-y-2\">\
         <h2 class=\"text-sm font-medium text-secondary\">{from_heading}</h2>\
         {from_body}\
         </div></section>\
         <div class=\"flex justify-center py-2\">{arrow}</div>\
         <section class=\"space-y-4\"><div class=\"space-y-2\">\
         <h2 class=\"text-sm font-medium text-secondary\">{to_heading}</h2>\
         {to_body}\
         </div></section>\
         <input type=\"submit\" name=\"commit\" value=\"{submit}\" data-disable-with=\"{submit}\">\
         </form>",
        from_heading = escape(&from_heading),
        to_heading = escape(&to_heading),
        from_body = from_body.0,
        to_body = to_body.0,
        arrow = icon("arrow-down").0,
        submit = escape(&t("transfer_matches.new.create_transfer_match")),
    ))
}

/// `transfer_matches/_matching_fields`: the candidate picker with its method switch, or the bare
/// target-account picker when there is no candidate.
fn matching_fields(candidates: &[EntryRow], accounts: &[AccountRow]) -> Html {
    let account_items: Vec<SelectItem> = accounts
        .iter()
        .map(|account| {
            SelectItem::new(account.id, &account.name.clone().unwrap_or_default())
                .with_object(SelectObject::default())
        })
        .collect();
    let first_account = account_items
        .first()
        .map(|item| item.value.clone().unwrap_or_default());
    let target_select = |selected: Option<String>| {
        let mut select = Select::new(
            Some("transfer_match"),
            "target_account_id",
            account_items.clone(),
        )
        .variant("logo")
        .searchable()
        .label(&t("transfer_matches.matching_fields.target_account"));
        if let Some(selected) = selected {
            select = select.selected(selected);
        }
        select.render()
    };

    if candidates.is_empty() {
        return Html(format!(
            "<p class=\"text-sm text-secondary\">{none}</p>\
             <input type=\"hidden\" name=\"transfer_match[method]\" value=\"new\" autocomplete=\"off\">{target}",
            none = escape(&t(
                "transfer_matches.matching_fields.no_matching_transactions"
            )),
            target = target_select(first_account).0,
        ));
    }

    let candidate_items: Vec<SelectItem> = candidates
        .iter()
        .map(|candidate| SelectItem::new(candidate.entry_id, &entry_name_detailed(candidate)))
        .collect();
    let existing = Select::new(Some("transfer_match"), "matched_entry_id", candidate_items)
        .selected(candidates[0].entry_id)
        .variant("logo")
        .label(&t("transfer_matches.matching_fields.matching_transaction"))
        .render();
    Html(format!(
        "<div data-controller=\"transfer-match\" class=\"space-y-2\">\
         <p class=\"text-sm text-secondary\">{select_method}</p>\
         <label for=\"transfer_match_method\">{matching_method}</label>\
         <select name=\"transfer_match[method]\" id=\"transfer_match_method\" data-action=\"change->transfer-match#update\">\
         <option selected=\"selected\" value=\"existing\">{match_existing}</option>\
         <option value=\"new\">{create_new}</option>\
         </select>\
         <div data-transfer-match-target=\"existingSelect\">{existing}</div>\
         <div data-transfer-match-target=\"newSelect\" class=\"hidden\">{target}</div>\
         </div>",
        select_method = escape(&t("transfer_matches.matching_fields.select_method")),
        matching_method = escape(&t("transfer_matches.matching_fields.matching_method")),
        match_existing = escape(&t(
            "transfer_matches.matching_fields.match_existing_recommended"
        )),
        create_new = escape(&t(
            "transfer_matches.matching_fields.create_new_transaction"
        )),
        existing = existing.0,
        target = target_select(first_account).0,
    ))
}
