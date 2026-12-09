//! Sure's `accounts/_logo`: the account's initials in its colour, with the logo over them when the
//! account has one. A logo the browser cannot show removes itself to reveal the initials.
//! Fetching and uploading logos belong to the logo workstream; this renders what is stored.

use ui::ds::simple::FilledIcon;
use ui::html::{Html, escape};

/// `size` is `sm`, `md`, `lg` or `full`, as Sure's `_logo` takes it.
pub fn logo(name: &str, color: &str, size: &str, url: Option<&str>) -> Html {
    let initials = || {
        FilledIcon::new()
            .variant("text")
            .text(name)
            .hex_color(color)
            .size(size_key(size))
            .rounded()
    };
    let Some(url) = url.filter(|url| !url.is_empty()) else {
        return Html(format!(
            "<div class=\"relative shrink-0\">{}</div>",
            initials().render().0
        ));
    };
    // The logo's wrapper keeps the sizing; the initials sit under the image.
    Html(format!(
        "<div class=\"relative shrink-0\">\
         <span class=\"relative block shrink-0 {box_size}\">{under}\
         <img class=\"absolute inset-0 w-full h-full rounded-full object-contain bg-container\" \
              alt=\"\" loading=\"lazy\" src=\"{src}\" \
              data-controller=\"image-fallback\" data-action=\"error->image-fallback#remove\" \
              data-image-fallback-retry-value=\"true\" data-image-fallback-release-permanent-value=\"true\">\
         </span></div>",
        box_size = box_size(size),
        under = initials()
            .class_name("absolute inset-0 w-full! h-full!")
            .render()
            .0,
        src = escape(url),
    ))
}

fn size_key(size: &str) -> &str {
    match size {
        "sm" | "lg" => size,
        _ => "md",
    }
}

fn box_size(size: &str) -> &'static str {
    match size {
        "sm" => "w-6 h-6",
        "lg" => "w-10 h-10",
        "full" => "w-full h-full",
        _ => "w-9 h-9",
    }
}
