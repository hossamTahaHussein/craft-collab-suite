//! The Assistant pane every app draws in its right-hand panel: the provider and key settings,
//! the chat, the model's plan, its questions and permission prompts, and quick actions.
//!
//! The pane draws with the app's own egui style (its visuals), so it looks like the app it is
//! in. Words are English and go through the host's `tr`. Drawing only collects what was clicked;
//! the agent runs after, on the app's workspace.

use std::sync::mpsc::{Receiver, TryRecvError};

use egui::{Align, Color32, Layout, RichText, Ui, vec2};
use serde_json::{Value, json};

use crate::agent::{Agent, Decision, Entry, Pending, PermissionKind, PlanStep, Workspace};
use crate::http::{Event, Http};
use crate::providers::{PRESETS, Settings};
use crate::store;
use crate::wire::{self, blank_key};

/// A one-click request shown on an empty chat ("Summarize").
pub struct QuickAction {
    pub label: &'static str,
    pub prompt: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Chat,
    Settings,
}

/// The provider's model list, fetched once per provider and key.
#[derive(Default)]
struct Models {
    /// Which provider and key `list` is for. Held in memory only, like the settings.
    of: String,
    list: Vec<String>,
    flight: Option<(Receiver<Event>, Vec<u8>)>,
    error: Option<String>,
}

/// The pane's state; the host keeps one per app window.
pub struct AssistantUi {
    pub open: bool,
    pub agent: Agent,
    pub settings: Settings,
    pub input: String,
    pub view: View,
    models: Models,
}

/// A pane with no settings, read from nowhere: cheap, for swapping the pane out of an app for a
/// moment (`std::mem::take`). Apps start theirs with [`AssistantUi::new`].
impl Default for AssistantUi {
    fn default() -> Self {
        Self::with_settings(Settings::default())
    }
}

/// What a click asked for.
enum Act {
    Ask(String),
    Answer(String),
    Decide(Decision),
    Stop,
    Clear,
}

impl AssistantUi {
    /// The pane with the settings stored in this browser.
    pub fn new() -> Self {
        Self::with_settings(store::load())
    }

    /// The pane with `settings`; it opens on Settings until there is a key.
    pub fn with_settings(settings: Settings) -> Self {
        let view = if settings.endpoint().is_ok() { View::Chat } else { View::Settings };
        AssistantUi { open: false, agent: Agent::default(), settings, input: String::new(), view, models: Models::default() }
    }

    /// The models the provider listed (empty until fetched).
    pub fn models(&self) -> &[String] {
        &self.models.list
    }

    /// Use model `id` with the current provider.
    pub fn pick_model(&mut self, id: &str) {
        self.settings.current_mut().model = id.to_string();
        store::save(&self.settings);
    }

    /// Switch provider; each keeps its own key and model. Without a key, Settings shows.
    pub fn pick_provider(&mut self, id: &str) {
        self.settings.provider = id.to_string();
        store::save(&self.settings);
        if self.settings.endpoint().is_err() {
            self.view = View::Settings;
        }
    }

    fn models_of(&self) -> Option<String> {
        let ep = self.settings.connection().ok()?;
        Some(format!("{}\u{0}{}", self.settings.provider_id(), ep.api_key))
    }
}

/// Take in what arrived for the chat and the model list. Call every frame, also while the pane
/// is closed (a request keeps running). Returns true when something changed.
pub fn poll(st: &mut AssistantUi, ws: &mut dyn Workspace, http: &Http) -> bool {
    let mut changed = st.agent.poll(ws, http);
    if st.open && st.view == View::Settings {
        changed |= poll_models(st, http);
    }
    changed
}

