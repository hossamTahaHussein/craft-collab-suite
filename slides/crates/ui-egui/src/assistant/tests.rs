//! The Assistant in Craft Slides: the model reads and edits the open presentation through the
//! MCP tools, a request is one Undo step, and the rules hold whatever the model sends.

use craft_assistant::fake::{self, Scripted, Sent};
use craft_assistant::{AssistantUi, Decision, Pending, PermissionKind, Settings};
use deckcraft_engine::Session;
use serde_json::{Value, json};

use crate::{Services, SlideApp};

fn settings() -> Settings {
    let mut s = Settings { provider: "chatgpt".into(), ..Default::default() };
    s.current_mut().api_key = "test-key".into();
    s
}

/// A web app (with a transport) whose provider answers `replies` in order.
fn app(replies: Vec<String>) -> (SlideApp, Sent) {
    let (http, sent) = Scripted::new(replies.into_iter().map(Ok).collect());
    let mut app = SlideApp::new(Session::with_new(), Services { assistant: Some(http), ..Default::default() });
    app.assistant.ui = AssistantUi::with_settings(settings());
    (app, sent)
}

fn ctx() -> egui::Context {
    egui::Context::default()
}

fn ask(app: &mut SlideApp, text: &str) {
    super::ask(app, &ctx(), text).unwrap();
}

fn drive(app: &mut SlideApp) {
    let ctx = ctx();
    for _ in 0..100 {
        if !app.assistant.ui.agent.busy() || app.assistant.ui.agent.pending().is_some() {
            return;
        }
        super::poll(app, &ctx);
    }
    panic!("the agent never finished");
}

fn slides(app: &SlideApp) -> usize {
    app.session.active().map_or(0, |d| d.doc.slides.len())
}

/// Every shape's text on slide `i`, joined.
fn slide_text(app: &SlideApp, i: usize) -> String {
    let d = app.session.active().unwrap();
    d.doc.slides[i].shapes.iter().filter_map(|s| s.text.as_ref().map(|t| t.text())).collect::<Vec<_>>().join("|")
}

fn results(sent: &Sent, i: usize) -> Vec<Value> {
    let body = sent.body(i);
    let msgs = body["messages"].as_array().unwrap().clone();
    msgs.iter().rev().take_while(|m| m["role"] == "tool").map(|m| m["content"].clone()).collect::<Vec<_>>().into_iter().rev().collect()
}

fn add_slide_with_title(title: &str) -> (&'static str, Value) {
    ("add_slide", json!({"layout": "titleAndContent", "title": title}))
}

#[test]
fn adds_three_slides_from_a_prompt_as_one_undo_step() {
    let (mut a, sent) = app(vec![
        fake::chatgpt_tools(&[("inspect_document", json!({}))]),
        fake::chatgpt_tools(&[add_slide_with_title("Plan"), add_slide_with_title("Budget"), add_slide_with_title("Team")]),
        fake::chatgpt_tools(&[("inspect_document", json!({}))]),
        fake::chatgpt_text("Added three slides."),
    ]);
    let before = slides(&a);
    ask(&mut a, "make a deck about our launch");
    drive(&mut a);
    assert_eq!(slides(&a), before + 3, "{:?}", results(&sent, 2));
    assert!(sent.body(0)["messages"][0]["content"].as_str().unwrap().contains("Craft Slides"));
    let first = sent.body(0);
    let names: Vec<&str> = first["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    for hidden in ["save_presentation", "open_presentation", "export", "pointer", "key", "screenshot", "render_slide", "insert_picture"] {
        assert!(!names.contains(&hidden), "{hidden} is not offered");
    }
    a.run("edit.undo", json!({})).unwrap();
    assert_eq!(slides(&a), before, "one Undo takes the whole request back");
}

#[test]
fn edits_before_reading_are_refused() {
    let (mut a, sent) = app(vec![fake::chatgpt_tools(&[add_slide_with_title("x")]), fake::chatgpt_text("ok")]);
    let before = slides(&a);
    ask(&mut a, "go");
    drive(&mut a);
    assert_eq!(slides(&a), before);
    assert!(results(&sent, 1)[0].as_str().unwrap().contains("read"));
}

