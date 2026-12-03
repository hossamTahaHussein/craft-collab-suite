//! The Assistant in Craft Slides on the web: ChatGPT or Claude reads and edits the open
//! presentation through the MCP tools ([`deckcraft_mcp`]), run on the live app through its
//! control methods. A request is one Undo step (outside co-editing: a co-edited presentation
//! undoes command by command). The pane, the providers and the loop are the suite's
//! (`craft_assistant`); the rules for slides are [`guard`]'s.
//!
//! Web only: the page gives the transport ([`crate::Services::assistant`]).

use std::sync::Arc;

use craft_assistant::pane::{self, QuickAction};
use craft_assistant::{AppKind, AssistantUi, CallCx, Called, PermissionKind, ToolCall, Workspace};
use deckcraft_engine::model::Presentation;
use deckcraft_mcp::Backend;
use serde_json::{Value, json};

use crate::SlideApp;
use craft::automation::control::{ControlRequest, Reply};

mod guard;

/// The MCP tools the model gets: the open presentation only. No files, local media, pointer,
/// keys, screenshots or renders.
const TOOLS: &[&str] = &[
    "inspect_document",
    "inspect_slide",
    "go_to_slide",
    "add_slide",
    "add_shape",
    "add_text_box",
    "set_text",
    "insert_table",
    "insert_chart",
    "select",
    "list_commands",
    "run_command",
    "batch",
];

const QUICK: &[QuickAction] = &[
    QuickAction { label: "Create a deck", prompt: "Help me create a presentation: ask me what it is about and who it is for, then add the slides." },
    QuickAction { label: "Rewrite this slide", prompt: "Rewrite the text on the current slide so it is clear and short. Keep its meaning." },
    QuickAction { label: "Add speaker notes", prompt: "Write speaker notes for the current slide from what it shows." },
    QuickAction { label: "Summarize the deck", prompt: "Summarize this presentation in a few sentences. Don't change it." },
];

const NOT_HERE: &str = "The Assistant is available in Craft Slides on the web.";
const WAITING: &str = "Waiting for the user's permission.";
/// Longest text quoted from one shape of the current slide.
const SHAPE_TEXT: usize = 300;

/// The pane and the request it runs.
pub struct State {
    pub ui: AssistantUi,
    /// The window's context, from the last frame: `ui.assistant` run as a command has none.
    ctx: Option<egui::Context>,
    /// After the assistant's last edit: the document, its Undo depth and its presentation.
    mark: Option<(u64, usize, Arc<Presentation>)>,
    /// Whether the pane was open after the last frame's [`sync_pane`].
    shown: bool,
}

impl Default for State {
    /// With the settings stored in this browser.
    fn default() -> Self {
        State { ui: AssistantUi::new(), ctx: None, mark: None, shown: false }
    }
}

/// The open presentation as the agent sees it.
pub(crate) struct SlidesWorkspace<'a> {
    pub app: &'a mut SlideApp,
    pub ctx: &'a egui::Context,
}

/// The app's control methods, limited to what the assistant may do.
struct Local<'a, 'b> {
    ws: &'a mut SlidesWorkspace<'b>,
    cx: &'a CallCx,
    read: bool,
    need: Option<(PermissionKind, String)>,
}

