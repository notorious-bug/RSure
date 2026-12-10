//! `transactions/_transfer_match`: the transfer badge on a transaction row, as Sure's partial renders
//! it. A confirmed transfer shows a link icon; a pending one shows the auto-matched pill, a tooltip
//! with the other side of the suggestion, and confirm/reject buttons. The lead wires it into the
//! transaction rows; the partial itself reads the transfer and its legs.

use kernel::db::Db;
use kernel::models::TransferStatus;
use ui::ds::button::Button;
use ui::ds::controls::Tooltip;
use ui::ds::pill::Pill;
use ui::helpers::format_money;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};
use uuid::Uuid;

use crate::model;
use crate::pending_match::PendingMatch;

/// Sure's `transactions/_transfer_match` for one transaction. `transaction_id` is the transaction the
/// row shows; the family's accounts are the ones the viewer may see.
pub struct TransactionTransferMatch {
    pub transaction_id: Uuid,
}

impl TransactionTransferMatch {
    /// The partial's markup, `None` when the transaction has no transfer (the partial then renders
    /// an empty wrapper).
    pub async fn render(&self, db: &Db, family_id: Uuid) -> sqlx::Result<Html> {
        let transfer_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM transfers WHERE inflow_transaction_id = $1 OR outflow_transaction_id = $1",
        )
        .bind(self.transaction_id)
        .fetch_optional(db)
        .await?;
        let body = match transfer_id {
            Some(id) => self.body(db, family_id, id).await?,
            None => String::new(),
        };
        Ok(Html(format!(
            "<div id=\"transfer_match_{}\" class=\"flex flex-wrap items-center justify-end gap-1 min-w-0 max-w-full\">{body}</div>",
            self.transaction_id
        )))
    }

    async fn body(&self, db: &Db, family_id: Uuid, transfer_id: Uuid) -> sqlx::Result<String> {
        let mut conn = db.acquire().await?;
        let view = match model::load(&mut conn, transfer_id).await {
            Ok(view) => view,
            Err(model::TransferError::Db(error)) => return Err(error),
            Err(_) => return Ok(String::new()),
        };
        let status = view.transfer.status;
        if status == TransferStatus::Confirmed {
            let title = if view.payment() {
                t("transactions.transfer_match.payment_confirmed")
            } else {
                t("transactions.transfer_match.transfer_confirmed")
            };
            return Ok(format!(
                "<span title=\"{}\">{}</span>",
                escape(&title),
                icon_sm("link-2", "text-secondary").0
            ));
        }
        if status != TransferStatus::Pending {
            return Ok(String::new());
        }

        let visible: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM accounts WHERE family_id = $1")
            .bind(family_id)
            .fetch_all(&mut *conn)
            .await?;
        let Some(matched) = PendingMatch::new(view.clone(), self.transaction_id, &visible) else {
            return Ok(String::new());
        };
        let pills = pill_markup();
        let trigger = if matched.links_to_transfer() {
            format!(
                "<a href=\"/transfers/{}\" class=\"flex items-center rounded-full hover:opacity-80 focus-ring\" data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\">{pills}</a>",
                view.transfer.id
            )
        } else {
            format!(
                "<span class=\"flex items-center rounded-full focus-ring\" tabindex=\"0\">{pills}</span>"
            )
        };
        let content = tooltip_content(&matched);
        let tooltip = Tooltip::new()
            .placement("top")
            .html_class("min-w-0")
            .trigger(Html(trigger))
            .content(Html(content))
            .render();

        let confirm = icon_button(
            &view.transfer.id,
            "confirmed",
            "check",
            "transactions.transfer_match.confirm_match",
        );
        let reject = icon_button(
            &view.transfer.id,
            "rejected",
            "x",
            "transactions.transfer_match.reject_match",
        );
        Ok(format!(
            "{tooltip}<div class=\"flex items-center gap-1\">{confirm}{reject}</div>",
            tooltip = tooltip.0,
        ))
    }
}

/// The two pills (wide and narrow screens) with empty titles, as the partial renders them.
fn pill_markup() -> String {
    let wide = Pill::new()
        .label(&t("transactions.transfer_match.auto_matched"))
        .tone("neutral")
        .marker(false)
        .show_dot(false)
        .title("")
        .label_testid("transfer-match-pill")
        .render();
    let narrow = Pill::new()
        .label(&t("transactions.transfer_match.auto_matched_short"))
        .tone("neutral")
        .marker(false)
        .show_dot(false)
        .title("")
        .label_testid("transfer-match-pill")
        .render();
    format!(
        "<span class=\"hidden lg:flex items-center\">{}</span><span class=\"flex items-center lg:hidden\">{}</span>",
        wide.0, narrow.0
    )
}

/// The tooltip's text: the other side's amount, account and date when the viewer may see the
/// account, otherwise the hidden variant.
fn tooltip_content(matched: &PendingMatch) -> String {
    if !matched.counterpart_visible() {
        return t("transactions.transfer_match.auto_matched_tooltip_hidden");
    }
    let (Some(entry), Some(account)) = (matched.counterpart_entry(), matched.counterpart_account())
    else {
        return t("transactions.transfer_match.auto_matched_tooltip_hidden");
    };
    let currency = entry.currency.as_deref().unwrap_or("USD");
    let amount = format_money(Some(&kernel::money::Money::new(
        entry.amount.abs(),
        currency,
    )))
    .unwrap_or_default();
    let amount_span = format!(
        "<span class=\"privacy-sensitive\">{}</span>",
        escape(&amount)
    );
    let account_name = account.name.clone().unwrap_or_default();
    let date = entry
        .date
        .map(|date| kernel::i18n::l_date(date, "long"))
        .unwrap_or_default();
    t_with(
        "transactions.transfer_match.auto_matched_tooltip_html",
        &[
            ("amount", &amount_span as &dyn std::fmt::Display),
            ("account", &escape(&account_name) as &dyn std::fmt::Display),
            ("date", &escape(&date) as &dyn std::fmt::Display),
        ],
    )
}

fn icon_sm(name: &str, color: &str) -> Html {
    ui::icons::icon_sized(name, "sm", color)
}

fn icon_button(transfer_id: &Uuid, status: &str, icon_name: &str, label_key: &str) -> String {
    let label = t(label_key);
    Button::new()
        .variant("icon")
        .size("sm")
        .icon(icon_name)
        .href(&format!(
            "/transfers/{transfer_id}?transfer[status]={status}"
        ))
        .method("patch")
        .attr("title", &label)
        .aria("label", &label)
        .render()
        .0
}
