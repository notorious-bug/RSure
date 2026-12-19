//! In-process events (`EntryChanged`, `AccountSynced`, `FamilySynced`) and the slots feature
//! crates fill at start-up (`AccountTabs`, `LayoutSlots`, `HoldingsMaterializer`).
//!
//! Crates register in `register_hooks`; the app then shares the finished [`Hooks`] through
//! `AppState`. Handlers run one after another in registration order, and an error in one doesn't
//! stop the others: the `fire_*` methods return the errors for the caller to log or act on.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::AppState;
use crate::models::AccountableType;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Handler<E> = Arc<dyn Fn(AppState, E) -> BoxFuture<anyhow::Result<()>> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryChange {
    Created,
    Updated,
    Deleted,
}

/// An entry was written. Fired by the entry service functions after they call `sync::request`.
#[derive(Debug, Clone)]
pub struct EntryChanged {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub entry_id: Uuid,
    pub change: EntryChange,
    pub date: NaiveDate,
}

/// The balance engine finished recalculating an account.
#[derive(Debug, Clone)]
pub struct AccountSynced {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub sync_id: Uuid,
}

/// The balance engine finished recalculating every account of a family.
#[derive(Debug, Clone)]
pub struct FamilySynced {
    pub family_id: Uuid,
}

/// What a tab, sidebar or toast renderer is asked about.
#[derive(Debug, Clone)]
pub struct AccountContext {
    pub family_id: Uuid,
    pub account_id: Uuid,
    /// The account page's query pairs, such as `page`, `per_page` and `q[...]` filters. Empty when
    /// the tab is rendered without a request.
    pub query: Vec<(String, String)>,
    /// The signed-in user and their session, for the preferences a tab keeps (the activity feed's
    /// balance-update preference and remembered page size). None when there is no request.
    pub user_id: Option<Uuid>,
    pub session_id: Option<Uuid>,
}

/// What a broadcast after a sync is rendered for: no user, as the stream reaches every member.
#[derive(Debug, Clone)]
pub struct FamilyContext {
    pub family_id: Uuid,
}

/// What a layout slot is rendered for. The layout renders the sidebar slot twice (desktop and the
/// mobile overlay), so a provider uses `mobile` to keep element ids unique in the page.
#[derive(Debug, Clone)]
pub struct LayoutContext {
    pub family_id: Uuid,
    pub user_id: Uuid,
    pub mobile: bool,
}

/// What a section of the profile page is rendered for.
#[derive(Debug, Clone)]
pub struct ProfileContext {
    pub family_id: Uuid,
    pub user_id: Uuid,
    /// `scheme://host` the request came to, for links a user copies and shares.
    pub base_url: String,
}

type Renderer<C> = Arc<dyn Fn(AppState, C) -> BoxFuture<anyhow::Result<String>> + Send + Sync>;
type Visibility =
    Arc<dyn Fn(AppState, AccountContext) -> BoxFuture<anyhow::Result<bool>> + Send + Sync>;

/// A tab of the account page.
#[derive(Clone)]
pub struct AccountTab {
    /// The `tab` query parameter and the session's preferred-tab value, such as `activity`.
    pub key: String,
    /// Translation key of the tab title.
    pub label_key: String,
    /// Tabs show in ascending order.
    pub order: i32,
    render: Renderer<AccountContext>,
    visible: Option<Visibility>,
}

impl AccountTab {
    pub fn new<F, Fut>(key: &str, label_key: &str, order: i32, render: F) -> Self
    where
        F: Fn(AppState, AccountContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        Self {
            key: key.to_string(),
            label_key: label_key.to_string(),
            order,
            render: Arc::new(move |state, context| Box::pin(render(state, context))),
            visible: None,
        }
    }

