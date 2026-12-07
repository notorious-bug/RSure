//! Design-system components: Sure's `DS::*` ViewComponents as Rust structs with askama templates.
//! Each component has a builder-style constructor and `render() -> Html`.

pub mod alert;
pub mod button;
mod buttonish;
pub mod link;
pub mod pill;
pub mod progress_ring;
pub mod simple;
