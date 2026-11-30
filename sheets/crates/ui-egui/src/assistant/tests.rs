//! The Assistant in Craft Sheets: the model reads and edits the open workbook through the MCP
//! tools, a request is one Undo step, and the rules hold whatever the model sends.

use craft_assistant::fake::{self, Scripted, Sent};
use craft_assistant::{AssistantUi, Decision, Pending, PermissionKind, Settings};
use gridcraft_engine::Session;
use serde_json::{Value, json};

use crate::{Services, SheetApp};

fn settings() -> Settings {
    let mut s = Settings { provider: "claude".into(), ..Default::default() };
    s.current_mut().api_key = "test-key".into();
    s
}

/// A web app (with a transport) whose provider answers `replies` in order.
fn app(replies: Vec<String>) -> (SheetApp, Sent) {
    let (http, sent) = Scripted::new(replies.into_iter().map(Ok).collect());
    let mut session = Session::new();
    session.new_workbook();
    let mut app = SheetApp::new(session, Services { assistant: Some(http), ..Default::default() });
    app.assistant.ui = AssistantUi::with_settings(settings());
    (app, sent)
}

fn ctx() -> egui::Context {
    egui::Context::default()
}

fn ask(app: &mut SheetApp, text: &str) {
    super::ask(app, &ctx(), text).unwrap();
}

/// Poll until idle or paused.
fn drive(app: &mut SheetApp) {
    let ctx = ctx();
    for _ in 0..100 {
        if !app.assistant.ui.agent.busy() || app.assistant.ui.agent.pending().is_some() {
            return;
        }
        super::poll(app, &ctx);
    }
    panic!("the agent never finished");
}

fn decide(app: &mut SheetApp, d: Decision) {
    super::decide(app, &ctx(), d);
}

fn value(app: &mut SheetApp, cell: &str) -> Value {
    app.run("cell.get", json!({"cell": cell})).unwrap()["value"].clone()
}

fn set(app: &mut SheetApp, cell: &str, input: &str) {
    app.run("cell.set", json!({"cell": cell, "input": input})).unwrap();
}

fn undo(app: &mut SheetApp) {
    app.run("edit.undo", json!({})).unwrap();
}

/// The tool results the `i`th request sends back last.
fn results(sent: &Sent, i: usize) -> Vec<Value> {
    let body = sent.body(i);
    let msgs = body["messages"].as_array().unwrap().clone();
    msgs.last().unwrap()["content"].as_array().unwrap().iter().filter(|b| b["type"] == "tool_result").cloned().collect()
}

fn fill_a1_to(app: &mut SheetApp, n: usize) {
    for i in 1..=n {
        set(app, &format!("A{i}"), &i.to_string());
    }
}

#[test]
fn writes_a_formula_in_the_selected_cell() {
    let (mut a, sent) = app(vec![
        fake::claude_tools(&[("inspect_workbook", json!({})), ("set_cell", json!({"cell": "B3", "input": "=SUM(B1:B2)"}))]),
        fake::claude_tools(&[("get_cell", json!({"cell": "B3"}))]),
        fake::claude_text("B3 adds B1 and B2."),
    ]);
    set(&mut a, "B1", "2");
    set(&mut a, "B2", "5");
    a.run("selection.set", json!({"range": "B3"})).unwrap();
    ask(&mut a, "total these");
    drive(&mut a);
    assert_eq!(value(&mut a, "B3"), json!(7.0));
    let first = sent.body(0);
    assert!(first["messages"][0]["content"][0]["text"].as_str().unwrap().contains("B3"), "the selection is quoted");
    assert!(first["system"].as_str().unwrap().contains("Craft Sheets"));
    let names: Vec<&str> = first["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for hidden in ["save_workbook", "open_workbook", "new_workbook", "undo", "redo", "screenshot", "list_windows", "who_is_here"] {
        assert!(!names.contains(&hidden), "{hidden} is not offered");
    }
    assert!(!first.to_string().contains("\"window\""), "no other window can be addressed");
}

#[test]
fn a_request_is_one_undo_step() {
    let (mut a, _) = app(vec![
        fake::claude_tools(&[("read_range", json!({"range": "A1:C3"})), ("set_cell", json!({"cell": "A1", "input": "x"}))]),
        fake::claude_tools(&[
            ("write_range", json!({"range": "B1:C1", "values": [["y", "z"]]})),
            ("format_range", json!({"range": "A1:C1", "bold": true})),
        ]),
        fake::claude_tools(&[("read_range", json!({"range": "A1:C1"}))]),
        fake::claude_text("Done."),
    ]);
    set(&mut a, "D1", "mine");
    ask(&mut a, "fill the header");
    drive(&mut a);
    assert_eq!((value(&mut a, "A1"), value(&mut a, "C1")), (json!("x"), json!("z")));
    undo(&mut a);
    assert_eq!((value(&mut a, "A1"), value(&mut a, "B1"), value(&mut a, "C1")), (Value::Null, Value::Null, Value::Null));
    assert_eq!(value(&mut a, "D1"), json!("mine"), "the user's own edit is its own step");
    undo(&mut a);
    assert_eq!(value(&mut a, "D1"), Value::Null);
}