    /// Shows the tab only while `visible` answers true (Sure's `tabs` conditions, such as a loan's
    /// schedule tab existing only for an amortizable loan). A failing check hides the tab.
    pub fn visible_when<F, Fut>(mut self, visible: F) -> Self
    where
        F: Fn(AppState, AccountContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<bool>> + Send + 'static,
    {
        self.visible = Some(Arc::new(move |state, context| {
            Box::pin(visible(state, context))
        }));
        self
    }

    /// Whether the tab is listed for this account. A tab without a condition is always listed.
    pub async fn is_visible(
        &self,
        state: AppState,
        context: AccountContext,
    ) -> anyhow::Result<bool> {
        match &self.visible {
            Some(visible) => visible(state, context).await,
            None => Ok(true),
        }
    }

    /// The tab's HTML.
    pub async fn render(&self, state: AppState, context: AccountContext) -> anyhow::Result<String> {
        (self.render)(state, context).await
    }
}

/// What the account page's balance chart card is built for.
#[derive(Debug, Clone)]
pub struct AccountChartContext {
    pub family_id: Uuid,
    pub account_id: Uuid,
    /// The period the page asked for, before an all-time range is clamped to the account's history.
    pub period: crate::period::Period,
    /// The family's date, which the chart's projections are read against.
    pub today: NaiveDate,
    /// The account page's query pairs, which a body reads for the state a tab applied to the chart.
    pub query: Vec<(String, String)>,
}

/// A chart card's own figure and body, which replace the time-series chart: the title above the
/// figure, and the markup below the trend line. The other fields let the body shape the card's
/// controls: the periods its picker offers, the params its period links keep, and the change line.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountChartBody {
    pub title: String,
    pub html: String,
    /// The periods the picker offers as `(key, label)`, when the body narrows the shared list.
    pub periods: Option<Vec<(String, String)>>,
    /// The key the picker shows as chosen, when the requested period is not one it offers.
    pub selected_period_key: Option<String>,
    /// The params every period link carries besides its period.
    pub link_params: Vec<(String, String)>,
    /// The change line's trend and its comparison label, when the body replaces the series' own.
    pub change: Option<(crate::period::Trend<crate::money::Money>, String)>,
}

type ChartBodyRenderer = Arc<
    dyn Fn(AppState, AccountChartContext) -> BoxFuture<anyhow::Result<Option<AccountChartBody>>>
        + Send
        + Sync,
>;

/// Which account the holdings are wanted for, and from when.
#[derive(Debug, Clone)]
pub struct HoldingsRequest {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub window_start: Option<NaiveDate>,
}

/// The non-cash part of an account's balance on each date of the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HoldingsValues {
    /// The holdings' value per date, in the account's currency.
    pub totals: BTreeMap<NaiveDate, Decimal>,
    /// The dates whose value counted a holding at 1:1: converted so for want of a rate, or priced
    /// so by the holdings calculator. The balance built from such a date is wrong by the FX gap.
    pub parity_dates: BTreeSet<NaiveDate>,
    /// What the reverse run learned about the trade fallback.
    pub trade_fallback: TradeFallback,
}

/// What a reverse holdings run learned about building positions from trades, for the balance sync
/// that follows it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TradeFallback {
    /// At least one traded security builds from its trades, or no trade is left and the fallback's
    /// own rows were purged.
    pub from_trades: bool,
    /// A linked account without a provider snapshot held a position the fallback built.
    pub had_derived_position: bool,
    /// Any non-provider row with a quantity existed, on any day.
    pub had_calculated_position: bool,
    pub has_trades: bool,
}

type Materializer = Arc<
    dyn Fn(AppState, HoldingsRequest) -> BoxFuture<anyhow::Result<HoldingsValues>> + Send + Sync,
>;

/// The account whose sync is about to materialize its balances.
#[derive(Debug, Clone)]
pub struct MarketDataRequest {
    pub family_id: Uuid,
    pub account_id: Uuid,
}

type MarketDataImporter =
    Arc<dyn Fn(AppState, MarketDataRequest) -> BoxFuture<anyhow::Result<()>> + Send + Sync>;

/// One entry of an account's activity feed, for a renderer that owns its entryable type (the trade
/// rows of WS-24's investments crate, for `Trade` entries).
#[derive(Debug, Clone)]
pub struct ActivityRowContext {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub entry_id: Uuid,
    pub entryable_id: Uuid,
    /// The family's today, which decides whether the row is scheduled.
    pub today: NaiveDate,
}

