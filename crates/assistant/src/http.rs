//! How a request reaches the provider: the host's transport sends it and hands the reply back
//! piece by piece on a channel, so the UI thread never waits. In the browser that is
//! [`crate::web::http`]; tests use [`crate::fake::Scripted`].

use std::sync::mpsc::Receiver;

use crate::wire::HttpRequest;

/// What the transport reports about one request, in order: any number of `Chunk`s, then `Done`
/// or `Failed`. Dropping the receiver cancels the request.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The next bytes of a successful (2xx) response body.
    Chunk(Vec<u8>),
    /// The body is complete.
    Done,
    /// A network error, or a non-2xx status with the provider's message ("HTTP 401: …").
    Failed(String),
}

/// Sends a request; its events arrive on the returned channel.
pub type Http = dyn Fn(HttpRequest) -> Receiver<Event>;
