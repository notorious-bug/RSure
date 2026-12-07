//! Design-system components: Sure's `DS::*` ViewComponents as Rust structs with askama templates.
//! Each component has a builder-style constructor and `render() -> Html`.

pub mod alert;
pub mod button;
mod buttonish;
pub mod controls;
pub mod disclosure;
pub mod link;
pub mod overlays;
pub mod pill;
pub mod progress_ring;
pub mod select;
pub mod simple;
pub mod sparkline;
pub mod table;
