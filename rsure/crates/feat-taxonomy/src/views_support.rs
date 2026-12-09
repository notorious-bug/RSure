//! Markup helpers the tags, categories and merchants views share: the `DS::Dialog` every dialog
//! wraps, and the `CustomConfirm` a deletion's `data-turbo-confirm` carries.

use ui::{
    ds::overlays::{Dialog, DialogHeader},
    html::Html,
};

/// `CustomConfirm.for_resource_deletion(name, high_severity:)` as the `data-turbo-confirm` JSON.
pub(crate) fn confirm_for_deletion(name: &str, high_severity: bool) -> String {
    serde_json::to_string(
        &ui::helpers::CustomConfirm::for_resource_deletion(name, high_severity).to_data_attribute(),
    )
    .unwrap_or_default()
}

/// `DS::Dialog` with a header and a body, and a subtitle when there is one.
pub(crate) fn dialog(title: &str, subtitle: Option<&str>, body: Html) -> Html {
    let mut header = DialogHeader::new().title(title);
    if let Some(subtitle) = subtitle {
        header = header.subtitle(subtitle);
    }
    Dialog::new().header(header).body(body).render()
}