fn poll_models(st: &mut AssistantUi, http: &Http) -> bool {
    let Some(of) = st.models_of() else { return false };
    if st.models.of != of {
        st.models = Models { of, ..Models::default() };
        if let Ok(ep) = st.settings.connection() {
            st.models.flight = Some((http(wire::models_request(&ep)), Vec::new()));
        }
        return true;
    }
    let Some((rx, body)) = st.models.flight.as_mut() else { return false };
    let end = loop {
        match rx.try_recv() {
            Ok(Event::Chunk(b)) => body.extend(b),
            Ok(Event::Done) => break Some(Ok(String::from_utf8_lossy(body).into_owned())),
            Ok(Event::Failed(e)) => break Some(Err(e)),
            Err(TryRecvError::Empty) => break None,
            Err(TryRecvError::Disconnected) => break Some(Err("The request was dropped.".into())),
        }
    };
    let Some(end) = end else { return false };
    st.models.flight = None;
    let key = st.settings.current().api_key;
    match end.and_then(|b| wire::parse_models(&b)) {
        Ok(list) => st.models.list = list,
        Err(e) => st.models.error = Some(blank_key(&e, &key)),
    }
    true
}

/// Draw the pane in `ui` (the host's panel) and do what was clicked.
pub fn show(ui: &mut Ui, st: &mut AssistantUi, ws: &mut dyn Workspace, http: &Http, tr: &dyn Fn(&str) -> String, quick: &[QuickAction]) {
    draw(ui, st, ws, http, tr, quick, false);
}

/// [`show`] in a host's task pane, which has its own title and close button: the pane draws neither.
pub fn show_hosted(ui: &mut Ui, st: &mut AssistantUi, ws: &mut dyn Workspace, http: &Http, tr: &dyn Fn(&str) -> String, quick: &[QuickAction]) {
    draw(ui, st, ws, http, tr, quick, true);
}

fn draw(ui: &mut Ui, st: &mut AssistantUi, ws: &mut dyn Workspace, http: &Http, tr: &dyn Fn(&str) -> String, quick: &[QuickAction], hosted: bool) {
    let act = header(ui, st, tr, hosted);
    let act = act.or(match st.view {
        View::Settings => {
            settings_view(ui, st, tr);
            None
        }
        View::Chat => chat_view(ui, st, tr, quick),
    });
    match act {
        Some(Act::Ask(text)) => {
            // A refusal (no key yet) is shown in the log; keep what was typed.
            if st.agent.ask(&text, &st.settings, ws, http).is_err() {
                st.input = text;
            }
        }
        Some(Act::Answer(text)) => st.agent.answer(&text, ws, http),
        Some(Act::Decide(d)) => st.agent.decide(d, ws, http),
        Some(Act::Stop) => st.agent.stop(ws),
        Some(Act::Clear) => st.agent.clear(ws),
        None => {}
    }
}

fn dim(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

/// The title, the buttons and a rule; `hosted` leaves the title and Close to the host's pane.
fn header(ui: &mut Ui, st: &mut AssistantUi, tr: &dyn Fn(&str) -> String, hosted: bool) -> Option<Act> {
    let mut act = None;
    ui.horizontal(|ui| {
        if !hosted {
            ui.label(RichText::new(tr("Assistant")).strong().size(15.0));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !hosted && ui.button(tr("Close")).clicked() {
                st.open = false;
            }
            let (label, next) = match st.view {
                View::Chat => ("Settings", View::Settings),
                View::Settings => ("Chat", View::Chat),
            };
            if ui.add_enabled(next == View::Settings || st.settings.endpoint().is_ok(), egui::Button::new(tr(label))).clicked() {
                st.view = next;
            }
            if st.view == View::Chat && ui.add_enabled(!st.agent.log.is_empty() || st.agent.busy(), egui::Button::new(tr("New chat"))).clicked() {
                act = Some(Act::Clear);
            }
        });
    });
    ui.separator();
    act
}