/// A provider item type the sync engine runs, such as `IbkrItem` on `ibkr_items` (Sure's
/// `Syncable` provider items). The table must have `id` and `family_id` columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderItemKind {
    /// The `syncs.syncable_type` string, as Sure writes it.
    pub syncable_type: &'static str,
    pub table: &'static str,
}

/// One provider item sync for the registered syncer to perform (`<Item>::Syncer#perform_sync`).
#[derive(Debug, Clone)]
pub struct ItemSyncRequest {
    pub sync_id: Uuid,
    pub item_id: Uuid,
    pub family_id: Uuid,
    /// The family's today.
    pub today: NaiveDate,
    pub window_start: Option<NaiveDate>,
    pub window_end: Option<NaiveDate>,
}

type ItemSyncablesLister =
    Arc<dyn Fn(AppState, Uuid) -> BoxFuture<anyhow::Result<Vec<Uuid>>> + Send + Sync>;
type ItemSyncPerformer =
    Arc<dyn Fn(AppState, ItemSyncRequest) -> BoxFuture<anyhow::Result<()>> + Send + Sync>;

/// A registered provider item type: which of a family's items a family sync starts, and how one
/// item's sync runs.
#[derive(Clone)]
pub struct ProviderItemSyncer {
    kind: ProviderItemKind,
    syncable: ItemSyncablesLister,
    perform: ItemSyncPerformer,
}

impl ProviderItemSyncer {
    pub fn kind(&self) -> ProviderItemKind {
        self.kind
    }

    /// The family's items a family sync starts a child sync for (the item model's `syncable`
    /// scope), in the order to start them.
    pub async fn syncable_ids(
        &self,
        state: &AppState,
        family_id: Uuid,
    ) -> anyhow::Result<Vec<Uuid>> {
        (self.syncable)(state.clone(), family_id).await
    }

    /// Runs one item sync. An error fails the sync.
    pub async fn perform(&self, state: &AppState, request: ItemSyncRequest) -> anyhow::Result<()> {
        (self.perform)(state.clone(), request).await
    }
}

/// The account whose balances were just materialized, for the providers that overwrite them with
/// their own figures (Sure's `Account::Syncer#apply_provider_balance_overrides`).
#[derive(Debug, Clone)]
pub struct BalanceOverrideRequest {
    pub family_id: Uuid,
    pub account_id: Uuid,
    pub sync_id: Uuid,
    /// The family's today.
    pub today: NaiveDate,
}

type BalanceOverride = Handler<BalanceOverrideRequest>;

/// Where a provider card wants the accounts page to put the accounts it feeds (Sure's
/// `accounts/index/account_groups` inside the card).
pub const PROVIDER_CARD_ACCOUNTS: &str = "<!--provider-card-accounts-->";

/// One provider connection on the accounts page. The page lists `account_ids` inside the card, at
/// [`PROVIDER_CARD_ACCOUNTS`] in `html`, rather than among the manual accounts.
#[derive(Debug, Clone)]
pub struct ProviderCard {
    /// Cards are shown oldest connection first.
    pub created_at: chrono::NaiveDateTime,
    pub account_ids: Vec<Uuid>,
    pub html: String,
}

type ProviderCardsRenderer = Arc<
    dyn Fn(AppState, FamilyContext) -> BoxFuture<anyhow::Result<Vec<ProviderCard>>> + Send + Sync,
>;

/// Everything feature crates register through `register_hooks`.
#[derive(Default)]
pub struct Hooks {
    entry_changed: Vec<Handler<EntryChanged>>,
    account_synced: Vec<Handler<AccountSynced>>,
    family_synced: Vec<Handler<FamilySynced>>,
    account_tabs: HashMap<AccountableType, Vec<AccountTab>>,
    sidebar_accounts: Option<Renderer<LayoutContext>>,
    sync_toast: Option<Renderer<LayoutContext>>,
    sync_complete_streams: Vec<Renderer<FamilyContext>>,
    holdings_materializer: Option<Materializer>,
    market_data_importer: Option<MarketDataImporter>,
    activity_rows: HashMap<String, Renderer<ActivityRowContext>>,
    account_chart_bodies: HashMap<AccountableType, ChartBodyRenderer>,
    provider_items: Vec<ProviderItemSyncer>,
    balance_overrides: Vec<BalanceOverride>,
    provider_cards: Vec<ProviderCardsRenderer>,
    profile_sections: Vec<Renderer<ProfileContext>>,
}

