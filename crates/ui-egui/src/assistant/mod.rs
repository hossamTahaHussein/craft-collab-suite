//! The Assistant in Craft Docs on the web: ChatGPT or Claude edits the open document through
//! the MCP tools ([`wordcraft_mcp::tools`]), every edit a tracked change by "Claude (model)" or
//! "ChatGPT (model)", one request one Undo step. The pane, the providers and the loop are the
//! suite's (`craft_assistant`); the rules for a word processor are [`guard`]'s.
//!
//! Web only: the page gives the transport ([`crate::Services::assistant`]). Without it (the
//! desktop) there is no button, no pane and `ui.assistant` is refused.

use craft_assistant::pane::{self, AssistantUi, QuickAction};
use craft_assistant::{AppKind, CallCx, Called, Entry, ToolCall, Workspace};
use serde_json::{Value, json};
use wordcraft_engine::Session;

use crate::WordApp;

pub(crate) mod guard;

use guard::{Guard, Local, Scope, measure, take_back};

/// The MCP tools the model gets: the open document only. No opening, saving, other documents,
/// clicks or keys.
const TOOLS: &[&str] = &["list_commands", "execute", "batch", "type_text", "select_text", "get_text", "inspect_document"];

const QUICK: &[QuickAction] = &[
    QuickAction { label: "Rewrite", prompt: "Rewrite the selected text so it reads more clearly. Keep its meaning and its language." },
    QuickAction { label: "Make it shorter", prompt: "Make the selected text shorter without losing what it says." },
    QuickAction { label: "Summarize", prompt: "Summarize this document in a short paragraph. Don't change the document." },
    QuickAction { label: "Draft", prompt: "Help me draft text at the caret: ask me what it should say, then write it." },
];

const NOT_HERE: &str = "The Assistant is available in Craft Docs on the web.";

/// The pane and the request it runs.
#[derive(Default)]
pub struct State {
    pub ui: AssistantUi,
    run: DocsRun,
}

/// What a request keeps between frames: the user's own settings, put back when it ends, and the
/// guard's state.
#[derive(Default)]
pub(crate) struct DocsRun {
    saved: Option<(String, bool)>,
    guard: Guard,
}

/// The open document as the agent sees it.
pub(crate) struct DocsWorkspace<'a> {
    pub session: &'a mut Session,
    pub run: &'a mut DocsRun,
}

impl Workspace for DocsWorkspace<'_> {
    fn app(&self) -> AppKind {
        AppKind::Docs
    }

    fn tools(&self) -> Vec<Value> {
        let Value::Array(all) = wordcraft_mcp::tools::tool_definitions() else { return vec![] };
        all.into_iter()
            .filter(|t| t.get("name").and_then(Value::as_str).is_some_and(|n| TOOLS.contains(&n)))
            .map(|mut t| {
                // Only the open document: no `doc` to address another.
                if let Some(p) = t.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
                    p.remove("doc");
                }
                t
            })
            .collect()
    }

    fn call(&mut self, call: &ToolCall, cx: &CallCx) -> Called {
        let saved = self.run.guard.clone();
        let snap = self.session.edit_snapshot();
        let rev0 = self.session.rev();
        self.run.guard.read = false;
        let result =
            wordcraft_mcp::tools::call_tool(&mut Local { session: &mut *self.session, guard: &mut self.run.guard, cx }, &call.name, &call.args);
        if let Some((kind, description)) = self.run.guard.need.take() {
            // Take the whole call back (a batch's earlier commands too); allowed, it runs again
            // from the same state.
            self.run.guard = saved;
            take_back(self.session, &mut self.run.guard.last_rev, snap, rev0);
            return Called::Ask { kind, description };
        }
        let text: Vec<&str> = result.content.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect();
        Called::Done { text: text.join("\n"), is_error: result.is_error, read: self.run.guard.read, edited: self.session.rev() != rev0 }
    }

    fn context(&self) -> Option<String> {
        (!self.session.sel.is_collapsed()).then(|| self.session.selected_text())
    }

    fn begin(&mut self, author: &str) {
        let s = &mut *self.session;
        let user = std::mem::replace(&mut s.author, author.to_string());
        let tracking = std::mem::replace(&mut s.doc.settings.track_changes, true);
        self.run.saved = Some((user, tracking));
        self.run.guard = Guard { scope: Scope::of(s), base_total: measure(&s.doc, author).total(), ..Default::default() };
        // The assistant's first typing must not join the user's.
        s.close_typing();
    }

    fn end(&mut self) {
        if let Some((author, tracking)) = self.run.saved.take() {
            self.session.author = author;
            self.session.doc.settings.track_changes = tracking;
        }
        // The user's next typing must not join the assistant's.
        self.session.close_typing();
    }
}