impl Local<'_, '_> {
    fn control(&mut self, method: &str, p: &Value) -> Result<Value, String> {
        let (req, _reply) = ControlRequest::new(method, p.clone());
        match crate::control::handle(self.ws.app, self.ws.ctx, &req) {
            Reply::Done(v) if v["ok"] == true => Ok(v["result"].clone()),
            Reply::Done(v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
            _ => Err("not available to the assistant".into()),
        }
    }

    fn execute(&mut self, p: &Value) -> Result<Value, String> {
        let id = p.get("command").and_then(Value::as_str).ok_or("missing `command`")?;
        if guard::blocked(id) {
            return Err(format!("`{id}` isn't available to the assistant"));
        }
        if !guard::mutates(id) {
            let r = self.control("engine.execute", p);
            self.read |= r.is_ok();
            return r;
        }
        if !self.cx.read {
            return Err(guard::READ_FIRST.into());
        }
        if self.ws.app.session.read_only().0 {
            return Err(guard::READ_ONLY.into());
        }
        let params = p.get("params").cloned().unwrap_or(json!({}));
        if let Some(why) = guard::removal(&self.ws.app.session, id, &params)
            && !self.cx.allows(PermissionKind::Delete)
        {
            self.need.get_or_insert((PermissionKind::Delete, why));
            return Err(WAITING.into());
        }
        self.control("engine.execute", p)
    }
}

impl Backend for Local<'_, '_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if self.need.is_some() {
            return Err(WAITING.into());
        }
        match method {
            "engine.execute" => self.execute(&params),
            "engine.commands" => self.control(method, &params).map(|v| match v {
                Value::Array(all) => Value::Array(all.into_iter().filter(|c| c["id"].as_str().is_some_and(|id| !guard::blocked(id))).collect()),
                v => v,
            }),
            "document.inspect" => {
                let r = self.control(method, &params);
                self.read |= r.is_ok();
                r
            }
            m => Err(format!("`{m}` isn't available to the assistant")),
        }
    }
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "assistant".into()
    }
}

impl SlidesWorkspace<'_> {
    fn now(&self) -> Option<(u64, usize, Arc<Presentation>)> {
        self.app.session.active().map(|d| (d.uid, d.history.undo.len(), d.doc.clone()))
    }

    /// Fold the Undo steps this call made into one, and into the assistant's step before it when
    /// nobody edited in between. Co-editing keeps its own history, command by command.
    fn join_steps(&mut self, before: Option<(u64, usize, Arc<Presentation>)>) {
        let Some((uid, len, doc)) = before else { return };
        let mark = self.app.assistant.mark.take();
        let collab = self.app.session.collab();
        let Some(d) = self.app.session.active_mut().filter(|d| d.uid == uid) else { return };
        if Arc::ptr_eq(&d.doc, &doc) || collab {
            self.app.assistant.mark = mark;
            return;
        }
        let ours = mark.filter(|(u, l, p)| *u == uid && *l == len && Arc::ptr_eq(p, &doc) && *l > 0);
        let base = ours.map_or(len, |(_, l, _)| l - 1);
        if d.history.undo.len() > base + 1 {
            d.history.undo.truncate(base + 1);
        }
        if let Some(step) = d.history.undo.get_mut(base) {
            step.label = "Assistant".into();
        }
        self.app.assistant.mark = Some((uid, d.history.undo.len(), d.doc.clone()));
    }
}

impl Workspace for SlidesWorkspace<'_> {
    fn app(&self) -> AppKind {
        AppKind::Slides
    }

    fn tools(&self) -> Vec<Value> {
        deckcraft_mcp::tool_definitions().into_iter().filter(|t| t["name"].as_str().is_some_and(|n| TOOLS.contains(&n))).collect()
    }

    fn call(&mut self, call: &ToolCall, cx: &CallCx) -> Called {
        let before = self.now();
        let mut local = Local { ws: self, cx, read: false, need: None };
        let result = deckcraft_mcp::call_tool(&mut local, &call.name, &call.args);
        let (read, need) = (local.read, local.need);
        if let Some((kind, description)) = need {
            self.join_steps(before);
            return Called::Ask { kind, description };
        }
        let edited = self.now().zip(before.as_ref()).is_some_and(|(n, b)| !Arc::ptr_eq(&n.2, &b.2));
        self.join_steps(before);
        let text: Vec<&str> = result.content.iter().filter_map(|b| b["text"].as_str()).collect();
        Called::Done { text: text.join("\n"), is_error: result.is_error, read, edited }
    }

    fn context(&self) -> Option<String> {
        let d = self.app.session.active()?;
        let mut lines = vec![format!("On slide {} of {}.", d.selection.slide + 1, d.doc.slides.len())];
        for s in d.current_slide()?.shapes.iter() {
            let Some(text) = s.text.as_ref().map(|t| t.text()).filter(|t| !t.trim().is_empty()) else { continue };
            let selected = if d.selection.shapes.contains(&s.id) { " (selected)" } else { "" };
            lines.push(format!("{}{selected}: {}", s.name, craft_assistant::clip(&text, SHAPE_TEXT)));
        }
        Some(lines.join("\n"))
    }

    fn begin(&mut self, _author: &str) {
        // Edits are the person's own here, one Undo step.
        self.app.assistant.mark = None;
    }

    fn end(&mut self) {
        self.app.assistant.mark = None;
    }
}

