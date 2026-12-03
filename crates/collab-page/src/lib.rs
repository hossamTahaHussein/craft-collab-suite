//! The suite's own messages between an editor on the web and the page that frames it
//! (`?host=parent`, the embed SDK `craft-collab-embed`), beside the host messages craft-libs'
//! `craft-web-host` carries (`ready`, `open`, `save`, `dirty`, `failed`). Each editor uses its
//! own prefix (`wordcraft`, `gridcraft`, `deckcraft`):
//!
//! - `<prefix>:call` (from the page): `{ id, method, params }`, a JavaScript API call; answered
//!   with `<prefix>:result` `{ id, ok: true, result }` (with `name` and `bytes`, a transferred
//!   `ArrayBuffer`, for a file) or `{ id, ok: false, error }`.
//! - `<prefix>:event` (to the page): `{ event, detail }`, what changed this frame.
//! - `<prefix>:collab` (both ways, co-editing): `{ msg }`, one relay message as a JSON string;
//!   the page carries them to and from the relay.
//! - `<prefix>:collab.status` (to the page): `{ pending, rev, people }` when any of them changes.
//!
//! Only the same-origin parent is heard and answered. Outside the browser the crate is empty.

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::PageChannel;

/// A JavaScript API call from the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// The page's id for the call, echoed in the result.
    pub id: f64,
    pub method: String,
    /// `{}` when the page sent none; `null` for anything but an object, which the call refuses.
    pub params: serde_json::Value,
}

/// A call's answer: its result, and a file (name and bytes) when the call returns one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub result: serde_json::Value,
    pub file: Option<(String, Vec<u8>)>,
}
