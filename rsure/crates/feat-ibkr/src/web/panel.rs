//! `settings/providers/_ibkr_panel`: the IBKR setup steps, the Flex query details, one disclosure per
//! connection with its sync, delete and rename-or-update form, and the form that adds a connection.

use askama::Template;
use kernel::db::Db;
use ui::ds::alert::Alert;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::forms::{Field, FormBuilder};
use ui::html::{Attrs, Html, escape};
use uuid::Uuid;

use super::{PANEL_ID, Tx, queries};
use crate::models::IbkrItem;
use crate::models::item;

/// What the panel shows beside the connections: an error from the request that rendered it, and the
/// name the add-connection form keeps when the request failed.
#[derive(Debug, Default, Clone)]
pub struct PanelOptions {
    pub error: Option<String>,
    pub new_item_name: Option<String>,
}

#[derive(Template)]
#[template(path = "settings/providers/ibkr_panel.html")]
struct PanelTemplate {
    panel_id: &'static str,
    error_html: Option<String>,
    steps_html: String,
    flex_html: String,
    items_html: String,
    add_heading_html: Option<String>,
    add_form_html: String,
}

/// Renders the panel for a family's active connections.
///
/// # Errors
///
/// Returns the database error when a read fails.
pub async fn render(
    db: &Db,
    family_id: Uuid,
    options: PanelOptions,
) -> Result<String, kernel::AppError> {
    let mut conn = db.acquire().await?;
    let items = item::active(&mut conn, family_id).await?;
    let mut items_html = String::new();
    for item in &items {
        items_html.push_str(&item_html(&mut conn, item).await?);
    }
    let add_heading_html = (!items.is_empty()).then(|| {
        format!(
            "<h3 class=\"flex items-center gap-2 text-sm font-medium text-primary mt-4\">{}{}</h3>",
            ui::icons::icon("plus").0,
            escape(&ui::i18n::t("settings.providers.ibkr_panel.add_connection"))
        )
    });

    let template = PanelTemplate {
        panel_id: PANEL_ID,
        error_html: options
            .error
            .as_deref()
            .filter(|message| !message.is_empty())
            .map(|message| Alert::new().message(message).variant("error").render().0),
        steps_html: steps_html(),
        flex_html: flex_details_html(),
        items_html: if items.is_empty() {
            String::new()
        } else {
            format!("<div class=\"space-y-3\">{items_html}</div>")
        },
        add_heading_html,
        add_form_html: add_form_html(options.new_item_name.as_deref().unwrap_or("")),
    };
    Ok(template.render()?)
}

/// `_setup_steps` with the five IBKR steps.
fn steps_html() -> String {
    let steps: Vec<String> = (1..=5)
        .map(|n| ui::i18n::t(&format!("settings.providers.ibkr_panel.steps.step_{n}")))
        .collect();
    let items: String = steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            format!(
                "<li class=\"relative pl-6 text-sm leading-relaxed text-primary wrap-anywhere\">\
                 <span class=\"absolute left-0 top-0.5 w-4 text-center font-mono text-xs tabular-nums text-subdued\">{}</span>{}</li>",
                index + 1,
                escape(step)
            )
        })
        .collect();
    format!(
        "<div class=\"bg-surface-inset rounded-xl p-4\">\
           <p class=\"text-xs font-medium uppercase text-subdued tracking-wider mb-2\">{}</p>\
           <ol class=\"list-none p-0 m-0 space-y-2\">{items}</ol>\
         </div>",
        escape(&ui::i18n::t("settings.providers.setup_steps.eyebrow"))
    )
}

/// The collapsed "Flex Query details" disclosure listing the sections the query must enable.
fn flex_details_html() -> String {
    let tx = Tx;
    let summary = format!(
        "<div class=\"flex items-start justify-between gap-3\"><div>\
           <p class=\"text-xs font-medium uppercase text-subdued tracking-wider mb-2\">{eyebrow}</p>\
           <p class=\"text-sm font-medium text-primary\">{title}</p>\
           <p class=\"text-xs text-secondary mt-1\">{summary}</p>\
         </div></div>",
        eyebrow = escape(&tx.get("settings.providers.ibkr_panel.flex_query_details.eyebrow")),
        title = escape(&tx.get("settings.providers.ibkr_panel.flex_query_details.title")),
        summary = escape(&tx.get("settings.providers.ibkr_panel.flex_query_details.summary")),
    );

    let section = |key: &str, sub: &[&str]| -> String {
        let subs: String = sub
            .iter()
            .map(|k| {
                format!(
                    "<li>{}</li>",
                    escape(&tx.get(&format!("settings.providers.ibkr_panel.sections.{k}")))
                )
            })
            .collect();
        let nested = if sub.is_empty() {
            String::new()
        } else {
            format!("<ul class=\"list-disc list-inside mt-1 ml-4 space-y-1\">{subs}</ul>")
        };
        format!(
            "<li><span class=\"text-primary\">{}</span>{nested}</li>",
            escape(&tx.get(&format!("settings.providers.ibkr_panel.sections.{key}")))
        )
    };
    let sections: String = [
        section("account_information", &[]),
        section(
            "cash_report",
            &["cash_report_options", "cash_report_fields"],
        ),
        section(
            "cash_transactions",
            &["cash_transactions_options", "cash_transactions_fields"],
        ),
        section("change_in_position_value_summary", &[]),
        section(
            "net_asset_value",
            &["net_asset_value_options", "net_asset_value_fields"],
        ),
        section(
            "open_positions",
            &["open_positions_options", "open_positions_fields"],
        ),
        section("trades", &["trades_options", "trades_fields"]),
    ]
    .concat();

    let configuration: String = [
        "models",
        "format",
        "period",
        "date_format",
        "time_format",
        "date_time_separator",
        "profit_and_loss",
        "all_other_options",
    ]
    .iter()
    .map(|key| {
        format!(
            "<li>{}</li>",
            escape(&tx.get(&format!(
                "settings.providers.ibkr_panel.configuration.{key}"
            )))
        )
    })
    .collect();

    let content = format!(
        "<div class=\"mt-4 space-y-4 text-sm text-secondary\">\
           <div class=\"space-y-2\">\
             <p class=\"font-medium text-primary\">{sections_heading}</p>\
             <ul class=\"list-disc list-inside space-y-2\">{sections}</ul>\
           </div>\
           <div class=\"space-y-2\">\
             <p class=\"font-medium text-primary\">{configuration_heading}</p>\
             <ul class=\"list-disc list-inside space-y-1\">{configuration}</ul>\
           </div>\
           <p class=\"text-xs text-secondary\">{note}</p>\
         </div>",
        sections_heading =
            escape(&tx.get("settings.providers.ibkr_panel.flex_query_details.sections_heading")),
        configuration_heading = escape(
            &tx.get("settings.providers.ibkr_panel.flex_query_details.configuration_heading")
        ),
        note = escape(&tx.get("settings.providers.ibkr_panel.report_window_note")),
    );

    Disclosure::new()
        .variant("card_inset")
        .summary_content(Html::raw(summary))
        .content(Html::raw(content))
        .render()
        .0
}

