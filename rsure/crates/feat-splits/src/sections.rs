//! The parts of Sure's `transactions/show` that belong to splits and attachments: the attachments
//! section, the split parts of a parent, the parent card of a part, and the "Split" action.

use feat_taxonomy::models::category;
use kernel::money::Money;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use ui::ds::button::Button;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::helpers::CustomConfirm;
use ui::html::{Html, escape};
use ui::i18n::t;
use uuid::Uuid;

use crate::service::{self, SplitError, SplitState};

/// What a transaction page shows for the entry.
#[derive(Debug, Clone)]
pub struct TransactionSections {
    /// Split parts, the parent card and the attachments, ready to place under the form.
    pub html: Html,
    pub split: SplitState,
}

/// The `splits` and `attachments` sections of the page of entry `entry_id`.
pub async fn transaction_sections(
    conn: &mut PgConnection,
    family_id: Uuid,
    entry_id: Uuid,
    transaction_id: Uuid,
) -> Result<TransactionSections, SplitError> {
    let split = service::state_of(conn, family_id, entry_id).await?;
    let mut html = String::new();

    html.push_str(
        &disclosure(
            &t("transactions.show.attachments"),
            false,
            crate::attachments::section(conn, transaction_id, true, true).await?,
        )
        .0,
    );
    if split.parent {
        html.push_str(&parts_section(conn, entry_id).await?.0);
    }
    if split.child {
        html.push_str(&parent_section(conn, entry_id).await?.0);
    }
    if split.splittable {
        html.push_str(&split_action(entry_id).0);
    }
    Ok(TransactionSections {
        html: Html(html),
        split,
    })
}

fn disclosure(title: &str, open: bool, content: Html) -> Html {
    Disclosure::new()
        .title(title)
        .align("right")
        .open(open)
        .content(content)
        .render()
}

fn money(amount: Decimal, currency: Option<&str>) -> String {
    Money::try_new(amount, currency.unwrap_or_default())
        .map(|money| money.format())
        .unwrap_or_else(|_| amount.to_string())
}

/// `CustomConfirm.new(title:, body:, btn_text:, destructive: true)` as the `data-turbo-confirm` JSON.
fn unsplit_confirm() -> String {
    let confirm = CustomConfirm::new()
        .title(&t("splits.show.unsplit_title"))
        .body(&t("splits.show.unsplit_confirm"))
        .btn_text(&t("splits.show.unsplit_button"))
        .destructive(false);
    serde_json::to_string(&confirm.to_data_attribute()).unwrap_or_default()
}

fn edit_and_unsplit(parent_id: Uuid, edit_text: &str, unsplit_text: &str) -> String {
    let edit = Link::new()
        .text(edit_text)
        .icon("pencil")
        .variant("ghost")
        .size("sm")
        .href(&format!("/transactions/{parent_id}/split/edit"))
        .frame("modal")
        .render();
    let unsplit = Button::new()
        .text(unsplit_text)
        .icon("undo-2")
        .variant("ghost")
        .size("sm")
        .class("text-destructive")
        .href(&format!("/transactions/{parent_id}/split"))
        .method("delete")
        .confirm(&unsplit_confirm())
        .frame("_top")
        .render();
    format!("{edit}{unsplit}")
}

#[derive(sqlx::FromRow)]
struct PartRow {
    name: String,
    amount: Decimal,
    currency: Option<String>,
    category_name: Option<String>,
}

