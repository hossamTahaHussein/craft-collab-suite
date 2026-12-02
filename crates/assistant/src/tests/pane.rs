//! The pane as drawn: what shows, and what a click does.

use egui::epaint::{ClippedShape, Shape};
use egui::{Context, Event as UiEvent, PointerButton, Pos2, RawInput, Rect, vec2};
use serde_json::json;

use super::settings;
use super::toy::Toy;
use crate::agent::{Entry, Pending, PermissionKind};
use crate::fake::{self, Scripted, Sent};
use crate::http::Http;
use crate::pane::{self, AssistantUi, QuickAction, View};

const QUICK: &[QuickAction] = &[QuickAction { label: "Summarize", prompt: "Summarize the document in three sentences." }];

fn tr(s: &str) -> String {
    s.to_string()
}

struct Rig {
    ctx: Context,
    st: AssistantUi,
    ws: Toy,
    http: Box<Http>,
    sent: Sent,
}

fn rig(provider: Option<&str>, replies: Vec<Result<String, String>>) -> Rig {
    let (http, sent) = Scripted::new(replies);
    let mut st = AssistantUi::with_settings(provider.map(settings).unwrap_or_default());
    st.open = true;
    Rig { ctx: Context::default(), st, ws: Toy::with(&["one", "two"]), http, sent }
}

fn input(events: Vec<UiEvent>) -> RawInput {
    RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 900.0))), events, ..RawInput::default() }
}

impl Rig {
    /// One frame (after the agent took in what arrived), with `events`; its shapes.
    fn frame(&mut self, events: Vec<UiEvent>) -> Vec<ClippedShape> {
        let Rig { ctx, st, ws, http, .. } = self;
        pane::poll(st, ws, &**http);
        let mut out = ctx.run_ui(input(events), |ui| pane::show(ui, st, ws, &**http, &tr, QUICK));
        out.textures_delta.clear();
        out.shapes
    }

    fn texts(&mut self) -> String {
        let shapes = self.frame(Vec::new());
        let mut all = String::new();
        for c in &shapes {
            collect(&c.shape, &mut all);
        }
        all
    }

    /// Click the text `part` drawn in the frame before.
    fn click(&mut self, part: &str) {
        let shapes = self.frame(Vec::new());
        let at = text_rect(&shapes, part).unwrap_or_else(|| panic!("{part} is drawn in {}", self.texts())).center();
        let press = |pressed| UiEvent::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(vec![UiEvent::PointerMoved(at), press(true)]);
        self.frame(vec![press(false)]);
    }

    /// Frames until the agent is idle or paused.
    fn settle(&mut self) {
        for _ in 0..50 {
            self.frame(Vec::new());
            if !self.st.agent.busy() || self.st.agent.pending().is_some() {
                return;
            }
        }
    }
}

fn collect(shape: &Shape, out: &mut String) {
    match shape {
        Shape::Text(t) => {
            out.push_str(t.galley.text());
            out.push('\n');
        }
        Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
        _ => {}
    }
}

