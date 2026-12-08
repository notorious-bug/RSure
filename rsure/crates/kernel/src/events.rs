//! Turbo Streams over Server-Sent Events, replacing ActionCable.
//!
//! A page renders `<turbo-stream-source src="/streams/{signed}">` with [`turbo_stream_source`];
//! Turbo opens an `EventSource` on that URL and applies every message as a Turbo Stream.
//! [`Events::publish`] sends HTML to every connection subscribed to the stream. The name in the
//! URL is signed with the secret key base, which is what authorizes a subscription, as with
//! Turbo's signed stream names in Sure.

use std::convert::Infallible;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::Stream;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::AppState;

/// The Turbo Stream every page of a family subscribes to (`turbo_stream_from Current.family`).
/// Broadcasters publish to this name.
pub fn family_stream(family_id: uuid::Uuid) -> String {
    format!("family:{family_id}")
}

/// Messages a slow subscriber may fall behind by before it starts missing some.
const CAPACITY: usize = 256;

#[derive(Debug, Clone)]
struct Message {
    stream: String,
    html: String,
}

/// Handle to the in-process broadcast channel that feeds `GET /streams/{signed_stream}`.
#[derive(Clone)]
pub struct Events {
    sender: broadcast::Sender<Message>,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            sender: broadcast::channel(CAPACITY).0,
        }
    }
}

impl Events {
    /// Sends Turbo Stream HTML to every connection subscribed to `stream`. Returns how many
    /// connections are open (not how many were interested).
    pub fn publish(&self, stream: &str, html: &str) -> usize {
        self.sender
            .send(Message {
                stream: stream.to_string(),
                html: html.to_string(),
            })
            .unwrap_or(0)
    }

    fn subscribe(&self, stream: String) -> impl Stream<Item = Result<Event, Infallible>> + use<> {
        BroadcastStream::new(self.sender.subscribe()).filter_map(move |message| match message {
            Ok(message) if message.stream == stream => {
                Some(Ok(Event::default().data(message.html)))
            }
            // A subscriber that fell behind misses messages; Turbo pages catch up on reload.
            _ => None,
        })
    }
}

fn mac(secret_key_base: &str, stream: &str) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret_key_base.as_bytes())
        .expect("any key length");
    mac.update(b"turbo-stream:");
    mac.update(stream.as_bytes());
    mac
}

/// The URL-safe signed form of a stream name, as it appears in `/streams/{signed_stream}`.
pub fn signed_stream_name(secret_key_base: &str, stream: &str) -> String {
    let signature = mac(secret_key_base, stream).finalize().into_bytes();
    format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(stream),
        URL_SAFE_NO_PAD.encode(signature)
    )
}

/// The stream name inside a signed one, if the signature is genuine.
pub fn verify_stream_name(secret_key_base: &str, signed: &str) -> Option<String> {
    let (name, signature) = signed.split_once('.')?;
    let stream = String::from_utf8(URL_SAFE_NO_PAD.decode(name).ok()?).ok()?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    mac(secret_key_base, &stream)
        .verify_slice(&signature)
        .ok()
        .map(|()| stream)
}

/// `turbo_stream_from`: the element that subscribes a page to `stream`.
pub fn turbo_stream_source(secret_key_base: &str, stream: &str) -> String {
    format!(
        r#"<turbo-stream-source src="/streams/{}"></turbo-stream-source>"#,
        signed_stream_name(secret_key_base, stream)
    )
}

/// `GET /streams/{signed_stream}`: an event stream of the Turbo Streams published to the stream.
pub async fn stream(State(state): State<AppState>, Path(signed): Path<String>) -> Response {
    let Some(name) = verify_stream_name(&state.config.secret_key_base, &signed) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Sse::new(state.events.subscribe(name))
        .keep_alive(KeepAlive::default())
        .into_response()
}