/// The page gave a transport (the web).
pub fn available(app: &WordApp) -> bool {
    app.services.assistant.is_some()
}

/// While a request runs, the user's own name (the session's author is the model's then).
pub(crate) fn user_author(app: &WordApp) -> Option<&str> {
    app.assistant.run.saved.as_ref().map(|(a, _)| a.as_str())
}

/// Every frame: take in what arrived (also with the pane closed).
pub fn poll(app: &mut WordApp, ctx: &egui::Context) {
    let WordApp { session, assistant, services, .. } = app;
    let Some(http) = services.assistant.as_deref() else { return };
    if pane::poll(&mut assistant.ui, &mut DocsWorkspace { session, run: &mut assistant.run }, http) {
        ctx.request_repaint();
    }
}

fn tr(s: &str) -> String {
    crate::i18n::t(s).to_string()
}

/// The pane, on the right of the document, when open.
pub fn show(app: &mut WordApp, ui: &mut egui::Ui) {
    if !app.assistant.ui.open || !available(app) {
        return;
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    let WordApp { session, assistant, services, .. } = app;
    let Some(http) = services.assistant.as_deref() else { return };
    egui::Panel::right("assistant_pane")
        .default_size(340.0)
        .resizable(true)
        .frame(egui::Frame::NONE.fill(t.panel).inner_margin(10).stroke(egui::Stroke::new(1.0, t.border)))
        .show(ui, |ui| pane::show(ui, &mut assistant.ui, &mut DocsWorkspace { session, run: &mut assistant.run }, http, &tr, QUICK));
}

/// `ui.assistant` {open?, ask?, stop?, clear?}: open or close the pane (a toggle without
/// params), ask, stop, start a new chat; answers what the pane shows, never the settings.
pub(crate) fn command(app: &mut WordApp, p: &Value) -> Result<Value, String> {
    if !available(app) {
        return Err(NOT_HERE.into());
    }
    let has = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let WordApp { session, assistant, services, .. } = app;
    let http = services.assistant.as_deref().ok_or(NOT_HERE)?;
    let ui = &mut assistant.ui;
    let mut ws = DocsWorkspace { session, run: &mut assistant.run };
    match p.get("open").and_then(Value::as_bool) {
        Some(open) => ui.open = open,
        None if !["ask", "stop", "clear"].iter().any(|k| has(k)) => ui.open = !ui.open,
        None => {}
    }
    if p.get("clear").and_then(Value::as_bool) == Some(true) {
        ui.agent.clear(&mut ws);
    }
    if p.get("stop").and_then(Value::as_bool) == Some(true) {
        ui.agent.stop(&mut ws);
    }
    if let Some(text) = p.get("ask").and_then(Value::as_str) {
        ui.open = true;
        ui.agent.ask(text, &ui.settings, &mut ws, http)?;
    }
    Ok(state(ui))
}

/// What the pane shows, as JSON (no settings, no key).
pub(crate) fn state(ui: &AssistantUi) -> Value {
    let log: Vec<Value> = ui
        .agent
        .log
        .iter()
        .map(|e| match e {
            Entry::User(t) => json!({"kind": "user", "text": t}),
            Entry::Assistant(t) => json!({"kind": "assistant", "text": t}),
            Entry::Action { label, detail, ok } => json!({"kind": "action", "label": label, "detail": detail, "ok": ok}),
            Entry::Error(t) => json!({"kind": "error", "text": t}),
            Entry::Question { question, options } => json!({"kind": "question", "text": question, "options": options}),
            Entry::Permission { description, granted, .. } => json!({"kind": "permission", "text": description, "granted": granted}),
        })
        .collect();
    json!({"open": ui.open, "busy": ui.agent.busy(), "waiting": ui.agent.pending().is_some(), "log": log})
}

#[cfg(test)]
mod tests;