/// The page gave a transport (the web).
pub fn available(app: &SlideApp) -> bool {
    app.services.assistant.is_some()
}

/// Runs `f` with the pane state and the workspace, if there is a transport.
fn with<R>(
    app: &mut SlideApp,
    ctx: &egui::Context,
    f: impl FnOnce(&mut AssistantUi, &mut SlidesWorkspace, &craft_assistant::Http) -> R,
) -> Option<R> {
    let http = app.services.assistant.take()?;
    let mut ui = std::mem::take(&mut app.assistant.ui);
    let r = f(&mut ui, &mut SlidesWorkspace { app, ctx }, &*http);
    app.assistant.ui = ui;
    app.services.assistant = Some(http);
    Some(r)
}

/// The Assistant's task pane id (`view.pane`).
pub(crate) const PANE: &str = "assistant";

/// The Assistant is a task pane in the one slot at the end of the window, as Copilot is in
/// PowerPoint: opening it (the button, `ui.assistant`) puts it in the slot, another pane taking
/// the slot or the slot's close button closes it.
pub(crate) fn sync_pane(app: &mut SlideApp) {
    let in_slot = app.ui.pane.as_deref() == Some(PANE);
    if !available(app) {
        app.assistant.ui.open = false;
        if in_slot {
            app.ui.pane = None;
        }
    } else if app.assistant.ui.open != app.assistant.shown {
        // The Assistant's own state changed since the last frame.
        if app.assistant.ui.open {
            app.ui.pane = Some(PANE.to_string());
        } else if in_slot {
            app.ui.pane = None;
        }
    } else if in_slot != app.assistant.ui.open {
        app.assistant.ui.open = in_slot;
    }
    app.assistant.shown = app.assistant.ui.open;
}

/// Every frame: take in what arrived (also with the pane closed).
pub fn poll(app: &mut SlideApp, ctx: &egui::Context) {
    if app.assistant.ctx.is_none() {
        app.assistant.ctx = Some(ctx.clone());
    }
    sync_pane(app);
    if with(app, ctx, |ui, ws, http| pane::poll(ui, ws, http)) == Some(true) {
        ctx.request_repaint();
    }
}

/// Ask (tests).
#[cfg(test)]
pub(crate) fn ask(app: &mut SlideApp, ctx: &egui::Context, text: &str) -> Result<(), String> {
    with(app, ctx, |ui, ws, http| ui.agent.ask(text, &ui.settings.clone(), ws, http)).unwrap_or(Err(NOT_HERE.into()))
}

/// Answer a permission prompt (tests).
#[cfg(test)]
pub(crate) fn decide(app: &mut SlideApp, ctx: &egui::Context, d: craft_assistant::Decision) {
    with(app, ctx, |ui, ws, http| ui.agent.decide(d, ws, http));
}

/// The pane's body, in the Assistant task pane ([`PANE`]), which has the title and close button.
pub fn show(app: &mut SlideApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let tr = |s: &str| crate::i18n::tr(s).to_string();
    with(app, &ctx, |st, ws, http| pane::show_hosted(ui, st, ws, http, &tr, QUICK));
}

/// `ui.assistant` {open?, ask?, stop?, clear?}: see [`pane::command`].
pub(crate) fn command(app: &mut SlideApp, ctx: Option<&egui::Context>, p: &Value) -> Result<Value, String> {
    let ctx = ctx.cloned().or_else(|| app.assistant.ctx.clone()).unwrap_or_default();
    let r = with(app, &ctx, |ui, ws, http| pane::command(ui, ws, http, p)).unwrap_or(Err(NOT_HERE.into()));
    sync_pane(app);
    r
}

#[cfg(test)]
mod tests;
