//! Sure's `test/views/accounts/balance_card_view_test.rb`: the account card a list links to, drawn
//! with its defaults and with the options that fit it to a narrow cell.

use feat_accounts::{BalanceCard, balance_card};

fn card(truncate: bool, focus_ring: bool) -> String {
    balance_card(&BalanceCard {
        href: "/accounts/1",
        name: "Brokerage",
        subtype_label: "Brokerage",
        balance: "$10,000.00",
        color: "#1570EF",
        truncate,
        focus_ring,
    })
    .0
}

// The fixture holds 10000 USD, so a card that drops the amount or its currency, or shows zero,
// fails the text match.
#[test]
fn the_defaults_draw_the_plain_card() {
    let html = card(false, false);

    assert!(
        html.starts_with(
            "<a href=\"/accounts/1\" class=\"bg-container-inset rounded-lg p-4 flex items-center justify-between gap-3 hover:bg-container-hover transition-colors\">"
        ),
        "{html}"
    );
    assert!(
        html.contains("<div class=\"flex items-center gap-3 min-w-0\">"),
        "{html}"
    );
    assert!(html.contains("<div class=\"min-w-0\"><p class=\"font-medium text-primary text-sm break-words\">Brokerage</p><p class=\"text-xs text-secondary\">Brokerage</p></div>"), "{html}");
    assert!(
        html.ends_with(
            "<p class=\"font-medium text-primary whitespace-nowrap privacy-sensitive\">$10,000.00</p></a>"
        ),
        "{html}"
    );
}

#[test]
fn truncate_and_focus_ring_fit_the_card_to_a_narrow_cell_and_show_keyboard_focus() {
    let html = card(true, true);

    assert!(
        html.starts_with("<a href=\"/accounts/1\" class=\"bg-container-inset rounded-lg p-4 flex items-center justify-between gap-3 hover:bg-container-hover transition-colors focus-ring\">"),
        "{html}"
    );
    assert_eq!(
        html.matches("class=\"font-medium text-primary text-sm truncate\"")
            .count(),
        1,
        "{html}"
    );
    assert_eq!(
        html.matches("class=\"text-xs text-secondary truncate\"")
            .count(),
        1,
        "{html}"
    );
    assert!(
        html.ends_with(
            "<p class=\"font-medium text-primary whitespace-nowrap privacy-sensitive\">$10,000.00</p></a>"
        ),
        "{html}"
    );
}
