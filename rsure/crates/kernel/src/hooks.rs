//! In-process events (`EntryChanged`, `AccountSynced`, `FamilySynced`) and the slots
//! feature crates fill at start-up (`AccountTabs`, `LayoutSlots`, `HoldingsMaterializer`).

/// Everything feature crates register through `register_hooks`.
#[derive(Default)]
pub struct Hooks {}