fn settings_view(ui: &mut Ui, st: &mut AssistantUi, tr: &dyn Fn(&str) -> String) {
    ui.label(RichText::new(tr("Provider")).strong());
    let current = st.settings.provider_id().to_string();
    ui.horizontal(|ui| {
        for p in PRESETS {
            if ui.selectable_label(p.id == current, p.name).clicked() && p.id != current {
                st.pick_provider(p.id);
            }
        }
    });
    let Some(preset) = st.settings.preset() else { return };
    ui.add_space(8.0);
    ui.label(RichText::new(tr("API key")).strong());
    let key = &mut st.settings.current_mut().api_key;
    let edit = egui::TextEdit::singleline(key).password(true).hint_text(tr("Paste your key")).desired_width(f32::INFINITY);
    if ui.add(edit).changed() {
        store::save(&st.settings);
    }
    let note = tr("Stored in this browser only and sent only to {provider}.").replace("{provider}", preset.name);
    ui.label(RichText::new(note).small().color(dim(ui)));
    let (link, url) = match preset.id {
        "claude" => ("console.anthropic.com", "https://console.anthropic.com/settings/keys"),
        _ => ("platform.openai.com", "https://platform.openai.com/api-keys"),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Get a key:")).small());
        ui.hyperlink_to(RichText::new(link).small(), url);
    });
    ui.add_space(8.0);
    model_picker(ui, st, preset.model, tr);
    ui.add_space(12.0);
    if ui.add_enabled(st.settings.endpoint().is_ok(), egui::Button::new(tr("Done"))).clicked() {
        st.view = View::Chat;
    }
}

fn model_picker(ui: &mut Ui, st: &mut AssistantUi, default: &str, tr: &dyn Fn(&str) -> String) {
    ui.label(RichText::new(tr("Model")).strong());
    let mut typed = st.settings.current().model;
    let edit = egui::TextEdit::singleline(&mut typed).hint_text(default).desired_width(f32::INFINITY);
    if ui.add(edit).changed() {
        st.pick_model(&typed);
    }
    if st.models.flight.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(tr("Loading models…")).small().color(dim(ui)));
        });
    }
    if let Some(e) = &st.models.error {
        ui.label(RichText::new(e).small().color(ui.visuals().error_fg_color));
    }
    let filter = typed.trim().to_lowercase();
    let mut picked = None;
    egui::ScrollArea::vertical().id_salt("assistant_models").max_height(160.0).show(ui, |ui| {
        for m in st.models.list.iter().filter(|m| filter.is_empty() || m.to_lowercase().contains(&filter)) {
            if ui.selectable_label(*m == typed, m).clicked() {
                picked = Some(m.clone());
            }
        }
    });
    if let Some(m) = picked {
        st.pick_model(&m);
    }
}

fn chat_view(ui: &mut Ui, st: &mut AssistantUi, tr: &dyn Fn(&str) -> String, quick: &[QuickAction]) -> Option<Act> {
    plan(ui, st.agent.plan(), tr);
    let input_h = 110.0;
    let mut act = None;
    egui::ScrollArea::vertical()
        .id_salt("assistant_log")
        .auto_shrink([false, false])
        .max_height((ui.available_height() - input_h).max(80.0))
        .stick_to_bottom(true)
        .show(ui, |ui| act = log(ui, &st.agent, tr, quick));
    ui.separator();
    input(ui, st, tr).or(act)
}

fn log(ui: &mut Ui, agent: &Agent, tr: &dyn Fn(&str) -> String, quick: &[QuickAction]) -> Option<Act> {
    let mut act = None;
    if agent.log.is_empty() && !agent.busy() {
        ui.label(RichText::new(tr("Ask about this document, or ask for changes.")).color(dim(ui)));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for q in quick {
                if ui.button(tr(q.label)).clicked() {
                    act = Some(Act::Ask(tr(q.prompt)));
                }
            }
        });
    }
    let pending = agent.pending();
    // The question being asked is the card below, not a bubble too.
    let asking = matches!(pending, Some(Pending::Question { .. })) && matches!(agent.log.last(), Some(Entry::Question { .. }));
    for e in agent.log.iter().take(agent.log.len().saturating_sub(usize::from(asking))) {
        entry(ui, e, tr);
    }
    if let Some(text) = agent.streaming() {
        ui.add_space(8.0);
        ui.add(egui::Label::new(text).wrap());
    }
    match pending {
        Some(Pending::Question { question, options }) => act = act.or(question_card(ui, question, options, tr)),
        Some(Pending::Permission { kind, description }) => act = act.or(permission_card(ui, *kind, description, tr)),
        None if agent.busy() && agent.streaming().is_none() => {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr("Thinking…")).color(dim(ui)));
            });
        }
        None => {}
    }
    act
}