fn text_rect(shapes: &[ClippedShape], part: &str) -> Option<Rect> {
    fn find(shape: &Shape, part: &str) -> Option<Rect> {
        match shape {
            Shape::Text(t) if t.galley.text().contains(part) => Some(t.visual_bounding_rect()),
            Shape::Vec(v) => v.iter().find_map(|s| find(s, part)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| find(&c.shape, part))
}

#[test]
fn no_key_shows_the_settings() {
    let mut r = rig(None, vec![]);
    let t = r.texts();
    assert!(t.contains("API key") && t.contains("ChatGPT") && t.contains("Claude"), "{t}");
    assert!(t.contains("Stored in this browser only"), "{t}");
    assert_eq!(r.st.view, View::Settings);
}

#[test]
fn quick_action_sends_its_prompt() {
    let mut r = rig(Some("claude"), vec![Ok(fake::claude_text("Three sentences."))]);
    assert_eq!(r.st.view, View::Chat);
    r.click("Summarize");
    assert_eq!(r.sent.len(), 1);
    assert_eq!(r.sent.body(0)["messages"][0]["content"][0]["text"], "Summarize the document in three sentences.");
    r.settle();
    assert!(r.texts().contains("Three sentences."));
}

#[test]
fn send_asks_and_clears_the_input_and_new_chat_forgets() {
    let mut r = rig(Some("chatgpt"), vec![Ok(fake::chatgpt_text("Hi there."))]);
    r.st.input = "hello".into();
    r.click("Send");
    assert_eq!(r.sent.len(), 1);
    assert!(r.st.input.is_empty());
    r.settle();
    assert_eq!(r.st.agent.log, [Entry::User("hello".into()), Entry::Assistant("Hi there.".into())]);
    r.click("New chat");
    assert!(r.st.agent.log.is_empty());
    // Quick actions are back on an empty chat.
    assert!(r.texts().contains("Summarize"));
}

#[test]
fn stop_shows_while_a_request_runs() {
    // No reply: the request just waits.
    let mut r = rig(Some("claude"), vec![]);
    r.st.input = "hello".into();
    r.click("Send");
    let t = r.texts();
    assert!(t.contains("Stop") && t.contains("Thinking"), "{t}");
    r.click("Stop");
    assert!(!r.st.agent.busy());
    assert_eq!(r.ws.ended, 1);
}

#[test]
fn question_options_answer() {
    let ask = fake::claude_tools(&[("ask_user", json!({"question": "Formal or casual?", "options": ["Formal", "Casual"]}))]);
    let mut r = rig(Some("claude"), vec![Ok(ask), Ok(fake::claude_text("Formal it is."))]);
    r.st.input = "rewrite".into();
    r.click("Send");
    r.settle();
    assert!(matches!(r.st.agent.pending(), Some(Pending::Question { .. })));
    assert!(r.texts().contains("Formal or casual?"));
    r.click("Casual");
    r.settle();
    assert!(r.st.agent.log.contains(&Entry::User("Casual".into())));
    assert!(r.texts().contains("Formal it is."));
}

#[test]
fn permission_card_buttons_decide() {
    let remove = fake::claude_tools(&[("read", json!({})), ("remove", json!({"index": 0}))]);
    let mut r = rig(Some("claude"), vec![Ok(remove), Ok(fake::claude_text("Kept it."))]);
    r.st.input = "tidy".into();
    r.click("Send");
    r.settle();
    let t = r.texts();
    assert!(t.contains("Remove line 0") && t.contains("Allow once") && t.contains("Allow for this request"), "{t}");
    r.click("Deny");
    r.settle();
    assert_eq!(r.ws.doc, ["one", "two"]);
    assert!(r.st.agent.log.contains(&Entry::Permission { kind: PermissionKind::Delete, description: "Remove line 0".into(), granted: false }));
}

#[test]
fn the_key_is_never_drawn() {
    let mut r = rig(Some("chatgpt"), vec![Ok(r#"{"data":[]}"#.into())]);
    r.st.settings.current_mut().api_key = "sk-secret-value-123456".into();
    r.st.view = View::Settings;
    assert!(!r.texts().contains("sk-secret"));
}

#[test]
fn settings_fetch_models_once_per_key_and_pick_one() {
    let models = r#"{"data":[{"id":"gpt-5"},{"id":"gpt-5-mini"}]}"#;
    let mut r = rig(Some("chatgpt"), vec![Ok(models.into()), Ok(models.into())]);
    r.st.view = View::Settings;
    r.settle();
    r.texts();
    assert_eq!(r.sent.len(), 1);
    let (url, _) = r.sent.request(0).unwrap();
    assert_eq!(url, "https://api.openai.com/v1/models");
    assert_eq!(r.st.models(), ["gpt-5", "gpt-5-mini"]);
    r.texts();
    assert_eq!(r.sent.len(), 1, "fetched once per key");
    r.st.pick_model("gpt-5-mini");
    assert_eq!(r.st.settings.endpoint().unwrap().model, "gpt-5-mini");
    // A new key fetches again.
    r.st.settings.current_mut().api_key = "other-key".into();
    r.texts();
    assert_eq!(r.sent.len(), 2);
}

#[test]
fn switching_provider_keeps_each_ones_key() {
    let mut r = rig(Some("chatgpt"), vec![]);
    r.st.pick_provider("claude");
    assert!(r.st.settings.endpoint().is_err(), "Claude has no key yet");
    assert_eq!(r.st.view, View::Settings);
    r.st.pick_provider("chatgpt");
    assert_eq!(r.st.settings.endpoint().unwrap().api_key, "test-key");
    assert_eq!(crate::store::load().provider_id(), "chatgpt", "the choice is stored");
}

#[test]
fn closed_pane_still_takes_in_replies() {
    let mut r = rig(Some("claude"), vec![Ok(fake::claude_text("done"))]);
    r.st.input = "hi".into();
    r.click("Send");
    r.st.open = false;
    for _ in 0..5 {
        pane::poll(&mut r.st, &mut r.ws, &*r.http);
    }
    assert!(!r.st.agent.busy());
    assert_eq!(r.ws.ended, 1);
}

/// In a host's task pane, which has its own title and close button, the pane draws neither: it
/// keeps Settings and New chat.
#[test]
fn hosted_leaves_the_title_and_close_to_the_host() {
    let mut r = rig(Some("claude"), vec![]);
    let Rig { ctx, st, ws, http, .. } = &mut r;
    let mut out = ctx.run_ui(input(Vec::new()), |ui| pane::show_hosted(ui, st, ws, &**http, &tr, QUICK));
    out.textures_delta.clear();
    let mut all = String::new();
    for c in &out.shapes {
        collect(&c.shape, &mut all);
    }
    assert!(all.contains("Settings"), "{all}");
    assert!(!all.lines().any(|l| l == "Assistant" || l == "Close"), "{all}");
    let texts = r.texts();
    assert!(texts.lines().any(|l| l == "Assistant") && texts.lines().any(|l| l == "Close"), "the stand-alone pane keeps both: {texts}");
}
