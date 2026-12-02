//! The two providers and the user's settings for them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The wire format a provider speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Protocol {
    /// Anthropic Messages API (`POST {base}/messages`).
    Anthropic,
    /// OpenAI Chat Completions (`POST {base}/chat/completions`).
    OpenAi,
}

pub struct Preset {
    pub id: &'static str,
    /// The name people know it by, also the author name of its edits ("Claude (model)").
    pub name: &'static str,
    pub protocol: Protocol,
    pub base_url: &'static str,
    /// Suggested model; the user can pick or type any other. Model names go stale: update here.
    pub model: &'static str,
}

/// The first is the default.
pub const PRESETS: &[Preset] = &[
    Preset { id: "chatgpt", name: "ChatGPT", protocol: Protocol::OpenAi, base_url: "https://api.openai.com/v1", model: "gpt-5" },
    Preset { id: "claude", name: "Claude", protocol: Protocol::Anthropic, base_url: "https://api.anthropic.com/v1", model: "claude-sonnet-5-5" },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// What the user set for one provider; an empty model falls back to the preset's. No `Debug`: it
/// holds the API key, which must never reach a log.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderSettings {
    pub api_key: String,
    pub model: String,
}

/// The assistant's settings: kept in the browser only (`store`).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The chosen preset id.
    pub provider: String,
    pub providers: BTreeMap<String, ProviderSettings>,
}

/// Everything one request needs. No `Debug`: it holds the key.
#[derive(Clone)]
pub struct Endpoint {
    pub protocol: Protocol,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// The provider's name ("ChatGPT", "Claude").
    pub name: &'static str,
}

impl Settings {
    /// The chosen provider's id (the first preset when none is chosen yet).
    pub fn provider_id(&self) -> &str {
        match preset(&self.provider) {
            Some(p) => p.id,
            None => PRESETS.first().map_or("chatgpt", |p| p.id),
        }
    }

    /// The chosen preset.
    pub fn preset(&self) -> Option<&'static Preset> {
        preset(self.provider_id())
    }

    /// The chosen provider's settings, created on first use.
    pub fn current_mut(&mut self) -> &mut ProviderSettings {
        let id = self.provider_id().to_string();
        self.providers.entry(id).or_default()
    }

    /// The chosen provider's settings as they are.
    pub fn current(&self) -> ProviderSettings {
        self.providers.get(self.provider_id()).cloned().unwrap_or_default()
    }

    /// The endpoint to call, or why the settings aren't usable yet.
    pub fn endpoint(&self) -> Result<Endpoint, String> {
        self.connection()
    }

    /// The provider with the user's key (enough to list its models).
    pub fn connection(&self) -> Result<Endpoint, String> {
        let p = self.preset().ok_or("unknown provider")?;
        let user = self.current();
        let model = user.model.trim();
        let ep = Endpoint {
            protocol: p.protocol,
            base_url: p.base_url.to_string(),
            model: if model.is_empty() { p.model.to_string() } else { model.to_string() },
            api_key: user.api_key.trim().to_string(),
            name: p.name,
        };
        if ep.api_key.is_empty() {
            return Err(format!("Add your {} API key in the assistant's settings.", p.name));
        }
        Ok(ep)
    }
}