/// The model's plan as a checklist.
fn plan(ui: &mut Ui, steps: &[PlanStep], tr: &dyn Fn(&str) -> String) {
    if steps.is_empty() {
        return;
    }
    let done = steps.iter().filter(|s| s.done).count();
    egui::CollapsingHeader::new(format!("{} {done}/{}", tr("Plan"), steps.len())).id_salt("assistant_plan").default_open(true).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("assistant_plan_steps").max_height(120.0).show(ui, |ui| {
            for s in steps {
                let mut ticked = s.done;
                let text = if s.done { RichText::new(&s.text).strikethrough().color(dim(ui)) } else { RichText::new(&s.text) };
                ui.add_enabled(false, egui::Checkbox::new(&mut ticked, text));
            }
        });
    });
    ui.separator();
}

fn card(ui: &Ui, tone: Color32) -> egui::Frame {
    let fill = tone.gamma_multiply(if ui.visuals().dark_mode { 0.18 } else { 0.10 });
    egui::Frame::NONE.fill(fill).stroke(egui::Stroke::new(1.0, tone)).corner_radius(8).inner_margin(egui::Margin::same(10))
}

fn question_card(ui: &mut Ui, question: &str, options: &[String], tr: &dyn Fn(&str) -> String) -> Option<Act> {
    ui.add_space(8.0);
    let mut act = None;
    let tone = ui.visuals().selection.stroke.color;
    card(ui, tone).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(tr("Question")).strong());
        ui.add(egui::Label::new(question).wrap().selectable(true));
        for o in options {
            if ui.add(egui::Button::new(o.as_str()).wrap().min_size(vec2(ui.available_width(), 26.0))).clicked() {
                act = Some(Act::Answer(o.clone()));
            }
        }
        let hint = if options.is_empty() { "Type your answer below." } else { "Or type your own answer below." };
        ui.label(RichText::new(tr(hint)).small().color(dim(ui)));
    });
    act
}

fn permission_card(ui: &mut Ui, kind: PermissionKind, description: &str, tr: &dyn Fn(&str) -> String) -> Option<Act> {
    ui.add_space(8.0);
    let mut act = None;
    let tone = ui.visuals().warn_fg_color;
    card(ui, tone).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let title = match kind {
            PermissionKind::Delete => "Remove content?",
            PermissionKind::Style => "Change fonts or colours?",
        };
        ui.label(RichText::new(tr(title)).strong());
        ui.add(egui::Label::new(description).wrap().selectable(true));
        ui.horizontal_wrapped(|ui| {
            for (label, d) in [("Allow once", Decision::AllowOnce), ("Allow for this request", Decision::AllowForRequest), ("Deny", Decision::Deny)] {
                if ui.button(tr(label)).clicked() {
                    act = Some(Act::Decide(d));
                }
            }
        });
    });
    act
}

