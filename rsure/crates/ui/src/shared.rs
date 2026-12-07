//! Partials from Sure's `app/views/shared/` that the design-system components render.

use crate::html::{Attrs, Html, content_tag};

/// `render "shared/ruler", classes: ...`: a horizontal rule; `mx-3 lg:mx-4` unless given classes.
pub fn ruler(classes: Option<&str>) -> Html {
    let class = format!("border-divider {}", classes.unwrap_or("mx-3 lg:mx-4"));
    Html(
        content_tag("hr", &Attrs::new().set("class", class), &Html::default())
            .0
            .replace("></hr>", ">"),
    )
}
