//! Sure's `Transfer::PendingMatch`: a pending transfer match seen from one of its legs, with the
//! other leg and how much of it a viewer may be shown. The other leg's account is named only to a
//! viewer who can see it, and the transfer is linked only then, as its page needs access to both
//! legs.

use std::collections::HashSet;

use kernel::models::{Account, Entry};
use uuid::Uuid;

use crate::model::TransferView;

#[derive(Debug, Clone)]
pub struct PendingMatch {
    transfer: TransferView,
    transaction_id: Uuid,
    visible_account_ids: HashSet<Uuid>,
}

impl PendingMatch {
    /// The match seen from the leg `transaction_id`. `None` when that transaction is not a leg of
    /// the transfer.
    pub fn new(
        transfer: TransferView,
        transaction_id: Uuid,
        visible_account_ids: &[Uuid],
    ) -> Option<Self> {
        let is_leg = transfer
            .inflow
            .as_ref()
            .is_some_and(|leg| leg.transaction.id == transaction_id)
            || transfer
                .outflow
                .as_ref()
                .is_some_and(|leg| leg.transaction.id == transaction_id);
        is_leg.then(|| Self {
            transfer,
            transaction_id,
            visible_account_ids: visible_account_ids.iter().copied().collect(),
        })
    }

    /// The transfer this match belongs to.
    pub fn transfer(&self) -> &TransferView {
        &self.transfer
    }

    /// Sure's `counterpart_entry`: the other leg's entry.
    pub fn counterpart_entry(&self) -> Option<&Entry> {
        if self.is_outflow_leg() {
            self.transfer.inflow.as_ref().map(|leg| &leg.entry)
        } else {
            self.transfer.outflow.as_ref().map(|leg| &leg.entry)
        }
    }

    /// Sure's `counterpart_account`: the other leg's account.
    pub fn counterpart_account(&self) -> Option<&Account> {
        if self.is_outflow_leg() {
            self.transfer.to_account()
        } else {
            self.transfer.from_account()
        }
    }

    /// Whether the viewer can see the other leg's account.
    pub fn counterpart_visible(&self) -> bool {
        self.counterpart_account()
            .is_some_and(|account| self.visible_account_ids.contains(&account.id))
    }

    /// A leg whose kind already makes its row open the transfer needs no second link to it.
    pub fn links_to_transfer(&self) -> bool {
        self.counterpart_visible() && !self.transaction_is_transfer()
    }

    fn is_outflow_leg(&self) -> bool {
        self.transfer
            .outflow
            .as_ref()
            .is_some_and(|leg| leg.transaction.id == self.transaction_id)
    }

    fn transaction_is_transfer(&self) -> bool {
        self.transfer
            .inflow
            .iter()
            .chain(self.transfer.outflow.iter())
            .find(|leg| leg.transaction.id == self.transaction_id)
            .is_some_and(|leg| leg.transaction.kind.is_transfer())
    }
}
