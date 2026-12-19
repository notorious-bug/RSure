//! `ibkr_items/_ibkr_item`: one IBKR connection on the accounts page, with its sync state, the
//! setup and delete actions, and the accounts it feeds.
//!
//! The accounts page shows the cards through the kernel's provider-card hook ([`provider_cards`]).

use askama::Template;
use chrono::NaiveDateTime;
use kernel::db::Db;
use ui::ds::disclosure::Disclosure;
use ui::ds::link::Link;
use ui::html::{Html, escape};
use uuid::Uuid;

use super::Tx;
use super::queries;
use crate::models::IbkrItem;
use crate::models::item;

/// What a connection card shows. `visible_accounts_html` is the accounts list the page renders for
/// the connection (Sure's `accounts/index/account_groups`), passed in because that list is not here.
#[derive(Debug, Clone)]
pub struct ConnectionCard {
    pub item: IbkrItem,
    pub syncing: bool,
    pub last_synced_at: Option<NaiveDateTime>,
    pub unlinked_count: i64,
    pub has_accounts: bool,
    pub accounts_html: String,
}

#[derive(Template)]
#[template(path = "ibkr_items/_ibkr_item.html")]
struct CardTemplate {
    dom_id: String,
    card_html: String,
}

/// Renders the card for one of the family's connections, or `None` when it is not the family's.
///
/// # Errors
///
/// Returns the database error when a read fails.
pub async fn render_card(
    db: &Db,
    family_id: Uuid,
    item_id: Uuid,
    visible_accounts_html: &str,
) -> Result<Option<String>, kernel::AppError> {
    let mut conn = db.acquire().await?;
    let Some(item) = item::find(&mut conn, family_id, item_id).await? else {
        return Ok(None);
    };
    let card = ConnectionCard {
        syncing: queries::syncing(&mut conn, item.id).await?,
        last_synced_at: queries::last_synced_at(&mut conn, item.id).await?,
        unlinked_count: item::unlinked_accounts_count(&mut conn, item.id).await?,
        has_accounts: item::total_accounts_count(&mut conn, item.id).await? > 0,
        accounts_html: visible_accounts_html.to_string(),
        item,
    };
    Ok(Some(card.render()?))
}

impl ConnectionCard {
    /// The card markup inside its `ibkr_item_<id>` wrapper.
    pub fn render(&self) -> Result<String, askama::Error> {
        let tx = Tx;
        let name = self.item.name.clone().unwrap_or_default();
        let subtitle = if self.syncing {
            tx.get("ibkr_items.ibkr_item.syncing")
        } else if self.item.status.as_deref() == Some("requires_update") {
            tx.get("ibkr_items.ibkr_item.requires_update")
        } else {
            match self.last_synced_at {
                Some(at) => tx.with(
                    "ibkr_items.ibkr_item.synced_without_summary",
                    &[("time", &time_ago(at))],
                ),
                None => tx.get("ibkr_items.ibkr_item.never_synced"),
            }
        };
        let deletion = if self.item.scheduled_for_deletion == Some(true) {
            format!(
                "<p class=\"text-destructive text-sm animate-pulse\">{}</p>",
                escape(&tx.get("ibkr_items.ibkr_item.deletion_in_progress"))
            )
        } else {
            String::new()
        };
        let header = format!(
            "<div class=\"flex items-center gap-2\"><div class=\"pl-1 text-sm\">\
               <div class=\"flex items-center gap-2\"><p class=\"font-medium text-primary\">{name}</p>{deletion}</div>\
               <p class=\"text-xs text-secondary\">{flex}</p>\
               <p class=\"text-secondary\">{subtitle}</p>\
             </div></div>",
            name = escape(&name),
            flex = escape(&tx.get("ibkr_items.ibkr_item.flex_web_service")),
            subtitle = escape(&subtitle),
        );

        let mut body = String::new();
        if self.item.scheduled_for_deletion != Some(true) {
            body.push_str(&self.accounts_html);
            if self.unlinked_count > 0 && !self.has_accounts {
                body.push_str(&setup_prompt(
                    &tx.get("ibkr_items.ibkr_item.accounts_need_setup"),
                    &tx.get("ibkr_items.ibkr_item.accounts_need_setup_description"),
                    self.item.id,
                ));
            } else if !self.has_accounts {
                body.push_str(&format!(
                    "<div class=\"p-4 flex flex-col gap-3 items-center justify-center\">\
                       <p class=\"text-primary font-medium text-sm\">{}</p>\
                       <p class=\"text-secondary text-sm\">{}</p></div>",
                    escape(&tx.get("ibkr_items.ibkr_item.no_accounts_discovered")),
                    escape(&tx.get("ibkr_items.ibkr_item.no_accounts_discovered_description")),
                ));
            }
        }

        let card = Disclosure::new()
            .variant("card")
            .open(true)
            .summary_content(Html::raw(header))
            .content(Html::raw(format!(
                "<div class=\"space-y-4 mt-4\">{body}</div>"
            )))
            .render();
        CardTemplate {
            dom_id: format!("ibkr_item_{}", self.item.id),
            card_html: card.0,
        }
        .render()
    }
}

fn setup_prompt(title: &str, description: &str, item_id: Uuid) -> String {
    let tx = Tx;
    let link = Link::new()
        .text(&tx.get("ibkr_items.ibkr_item.setup_accounts"))
        .icon("settings")
        .variant("primary")
        .href(&format!("/ibkr_items/{item_id}/setup_accounts"))
        .frame("modal")
        .render();
    format!(
        "<div class=\"p-4 flex flex-col gap-3 items-center justify-center\">\
           <p class=\"text-primary font-medium text-sm\">{}</p>\
           <p class=\"text-secondary text-sm\">{}</p>{}</div>",
        escape(title),
        escape(description),
        link.0
    )
}

/// English "N units ago" for the card's last sync. The locale files have no relative-time strings
/// yet (Sure's `time_ago_in_words`), so this stays coarse.
fn time_ago(at: NaiveDateTime) -> String {
    let now = chrono::Utc::now().naive_utc();
    let minutes = (now - at).num_minutes().max(0);
    match minutes {
        0..=1 => "less than a minute".into(),
        2..=59 => format!("{minutes} minutes"),
        60..=1439 => format!("{} hours", minutes / 60),
        _ => format!("{} days", minutes / 1440),
    }
}

/// The family's connection cards for the accounts page (the `@ibkr_items` block of
/// `accounts/index`): every connection not flagged for deletion, each with the accounts it feeds.
///
/// # Errors
///
/// Returns the database error when a read fails.
pub async fn provider_cards(
    state: kernel::AppState,
    context: kernel::hooks::FamilyContext,
) -> anyhow::Result<Vec<kernel::hooks::ProviderCard>> {
    let mut conn = state.db.acquire().await?;
    let items = item::ordered(&mut conn, context.family_id).await?;
    drop(conn);

    let mut cards = Vec::new();
    for item in items
        .into_iter()
        .filter(|item| item.scheduled_for_deletion != Some(true))
    {
        let mut conn = state.db.acquire().await?;
        let account_ids = item::accounts(&mut conn, item.id)
            .await?
            .into_iter()
            .map(|account| account.id)
            .collect();
        drop(conn);
        let rendered = render_card(
            &state.db,
            context.family_id,
            item.id,
            kernel::hooks::PROVIDER_CARD_ACCOUNTS,
        )
        .await
        .map_err(|error| error.0)?;
        if let Some(html) = rendered {
            cards.push(kernel::hooks::ProviderCard {
                created_at: item.created_at,
                account_ids,
                html,
            });
        }
    }
    Ok(cards)
}