#[test]
fn deleting_a_slide_asks_and_deny_keeps_it() {
    let (mut a, sent) = app(vec![
        fake::chatgpt_tools(&[("inspect_document", json!({})), ("run_command", json!({"command": "slide.delete"}))]),
        fake::chatgpt_text("Kept it."),
    ]);
    a.run("slide.new", json!({})).unwrap();
    let before = slides(&a);
    ask(&mut a, "remove this slide");
    drive(&mut a);
    let Some(Pending::Permission { kind, description }) = a.assistant.ui.agent.pending().cloned() else {
        panic!("{:?}", a.assistant.ui.agent.pending())
    };
    assert_eq!(kind, PermissionKind::Delete);
    assert!(description.contains("slide"), "{description}");
    super::decide(&mut a, &ctx(), Decision::Deny);
    drive(&mut a);
    assert_eq!(slides(&a), before);
    assert!(results(&sent, 1)[1].as_str().unwrap().contains("declined"));
}

#[test]
fn replacing_long_text_with_little_asks() {
    let long = "This slide explains every part of the plan in detail, step by step, with the reasons for each choice we made, the people involved and the dates we promised.";
    let (mut a, _) = app(vec![fake::chatgpt_tools(&[("inspect_slide", json!({})), ("set_text", json!({"text": "Plan"}))])]);
    a.run("insert.textBox", json!({"rect": [40, 40, 600, 200], "text": long})).unwrap();
    a.run("text.exit", json!({})).unwrap();
    ask(&mut a, "shorten it");
    drive(&mut a);
    assert!(matches!(a.assistant.ui.agent.pending(), Some(Pending::Permission { kind: PermissionKind::Delete, .. })));
    assert!(slide_text(&a, 0).contains("step by step"));
}

#[test]
fn rewriting_text_does_not_ask() {
    let (mut a, _) = app(vec![
        fake::chatgpt_tools(&[("inspect_slide", json!({})), ("set_text", json!({"text": "Our launch plan for spring"}))]),
        fake::chatgpt_tools(&[("inspect_slide", json!({}))]),
        fake::chatgpt_text("Rewrote the title."),
    ]);
    a.run("insert.textBox", json!({"rect": [40, 40, 600, 80], "text": "Launch plan"})).unwrap();
    a.run("text.exit", json!({})).unwrap();
    ask(&mut a, "make the title clearer");
    drive(&mut a);
    assert!(a.assistant.ui.agent.pending().is_none() && !a.assistant.ui.agent.busy());
    assert!(slide_text(&a, 0).contains("Our launch plan for spring"), "{}", slide_text(&a, 0));
}

#[test]
fn a_read_only_presentation_refuses_edits() {
    let (mut a, sent) = app(vec![fake::chatgpt_tools(&[("inspect_document", json!({})), add_slide_with_title("x")]), fake::chatgpt_text("Can't.")]);
    a.session.set_read_only(true, false);
    let before = slides(&a);
    ask(&mut a, "add a slide");
    drive(&mut a);
    assert_eq!(slides(&a), before);
    assert!(results(&sent, 1)[1].as_str().unwrap().contains("read only"));
}

#[test]
fn files_undo_and_the_show_are_refused_and_hidden() {
    let (mut a, sent) = app(vec![
        fake::chatgpt_tools(&[
            ("inspect_document", json!({})),
            ("run_command", json!({"command": "file.save", "params": {"path": "/tmp/x.pptx"}})),
            ("run_command", json!({"command": "edit.undo"})),
            ("run_command", json!({"command": "insert.picture", "params": {"path": "/etc/passwd"}})),
            ("batch", json!({"commands": [{"command": "file.export", "params": {"path": "/tmp/x.pdf"}}]})),
            ("list_commands", json!({"query": "file."})),
        ]),
        fake::chatgpt_text("ok"),
    ]);
    ask(&mut a, "go");
    drive(&mut a);
    let r = results(&sent, 1);
    assert_eq!(r.len(), 6);
    for x in &r[1..5] {
        assert!(x.as_str().unwrap().contains("isn't available"), "{x}");
    }
    assert!(!r[5].as_str().unwrap().contains("\"file.save\""));
}