fn entry(ui: &mut Ui, e: &Entry, tr: &dyn Fn(&str) -> String) {
    if !matches!(e, Entry::Action { .. } | Entry::Permission { .. }) {
        ui.add_space(8.0);
    }
    match e {
        Entry::User(text) => {
            ui.with_layout(Layout::top_down(Align::Max), |ui| {
                let max = ui.available_width() * 0.85;
                egui::Frame::NONE
                    .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.35))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(9, 6))
                    .show(ui, |ui| {
                        ui.set_max_width(max);
                        ui.add(egui::Label::new(text.as_str()).wrap().halign(Align::Min));
                    });
            });
        }
        Entry::Assistant(text) => {
            ui.add(egui::Label::new(text.as_str()).wrap().selectable(true));
        }
        Entry::Action { label, detail, ok } => {
            // Words, not check marks: those aren't in every interface font.
            let failed = if *ok { String::new() } else { format!(" ({})", tr("failed")) };
            let text = if detail.is_empty() { format!("{}{failed}", tr(label)) } else { format!("{}: {detail}{failed}", tr(label)) };
            let color = if *ok { dim(ui) } else { ui.visuals().error_fg_color };
            ui.add(egui::Label::new(RichText::new(text).small().color(color)).truncate());
        }
        Entry::Error(text) => {
            ui.add(egui::Label::new(RichText::new(text).color(ui.visuals().error_fg_color)).wrap());
        }
        Entry::Question { question, .. } => {
            ui.add(egui::Label::new(RichText::new(format!("{} {question}", tr("Asked:"))).color(dim(ui))).wrap());
        }
        Entry::Permission { description, granted, .. } => {
            let verdict = if *granted { tr("Allowed:") } else { tr("Denied:") };
            ui.add(egui::Label::new(RichText::new(format!("{verdict} {description}")).small().color(dim(ui))).truncate());
        }
    }
}

fn input(ui: &mut Ui, st: &mut AssistantUi, tr: &dyn Fn(&str) -> String) -> Option<Act> {
    let busy = st.agent.busy();
    let pending = st.agent.pending();
    // A question takes the typed text as its answer; a permission prompt only its buttons.
    let answering = matches!(pending, Some(Pending::Question { .. }));
    let name = st.settings.preset().map_or("", |p| p.name);
    let hint = if answering { tr("Type your answer…") } else { tr("Ask {provider}…").replace("{provider}", name) };
    let edit = egui::TextEdit::multiline(&mut st.input)
        .id_salt("assistant_input")
        .hint_text(hint)
        .desired_rows(3)
        .desired_width(f32::INFINITY)
        // Enter sends; Shift+Enter starts a new line.
        .return_key(Some(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)));
    let resp = ui.add(edit);
    let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
    let mut act = None;
    ui.horizontal(|ui| {
        let can = !st.input.trim().is_empty() && (!busy || answering);
        if (!busy || answering) && (ui.add_enabled(can, egui::Button::new(tr("Send"))).clicked() || (enter && can)) {
            let text = std::mem::take(&mut st.input);
            act = Some(if answering { Act::Answer(text) } else { Act::Ask(text) });
            resp.request_focus();
        }
        if busy && ui.button(tr("Stop")).clicked() {
            act = Some(Act::Stop);
        }
    });
    act
}

/// The control method every app offers as `ui.assistant` {open?, ask?, stop?, clear?}: open or
/// close the pane (a toggle without params), ask, stop, start a new chat. Answers
/// [`snapshot`].
pub fn command(st: &mut AssistantUi, ws: &mut dyn Workspace, http: &Http, p: &Value) -> Result<Value, String> {
    let has = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    match p.get("open").and_then(Value::as_bool) {
        Some(open) => st.open = open,
        None if !["ask", "stop", "clear"].iter().any(|k| has(k)) => st.open = !st.open,
        None => {}
    }
    if p.get("clear").and_then(Value::as_bool) == Some(true) {
        st.agent.clear(ws);
    }
    if p.get("stop").and_then(Value::as_bool) == Some(true) {
        st.agent.stop(ws);
    }
    if let Some(text) = p.get("ask").and_then(Value::as_str) {
        st.open = true;
        st.agent.ask(text, &st.settings, ws, http)?;
    }
    Ok(snapshot(st))
}

/// What the pane shows, as JSON: never the settings or the key.
pub fn snapshot(st: &AssistantUi) -> Value {
    let log: Vec<Value> = st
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
    let pending = match st.agent.pending() {
        Some(Pending::Question { question, options }) => json!({"kind": "question", "text": question, "options": options}),
        Some(Pending::Permission { description, .. }) => json!({"kind": "permission", "text": description}),
        None => Value::Null,
    };
    json!({"open": st.open, "busy": st.agent.busy(), "pending": pending, "log": log})
}