fn handler<E, F, Fut>(f: F) -> Handler<E>
where
    F: Fn(AppState, E) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    Arc::new(move |state, event| Box::pin(f(state, event)))
}

async fn fire<E: Clone>(handlers: &[Handler<E>], state: &AppState, event: E) -> Vec<anyhow::Error> {
    let mut errors = Vec::new();
    for handler in handlers {
        if let Err(error) = handler(state.clone(), event.clone()).await {
            errors.push(error);
        }
    }
    errors
}

impl Hooks {
    pub fn on_entry_changed<F, Fut>(&mut self, f: F)
    where
        F: Fn(AppState, EntryChanged) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.entry_changed.push(handler(f));
    }

    pub fn on_account_synced<F, Fut>(&mut self, f: F)
    where
        F: Fn(AppState, AccountSynced) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.account_synced.push(handler(f));
    }

    pub fn on_family_synced<F, Fut>(&mut self, f: F)
    where
        F: Fn(AppState, FamilySynced) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.family_synced.push(handler(f));
    }

    pub async fn fire_entry_changed(
        &self,
        state: &AppState,
        event: EntryChanged,
    ) -> Vec<anyhow::Error> {
        fire(&self.entry_changed, state, event).await
    }

    pub async fn fire_account_synced(
        &self,
        state: &AppState,
        event: AccountSynced,
    ) -> Vec<anyhow::Error> {
        fire(&self.account_synced, state, event).await
    }

    pub async fn fire_family_synced(
        &self,
        state: &AppState,
        event: FamilySynced,
    ) -> Vec<anyhow::Error> {
        fire(&self.family_synced, state, event).await
    }

    /// Adds a tab to the account page of every listed accountable type.
    pub fn add_account_tab(&mut self, types: &[AccountableType], tab: AccountTab) {
        for kind in types {
            self.account_tabs
                .entry(*kind)
                .or_default()
                .push(tab.clone());
        }
    }

    /// The tabs of an accountable type in display order (registration order breaks ties).
    pub fn account_tabs(&self, kind: AccountableType) -> Vec<&AccountTab> {
        let mut tabs: Vec<&AccountTab> = self
            .account_tabs
            .get(&kind)
            .map(|tabs| tabs.iter().collect())
            .unwrap_or_default();
        tabs.sort_by_key(|tab| tab.order);
        tabs
    }

    /// Fills the sidebar's account list (WS-10).
    ///
    /// # Panics
    /// If a provider is already registered.
    pub fn set_sidebar_accounts<F, Fut>(&mut self, render: F)
    where
        F: Fn(AppState, LayoutContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        assert!(
            self.sidebar_accounts.is_none(),
            "the sidebar accounts slot is already filled"
        );
        self.sidebar_accounts = Some(Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// Fills the sync toast (WS-12).
    ///
    /// # Panics
    /// If a provider is already registered.
    pub fn set_sync_toast<F, Fut>(&mut self, render: F)
    where
        F: Fn(AppState, LayoutContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        assert!(
            self.sync_toast.is_none(),
            "the sync toast slot is already filled"
        );
        self.sync_toast = Some(Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// Adds a renderer of Turbo Stream elements that the balance engine publishes to the family's
    /// stream whenever a sync completes (`Family#broadcast_sync_complete`: the sync toast, the
    /// accounts page's sync controls). Each returns complete `<turbo-stream>` elements.
    pub fn add_sync_complete_stream<F, Fut>(&mut self, render: F)
    where
        F: Fn(AppState, FamilyContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        self.sync_complete_streams
            .push(Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// The registered sync-complete renderers' output, in registration order.
    pub async fn render_sync_complete_streams(
        &self,
        state: &AppState,
        context: FamilyContext,
    ) -> Vec<anyhow::Result<String>> {
        let mut rendered = Vec::new();
        for render in &self.sync_complete_streams {
            rendered.push(render(state.clone(), context.clone()).await);
        }
        rendered
    }

    /// The sidebar's account list, or `None` while no crate fills the slot.
    pub async fn render_sidebar_accounts(
        &self,
        state: AppState,
        context: LayoutContext,
    ) -> Option<anyhow::Result<String>> {
        match &self.sidebar_accounts {
            Some(render) => Some(render(state, context).await),
            None => None,
        }
    }

    pub async fn render_sync_toast(
        &self,
        state: AppState,
        context: LayoutContext,
    ) -> Option<anyhow::Result<String>> {
        match &self.sync_toast {
            Some(render) => Some(render(state, context).await),
            None => None,
        }
    }

    /// Fills the activity-feed renderer of one entryable type: the feed renders the entry's row from
    /// the returned markup, and falls back to its plain row while no renderer is registered.
    ///
    /// # Panics
    /// If a renderer is already registered for the type.
    pub fn set_activity_row<F, Fut>(&mut self, entryable_type: &str, render: F)
    where
        F: Fn(AppState, ActivityRowContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        assert!(
            !self.activity_rows.contains_key(entryable_type),
            "the activity row renderer for {entryable_type} is already filled"
        );
        self.activity_rows.insert(
            entryable_type.to_string(),
            Arc::new(move |s, c| Box::pin(render(s, c))),
        );
    }

    /// The activity row of an entry whose type a renderer owns, or `None` when none does.
    pub async fn render_activity_row(
        &self,
        state: AppState,
        entryable_type: &str,
        context: ActivityRowContext,
    ) -> Option<anyhow::Result<String>> {
        match self.activity_rows.get(entryable_type) {
            Some(render) => Some(render(state, context).await),
            None => None,
        }
    }

    /// Registers the investment engine (WS-24), which the balance sync calls for the non-cash part
    /// of an account's balance.
    ///
    /// # Panics
    /// If one is already registered.
    pub fn set_holdings_materializer<F, Fut>(&mut self, materialize: F)
    where
        F: Fn(AppState, HoldingsRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<HoldingsValues>> + Send + 'static,
    {
        assert!(
            self.holdings_materializer.is_none(),
            "the holdings materializer is already registered"
        );
        self.holdings_materializer = Some(Arc::new(move |s, r| Box::pin(materialize(s, r))));
    }

    /// Registers the market data import (WS-30) that an account sync runs before its balances:
    /// Sure's `Account::Syncer#import_market_data`.
    ///
    /// # Panics
    /// If one is already registered.
    pub fn set_market_data_importer<F, Fut>(&mut self, import: F)
    where
        F: Fn(AppState, MarketDataRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        assert!(
            self.market_data_importer.is_none(),
            "the market data importer is already registered"
        );
        self.market_data_importer = Some(Arc::new(move |s, r| Box::pin(import(s, r))));
    }

    /// Imports the account's exchange rates and prices, or `None` when no importer is registered.
    pub async fn import_market_data(
        &self,
        state: AppState,
        request: MarketDataRequest,
    ) -> Option<anyhow::Result<()>> {
        match &self.market_data_importer {
            Some(import) => Some(import(state, request).await),
            None => None,
        }
    }

    /// Fills the balance chart card's body for an accountable type (WS-25's loan balance chart). A
    /// renderer returns `None` to leave the card as every account has it, the time-series chart.
    ///
    /// # Panics
    /// If a renderer is already registered for the type.
    pub fn set_account_chart_body<F, Fut>(&mut self, kind: AccountableType, render: F)
    where
        F: Fn(AppState, AccountChartContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Option<AccountChartBody>>> + Send + 'static,
    {
        assert!(
            !self.account_chart_bodies.contains_key(&kind),
            "the account chart body for {kind:?} is already filled"
        );
        self.account_chart_bodies
            .insert(kind, Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// The chart body of an accountable type's account, or `None` when no renderer owns the card.
    pub async fn render_account_chart_body(
        &self,
        state: AppState,
        kind: AccountableType,
        context: AccountChartContext,
    ) -> anyhow::Result<Option<AccountChartBody>> {
        match self.account_chart_bodies.get(&kind) {
            Some(render) => render(state, context).await,
            None => Ok(None),
        }
    }

    /// Registers a provider item type with the sync engine: `syncable` lists a family's items that
    /// a family sync starts (Sure's `<item>s.syncable`), and `perform` runs one item's sync.
    ///
    /// # Panics
    /// If the syncable type is already registered.
    pub fn add_provider_item<L, LFut, P, PFut>(
        &mut self,
        kind: ProviderItemKind,
        syncable: L,
        perform: P,
    ) where
        L: Fn(AppState, Uuid) -> LFut + Send + Sync + 'static,
        LFut: Future<Output = anyhow::Result<Vec<Uuid>>> + Send + 'static,
        P: Fn(AppState, ItemSyncRequest) -> PFut + Send + Sync + 'static,
        PFut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        assert!(
            self.provider_item(kind.syncable_type).is_none(),
            "the provider item {} is already registered",
            kind.syncable_type
        );
        self.provider_items.push(ProviderItemSyncer {
            kind,
            syncable: Arc::new(move |s, f| Box::pin(syncable(s, f))),
            perform: Arc::new(move |s, r| Box::pin(perform(s, r))),
        });
    }

    /// The registered provider item types, in registration order.
    pub fn provider_items(&self) -> &[ProviderItemSyncer] {
        &self.provider_items
    }

    /// The provider item type registered for a `syncs.syncable_type`.
    pub fn provider_item(&self, syncable_type: &str) -> Option<&ProviderItemSyncer> {
        self.provider_items
            .iter()
            .find(|item| item.kind.syncable_type == syncable_type)
    }

    /// Adds a provider's connection cards to the accounts page.
    pub fn add_provider_cards<F, Fut>(&mut self, render: F)
    where
        F: Fn(AppState, FamilyContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<Vec<ProviderCard>>> + Send + 'static,
    {
        self.provider_cards
            .push(Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// Every registered provider's cards for the family, in registration order; one result per
    /// provider, so a failing one leaves the others.
    pub async fn render_provider_cards(
        &self,
        state: &AppState,
        context: FamilyContext,
    ) -> Vec<anyhow::Result<Vec<ProviderCard>>> {
        let mut rendered = Vec::new();
        for render in &self.provider_cards {
            rendered.push(render(state.clone(), context.clone()).await);
        }
        rendered
    }

    /// Adds a section to the profile page, shown between the profile form and the danger zone:
    /// the household members and invitations of WS-43.
    pub fn add_profile_section<F, Fut>(&mut self, render: F)
    where
        F: Fn(AppState, ProfileContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        self.profile_sections
            .push(Arc::new(move |s, c| Box::pin(render(s, c))));
    }

    /// Each profile section's HTML, in registration order.
    pub async fn render_profile_sections(
        &self,
        state: &AppState,
        context: &ProfileContext,
    ) -> Vec<anyhow::Result<String>> {
        let mut rendered = Vec::new();
        for render in &self.profile_sections {
            rendered.push(render(state.clone(), context.clone()).await);
        }
        rendered
    }

    /// Adds a provider's balance override, run after an account's balances are materialized.
    pub fn add_balance_override<F, Fut>(&mut self, apply: F)
    where
        F: Fn(AppState, BalanceOverrideRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.balance_overrides.push(handler(apply));
    }

    /// Runs every balance override in registration order and returns their errors.
    pub async fn apply_balance_overrides(
        &self,
        state: &AppState,
        request: BalanceOverrideRequest,
    ) -> Vec<anyhow::Error> {
        fire(&self.balance_overrides, state, request).await
    }

    /// The holdings values, or `None` when no materializer is registered (the non-cash part is 0).
    pub async fn materialize_holdings(
        &self,
        state: AppState,
        request: HoldingsRequest,
    ) -> Option<anyhow::Result<HoldingsValues>> {
        match &self.holdings_materializer {
            Some(materialize) => Some(materialize(state, request).await),
            None => None,
        }
    }
}
