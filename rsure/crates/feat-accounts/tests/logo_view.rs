//! Port of Sure's `test/views/accounts/logo_view_test.rb`: the logo partial's markup. Logos are
//! rendered from a stored URL only; nothing is fetched.

use feat_accounts::logo::logo;
use scraper::{Html, Selector};

fn select<'a>(doc: &'a Html, css: &str) -> Vec<scraper::ElementRef<'a>> {
    doc.select(&Selector::parse(css).unwrap()).collect()
}

#[test]
fn a_logo_sits_over_the_initials_and_removes_itself_when_it_fails_to_load() {
    let html = logo(
        "Depository Account",
        "#875BF7",
        "md",
        Some("https://example.com/logo.png"),
    )
    .0;
    let doc = Html::parse_fragment(&html);

    let wrappers = select(&doc, "span.relative");
    assert_eq!(wrappers.len(), 1, "{html}");
    let wrapper = wrappers[0];
    let initials: Vec<_> = wrapper
        .select(&Selector::parse("div").unwrap())
        .filter(|node| node.text().collect::<String>() == "D")
        .collect();
    assert_eq!(
        initials.len(),
        1,
        "the initials are the name's first character: {html}"
    );

    let images = select(
        &doc,
        "img[src='https://example.com/logo.png'][data-controller='image-fallback']\
         [data-action='error->image-fallback#remove'][data-image-fallback-retry-value='true']\
         [data-image-fallback-release-permanent-value='true']",
    );
    assert_eq!(images.len(), 1, "{html}");
    assert!(select(&doc, "img[onerror]").is_empty(), "{html}");
}

#[test]
fn an_account_without_a_logo_shows_only_the_initials() {
    let html = logo("Depository Account", "#875BF7", "md", None).0;
    let doc = Html::parse_fragment(&html);

    assert!(select(&doc, "img").is_empty(), "{html}");
    let initials: Vec<_> = select(&doc, "div")
        .into_iter()
        .filter(|node| node.text().collect::<String>() == "D")
        .collect();
    assert!(!initials.is_empty(), "{html}");
}