#[test]
fn the_users_edit_between_rounds_keeps_the_steps_apart() {
    let (mut a, _) = app(vec![
        fake::claude_tools(&[("read_range", json!({"range": "A1"})), ("set_cell", json!({"cell": "A1", "input": "ai-1"}))]),
        fake::claude_tools(&[("set_cell", json!({"cell": "B1", "input": "ai-2"}))]),
        fake::claude_tools(&[("read_range", json!({"range": "A1:B1"}))]),
        fake::claude_text("Done."),
    ]);
    ask(&mut a, "go");
    super::poll(&mut a, &ctx());
    assert_eq!(value(&mut a, "A1"), json!("ai-1"));
    // The user types while the model thinks.
    set(&mut a, "C1", "user");
    drive(&mut a);
    undo(&mut a);
    assert_eq!((value(&mut a, "B1"), value(&mut a, "C1")), (Value::Null, json!("user")));
    undo(&mut a);
    assert_eq!((value(&mut a, "C1"), value(&mut a, "A1")), (Value::Null, json!("ai-1")));
    undo(&mut a);
    assert_eq!(value(&mut a, "A1"), Value::Null);
}

#[test]
fn edits_before_reading_are_refused() {
    let (mut a, sent) = app(vec![fake::claude_tools(&[("set_cell", json!({"cell": "A1", "input": "x"}))]), fake::claude_text("ok")]);
    ask(&mut a, "go");
    drive(&mut a);
    let r = results(&sent, 1);
    assert_eq!(r[0]["is_error"], true);
    assert!(r[0]["content"].as_str().unwrap().contains("read"), "{r:?}");
    assert_eq!(value(&mut a, "A1"), Value::Null);
}

fn clear_a1_a(n: usize) -> String {
    fake::claude_tools(&[
        ("read_range", json!({"range": format!("A1:A{n}")})),
        ("select", json!({"range": format!("A1:A{n}")})),
        ("execute_command", json!({"command": "edit.clearContents"})),
    ])
}

#[test]
fn clearing_30_filled_cells_asks_and_deny_keeps_them() {
    let (mut a, sent) = app(vec![clear_a1_a(30), fake::claude_text("Left them.")]);
    fill_a1_to(&mut a, 30);
    ask(&mut a, "clear column A");
    drive(&mut a);
    let Some(Pending::Permission { kind, description }) = a.assistant.ui.agent.pending().cloned() else {
        panic!("{:?}", a.assistant.ui.agent.pending())
    };
    assert_eq!(kind, PermissionKind::Delete);
    assert!(description.contains("30"), "{description}");
    decide(&mut a, Decision::Deny);
    drive(&mut a);
    assert_eq!(value(&mut a, "A30"), json!(30.0));
    assert!(results(&sent, 1)[2]["content"].as_str().unwrap().contains("declined"));
}

#[test]
fn clearing_30_filled_cells_runs_once_allowed() {
    let (mut a, _) = app(vec![clear_a1_a(30), fake::claude_tools(&[("read_range", json!({"range": "A1:A30"}))]), fake::claude_text("Cleared.")]);
    fill_a1_to(&mut a, 30);
    ask(&mut a, "clear column A");
    drive(&mut a);
    decide(&mut a, Decision::AllowOnce);
    drive(&mut a);
    assert_eq!(value(&mut a, "A30"), Value::Null);
}

#[test]
fn clearing_a_few_cells_does_not_ask() {
    let (mut a, _) = app(vec![clear_a1_a(5), fake::claude_tools(&[("read_range", json!({"range": "A1:A5"}))]), fake::claude_text("Cleared.")]);
    fill_a1_to(&mut a, 5);
    ask(&mut a, "clear them");
    drive(&mut a);
    assert!(a.assistant.ui.agent.pending().is_none() && !a.assistant.ui.agent.busy());
    assert_eq!(value(&mut a, "A5"), Value::Null);
}

#[test]
fn blanking_many_filled_cells_with_write_range_asks() {
    let blanks: Vec<Vec<&str>> = (0..25).map(|_| vec![""]).collect();
    let (mut a, _) =
        app(vec![fake::claude_tools(&[("read_range", json!({"range": "A1:A25"})), ("write_range", json!({"range": "A1:A25", "values": blanks}))])]);
    fill_a1_to(&mut a, 25);
    ask(&mut a, "empty it");
    drive(&mut a);
    assert!(matches!(a.assistant.ui.agent.pending(), Some(Pending::Permission { kind: PermissionKind::Delete, .. })));
    assert_eq!(value(&mut a, "A1"), json!(1.0));
}

