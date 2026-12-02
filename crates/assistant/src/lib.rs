//! The suite's AI assistant: ChatGPT and Claude, called from the page with the user's own key.
//!
//! Ported from WordCraft PR #815 (`crates/assistant`, by PabloRaka) and made independent of the
//! app: Craft Docs, Craft Sheets and Craft Slides each give the agent their own MCP tools through
//! a workspace adapter.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod agent;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod http;
pub mod pane;
pub mod providers;
pub mod sse;
pub mod store;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod wire;

pub use agent::{Agent, AppKind, CallCx, Called, Decision, Entry, Pending, PermissionKind, PlanStep, Workspace};
pub use http::{Event, Http};
pub use pane::{AssistantUi, QuickAction, View};
pub use providers::{Endpoint, PRESETS, Preset, Protocol, ProviderSettings, Settings};
pub use wire::{HttpRequest, Method, Msg, Reply, ToolCall, ToolOutput};

/// At most `n` characters, cut at a character boundary.
pub fn clip(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", s.get(..i).unwrap_or("")),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests;