/// One connection's disclosure: its status line, the sync and delete buttons, the rename and
/// credentials form, and the link to set up its accounts.
async fn item_html(conn: &mut sqlx::PgConnection, item: &IbkrItem) -> sqlx::Result<String> {
    let tx = Tx;
    let syncing = queries::syncing(&mut *conn, item.id).await?;
    let status_line = if item.credentials_configured() {
        item::sync_status_summary(&mut *conn, item.id).await?
    } else {
        tx.get("settings.providers.ibkr_panel.not_configured")
    };
    let name = item.name.clone().unwrap_or_default();
    let item_path = format!("/ibkr_items/{}", item.id);

    let summary = format!(
        "<div class=\"flex items-center justify-between gap-2 w-full\"><div class=\"flex items-center gap-3\"><div>\
           <p class=\"font-medium text-primary\">{}</p>\
           <p class=\"text-xs text-secondary\">{}</p>\
         </div></div></div>",
        escape(&name),
        escape(&status_line)
    );

    let sync = Button::new()
        .text(&tx.get("settings.providers.ibkr_panel.sync"))
        .icon("refresh-cw")
        .variant("outline")
        .href(&format!("/ibkr_items/{}/sync?source=panel", item.id))
        .method("post");
    let sync = if syncing {
        sync.flag("disabled").render()
    } else {
        sync.render()
    };
    let disconnect = Button::new()
        .text(&tx.get("settings.providers.ibkr_panel.disconnect"))
        .icon("trash-2")
        .variant("outline_destructive")
        .href(&item_path)
        .method("delete")
        .attr(
            "data-turbo-confirm",
            escape(&tx.with(
                "settings.providers.ibkr_panel.disconnect_confirm_named",
                &[("name", &name)],
            )),
        )
        .render();
    let setup = Link::new()
        .text(&tx.get("settings.providers.ibkr_panel.setup_accounts"))
        .icon("settings")
        .variant("secondary")
        .href(&format!("/ibkr_items/{}/setup_accounts", item.id))
        .frame("modal")
        .render();

    let form = FormBuilder::new("ibkr_item").form_with(
        &item_path,
        "patch",
        &Attrs::new().data("turbo", "true").set("class", "space-y-3"),
        |f| {
            Html(format!(
                "{}{}{}<div class=\"flex flex-wrap justify-end gap-2\">{}{}</div>",
                f.text_field(
                    "name",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.connection_name_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.connection_name_placeholder")
                        )
                        .value(&name),
                )
                .0,
                f.password_field(
                    "query_id",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.query_id_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.query_id_placeholder_existing")
                        ),
                )
                .0,
                f.password_field(
                    "token",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.token_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.token_placeholder_existing")
                        ),
                )
                .0,
                setup,
                f.submit(&tx.get("settings.providers.ibkr_panel.update_configuration"))
                    .0,
            ))
        },
    );

    Ok(Disclosure::new()
        .variant("card")
        .summary_content(Html::raw(summary))
        .content(Html::raw(format!(
            "<div class=\"mt-4 space-y-4\"><div class=\"flex flex-wrap items-center gap-2\">{sync}{disconnect}</div>{}</div>",
            form.0
        )))
        .render()
        .0)
}

/// The add-connection form. The credential fields never carry a value back into the page.
fn add_form_html(new_item_name: &str) -> String {
    let tx = Tx;
    let form = FormBuilder::new("ibkr_item").form_with(
        "/ibkr_items",
        "post",
        &Attrs::new().data("turbo", "true").set("class", "space-y-3"),
        |f| {
            Html(format!(
                "{}{}{}<div class=\"flex justify-end\">{}</div>",
                f.text_field(
                    "name",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.connection_name_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.connection_name_placeholder")
                        )
                        .value(new_item_name),
                )
                .0,
                f.password_field(
                    "query_id",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.query_id_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.query_id_placeholder_new")
                        ),
                )
                .0,
                f.password_field(
                    "token",
                    &Field::new()
                        .label(&tx.get("settings.providers.ibkr_panel.token_label"))
                        .placeholder(
                            &tx.get("settings.providers.ibkr_panel.token_placeholder_new")
                        ),
                )
                .0,
                f.submit(&tx.get("settings.providers.ibkr_panel.add_connection"))
                    .0,
            ))
        },
    );
    form.0
}
