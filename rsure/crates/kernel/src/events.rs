//! Turbo Streams over Server-Sent Events, replacing ActionCable.

/// Handle to the in-process broadcast channel that feeds `GET /streams/{signed_stream}`.
#[derive(Clone, Default)]
pub struct Events {}