#[test]
fn deleting_a_sheet_asks() {
    let (mut a, _) = app(vec![fake::claude_tools(&[("inspect_workbook", json!({})), ("execute_command", json!({"command": "home.deleteSheet"}))])]);
    a.run("home.insertSheet", json!({})).unwrap();
    ask(&mut a, "remove this sheet");
    drive(&mut a);
    let Some(Pending::Permission { description, .. }) = a.assistant.ui.agent.pending().cloned() else {
        panic!("{:?}", a.assistant.ui.agent.pending())
    };
    assert!(description.contains("sheet"), "{description}");
}

#[test]
fn a_read_only_workbook_refuses_edits() {
    let (mut a, sent) = app(vec![
        fake::claude_tools(&[("read_range", json!({"range": "A1"})), ("set_cell", json!({"cell": "A1", "input": "x"}))]),
        fake::claude_text("Can't."),
    ]);
    a.session.set_read_only(true, false);
    ask(&mut a, "change it");
    drive(&mut a);
    let r = results(&sent, 1);
    assert_eq!((r[0]["is_error"].clone(), r[1]["is_error"].clone()), (json!(false), json!(true)));
    assert!(r[1]["content"].as_str().unwrap().contains("read only"), "{r:?}");
}

#[test]
fn files_undo_and_macros_are_refused_and_hidden() {
    let (mut a, sent) = app(vec![
        fake::claude_tools(&[
            ("execute_command", json!({"command": "file.save", "params": {"path": "/tmp/x.xlsx"}})),
            ("execute_command", json!({"command": "edit.undo"})),
            ("execute_command", json!({"command": "macro.run", "params": {"name": "x"}})),
            ("set_cell", json!({"cell": "A1", "input": "x", "window": 2})),
            ("list_commands", json!({"search": "file."})),
        ]),
        fake::claude_text("ok"),
    ]);
    ask(&mut a, "go");
    drive(&mut a);
    let r = results(&sent, 1);
    for x in &r[..4] {
        assert_eq!(x["is_error"], true, "{x}");
    }
    assert!(!r[4]["content"].as_str().unwrap().contains("\"file.save\""));
}

#[test]
fn the_button_and_the_control_method_need_the_transport() {
    let mut session = Session::new();
    session.new_workbook();
    let mut desktop = SheetApp::new(session, Services::default());
    assert!(!super::available(&desktop));
    let out = crate::control::handle(&mut desktop, &ctx(), "ui.assistant", &json!({}));
    assert!(matches!(out, crate::control::Outcome::Done(v) if v["ok"] == false));
    let (mut a, _) = app(vec![fake::claude_text("Hi")]);
    let crate::control::Outcome::Done(v) = crate::control::handle(&mut a, &ctx(), "ui.assistant", &json!({"ask": "hello"})) else { panic!() };
    assert_eq!((v["result"]["open"].clone(), v["result"]["busy"].clone()), (json!(true), json!(true)));
    drive(&mut a);
    let crate::control::Outcome::Done(v) = crate::control::handle(&mut a, &ctx(), "ui.assistant", &json!({"open": true})) else { panic!() };
    assert_eq!(v["result"]["log"][1]["text"], "Hi");
    assert!(!v.to_string().contains("test-key"));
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
    let run = |app: &mut SheetApp, ctx: &egui::Context, events: Vec<Event>, part: &str| {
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
    let fresh = || {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::pinned_font_definitions());
        crate::theme::apply(&ctx, false);
        ctx
    };
    let ctx = fresh();
    let mut session = Session::new();
    session.new_workbook();
    let mut desktop = SheetApp::new(session, Services::default());
    assert!(run(&mut desktop, &ctx, vec![], "Paste").is_some(), "the Home tab is drawn");
    assert!(run(&mut desktop, &ctx, vec![], "Assistant").is_none(), "no button on the desktop");
    let ctx = fresh();
    let (mut web, _) = app(vec![]);
    let at = run(&mut web, &ctx, vec![], "Assistant").expect("the button is drawn").center();
    let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    run(&mut web, &ctx, vec![Event::PointerMoved(at), press(true)], "");
    run(&mut web, &ctx, vec![press(false)], "");
    assert!(web.assistant.ui.open, "the button opens the pane");
    assert!(run(&mut web, &ctx, vec![], "New chat").is_some(), "the pane shows");
    assert!(run(&mut web, &ctx, vec![], "Chart this").is_some(), "with the quick actions");
}

/// The page's JavaScript API runs commands with `run`: `ui.assistant` is one of them.
#[test]
fn ui_assistant_runs_as_a_command() {
    let (mut a, _) = app(vec![fake::claude_text("Hi")]);
    assert_eq!(a.run("ui.assistant", json!({"ask": "hello"})).unwrap()["busy"], true);
    drive(&mut a);
    assert_eq!(a.run("ui.assistant", json!({"open": false})).unwrap()["log"][1]["text"], "Hi");
    let mut session = Session::new();
    session.new_workbook();
    assert!(SheetApp::new(session, Services::default()).run("ui.assistant", json!({})).is_err());
}

/// The app's Assistant starts with the settings stored in this browser.
#[test]
fn a_new_app_loads_the_stored_settings() {
    craft_assistant::store::save(&settings());
    assert!(super::State::default().ui.settings == settings());
}
