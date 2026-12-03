//! Where the settings (and so the user's keys) are kept: the browser's `localStorage` under
//! [`KEY`], shared by the three apps on one site, so a key typed in one works in all. Nothing
//! else ever sees them: not the relay, not the document, not the control channel. Outside the
//! browser (tests) they live in memory for the thread.

use crate::providers::Settings;

/// The `localStorage` key.
pub const KEY: &str = "craft-assistant";

/// The stored settings (default ones when none are stored or they can't be read).
pub fn load() -> Settings {
    read().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Store `s`. Failing to store (private browsing, storage full) keeps them for this visit only.
pub fn save(s: &Settings) {
    if let Ok(t) = serde_json::to_string(s) {
        write(&t);
    }
}

#[cfg(target_arch = "wasm32")]
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

#[cfg(target_arch = "wasm32")]
fn read() -> Option<String> {
    storage()?.get_item(KEY).ok().flatten()
}

#[cfg(target_arch = "wasm32")]
fn write(t: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(KEY, t);
    }
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static MEMORY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
fn read() -> Option<String> {
    MEMORY.with(|m| m.borrow().clone())
}

#[cfg(not(target_arch = "wasm32"))]
fn write(t: &str) {
    MEMORY.with(|m| *m.borrow_mut() = Some(t.to_string()));
}