/// `splits.show`: the parts of a split parent.
async fn parts_section(conn: &mut PgConnection, parent_id: Uuid) -> sqlx::Result<Html> {
    let parts: Vec<PartRow> = sqlx::query_as(
        "SELECT e.name, e.amount, e.currency, c.name AS category_name \
         FROM entries e \
         JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction' \
         LEFT JOIN categories c ON c.id = t.category_id \
         WHERE e.parent_entry_id = $1 ORDER BY e.created_at, e.id",
    )
    .bind(parent_id)
    .fetch_all(conn)
    .await?;
    let mut rows = String::new();
    for part in &parts {
        let category = part
            .category_name
            .clone()
            .unwrap_or_else(|| t("splits.new.uncategorized"));
        let tone = if part.amount.is_sign_negative() && !part.amount.is_zero() {
            "text-green-600"
        } else {
            "text-primary"
        };
        rows.push_str(&format!(
            "<div class=\"flex items-center justify-between p-2 rounded-lg border border-primary\"><div>\
             <p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>\
             <p class=\"text-sm font-medium privacy-sensitive {tone}\">{}</p></div>",
            escape(&part.name),
            escape(&category),
            escape(&money(-part.amount, part.currency.as_deref())),
        ));
    }
    let body = Html(format!(
        "<div class=\"px-3 py-2 space-y-2\"><p class=\"text-xs text-secondary\">{}</p>{rows}\
         <div class=\"flex items-center gap-3 pt-2\">{}</div></div>",
        escape(&t("splits.show.description")),
        edit_and_unsplit(
            parent_id,
            &t("splits.child.edit_split"),
            &t("splits.show.unsplit_button")
        ),
    ));
    Ok(disclosure(&t("splits.show.title"), true, body))
}

#[derive(sqlx::FromRow)]
struct ParentRow {
    id: Uuid,
    name: String,
    date: Option<chrono::NaiveDate>,
    amount: Decimal,
    currency: Option<String>,
}

/// `splits.child`: the parent of a split part, with the actions on the split.
async fn parent_section(conn: &mut PgConnection, entry_id: Uuid) -> sqlx::Result<Html> {
    let parent: Option<ParentRow> = sqlx::query_as(
        "SELECT p.id, p.name, p.date, p.amount, p.currency FROM entries p \
         JOIN entries c ON c.parent_entry_id = p.id WHERE c.id = $1",
    )
    .bind(entry_id)
    .fetch_optional(conn)
    .await?;
    let inner = match parent {
        Some(parent) => format!(
            "<div class=\"p-3 rounded-lg border border-secondary space-y-3\">\
             <div class=\"flex items-center justify-between\"><div>\
             <p class=\"text-sm font-medium text-primary\">{}</p><p class=\"text-xs text-secondary\">{}</p></div>\
             <p class=\"text-sm font-medium privacy-sensitive text-primary\">{}</p></div>\
             <div class=\"flex items-center gap-3 border-t border-primary pt-2\">{}</div></div>",
            escape(&parent.name),
            escape(
                &parent
                    .date
                    .map(|date| date.format("%b %d, %Y").to_string())
                    .unwrap_or_default()
            ),
            escape(&money(-parent.amount, parent.currency.as_deref())),
            edit_and_unsplit(
                parent.id,
                &t("splits.child.edit_split"),
                &t("splits.child.unsplit")
            ),
        ),
        None => String::new(),
    };
    Ok(disclosure(
        &t("splits.child.title"),
        true,
        Html(format!("<div class=\"px-3 py-2\">{inner}</div>")),
    ))
}

/// The "Split" action of a transaction that can be split.
fn split_action(entry_id: Uuid) -> Html {
    let link = Link::new()
        .text(&t("splits.show.button"))
        .icon("split")
        .variant("outline")
        .href(&format!("/transactions/{entry_id}/split/new"))
        .frame("modal")
        .render();
    Html(format!(
        "<div class=\"flex items-center justify-between gap-4 p-3\"><div class=\"text-sm space-y-1\">\
         <h4 class=\"text-primary\">{}</h4><p class=\"text-secondary\">{}</p></div>{link}</div>",
        escape(&t("splits.show.button_title")),
        escape(&t("splits.show.button_description")),
    ))
}

/// `category::display_name` of a part's category, for callers that list parts themselves.
pub fn part_category_name(name: Option<&str>) -> String {
    name.map(category::display_name)
        .unwrap_or_else(|| t("splits.new.uncategorized"))
}