#[test]
fn the_button_and_the_control_method_need_the_transport() {
    let mut desktop = SlideApp::new(Session::with_new(), Services::default());
    assert!(!super::available(&desktop));
    let (req, _rx) = crate::control::ControlRequest::new("ui.assistant", json!({}));
    let out = crate::control::handle(&mut desktop, &ctx(), &req);
    assert!(matches!(out, crate::control::Outcome::Done(v) if v["ok"] == false));
    let (mut a, _) = app(vec![fake::chatgpt_text("Hi")]);
    let (req, _rx) = crate::control::ControlRequest::new("ui.assistant", json!({"ask": "hello"}));
    let crate::control::Outcome::Done(v) = crate::control::handle(&mut a, &ctx(), &req) else { panic!() };
    assert_eq!(v["result"]["busy"], true);
    drive(&mut a);
    let (req, _rx) = crate::control::ControlRequest::new("ui.assistant", json!({"open": true}));
    let crate::control::Outcome::Done(v) = crate::control::handle(&mut a, &ctx(), &req) else { panic!() };
    assert_eq!(v["result"]["log"][1]["text"], "Hi");
}

/// The Home tab's Assistant button is there only on the web, and opens the pane.
#[test]
fn the_home_tab_has_the_button_only_with_the_transport() {
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, epaint::Shape};
    fn find(shape: &Shape, part: &str) -> Option<Rect> {
        match shape {
            Shape::Text(t) if t.galley.text() == part => Some(t.visual_bounding_rect()),
            Shape::Vec(v) => v.iter().find_map(|s| find(s, part)),
            _ => None,
        }
    }
    let input = |events| RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(2560.0, 900.0))), events, ..RawInput::default() };
    let run = |app: &mut SlideApp, ctx: &egui::Context, events: Vec<Event>, part: &str| {
        let mut at = None;
        for e in [events, vec![], vec![]] {
            let mut out = ctx.run_ui(input(e), |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            at = out.shapes.iter().find_map(|c| find(&c.shape, part));
        }
        at
    };
    let ctx = egui::Context::default();
    let mut desktop = SlideApp::new(Session::with_new(), Services::default());
    assert!(run(&mut desktop, &ctx, vec![], "Paste").is_some(), "the Home tab is drawn");
    assert!(run(&mut desktop, &ctx, vec![], "Assistant").is_none(), "no button on the desktop");
    let ctx = egui::Context::default();
    let (mut web, _) = app(vec![]);
    let at = run(&mut web, &ctx, vec![], "Assistant").expect("the button is drawn").center();
    let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    run(&mut web, &ctx, vec![Event::PointerMoved(at), press(true)], "");
    run(&mut web, &ctx, vec![press(false)], "");
    assert!(web.assistant.ui.open, "the button opens the pane");
    assert!(run(&mut web, &ctx, vec![], "New chat").is_some(), "the pane shows");
    assert!(run(&mut web, &ctx, vec![], "Create a deck").is_some(), "with the quick actions");
}

/// The page's JavaScript API runs commands with `run`: `ui.assistant` is one of them.
#[test]
fn ui_assistant_runs_as_a_command() {
    let (mut a, _) = app(vec![fake::chatgpt_text("Hi")]);
    assert_eq!(a.run("ui.assistant", json!({"ask": "hello"})).unwrap()["busy"], true);
    drive(&mut a);
    assert_eq!(a.run("ui.assistant", json!({"open": false})).unwrap()["log"][1]["text"], "Hi");
    assert!(SlideApp::new(Session::with_new(), Services::default()).run("ui.assistant", json!({})).is_err());
}

/// The app's Assistant starts with the settings stored in this browser.
#[test]
fn a_new_app_loads_the_stored_settings() {
    craft_assistant::store::save(&settings());
    assert!(super::State::default().ui.settings == settings());
}
