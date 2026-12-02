//! The Assistant in Craft Docs: edits are tracked changes by the model and one Undo step, and the
//! rules hold whatever the model sends (ported from WordCraft PR #815's harness tests).

use craft_assistant::fake::{self, Scripted, Sent};
use craft_assistant::{Agent, Decision, Entry, Http, Pending, PermissionKind, Settings};
use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};
use wordcraft_engine::Session;

use super::guard::{self, Measure, removal, style_change};
use super::{DocsRun, DocsWorkspace};
use crate::{Services, WordApp};

const P1: &str = "Our studio opened in the spring and has grown every season since then, thanks to our neighbours.";
const P2: &str = "This paragraph describes the old warehouse we used before the move, with its leaking roof and noisy pipes.";
const P3: &str = "Next year we plan to open a second room for workshops, readings and small concerts in the evenings.";
const AUTHOR: &str = "Claude (claude-sonnet-5-5)";

fn settings(provider: &str) -> Settings {
    let mut s = Settings { provider: provider.into(), ..Default::default() };
    s.current_mut().api_key = "test-key".into();
    s
}

fn session(paras: &[&str]) -> Session {
    let mut s = Session::new(Document::new());
    for (i, p) in paras.iter().enumerate() {
        if i > 0 {
            s.run("text.newParagraph", &json!({})).unwrap();
        }
        s.run("text.insert", &json!({"text": p, "raw": true})).unwrap();
    }
    s.reset_history();
    s.dirty = false;
    s
}

/// The body as it reads with every change accepted.
fn accepted(s: &Session) -> String {
    let paths = s.doc.para_paths(StoryRef::Body);
    paths.iter().filter_map(|p| s.doc.para(StoryRef::Body, p)).map(|p| p.final_text()).collect::<Vec<_>>().join("\n")
}

/// A session, its request state, an agent and a scripted provider.
struct Rig {
    s: Session,
    run: DocsRun,
    agent: Agent,
    http: Box<Http>,
    sent: Sent,
}

fn rig(paras: &[&str], replies: Vec<String>) -> Rig {
    let (http, sent) = Scripted::new(replies.into_iter().map(Ok).collect());
    Rig { s: session(paras), run: DocsRun::default(), agent: Agent::default(), http, sent }
}

impl Rig {
    fn ask(&mut self, text: &str) {
        let Rig { s, run, agent, http, .. } = self;
        agent.ask(text, &settings("claude"), &mut DocsWorkspace { session: s, run }, &**http).unwrap();
    }
    fn poll(&mut self) -> bool {
        let Rig { s, run, agent, http, .. } = self;
        agent.poll(&mut DocsWorkspace { session: s, run }, &**http)
    }
    fn decide(&mut self, d: Decision) {
        let Rig { s, run, agent, http, .. } = self;
        agent.decide(d, &mut DocsWorkspace { session: s, run }, &**http);
    }
    /// Until idle or paused.
    fn drive(&mut self) {
        for _ in 0..100 {
            if !self.agent.busy() || self.agent.pending().is_some() {
                return;
            }
            self.poll();
        }
        panic!("the agent never finished");
    }
    /// The tool results the `i`th request sends back last.
    fn results(&self, i: usize) -> Vec<Value> {
        let body = self.sent.body(i);
        let msgs = body["messages"].as_array().unwrap().clone();
        msgs.last().unwrap()["content"].as_array().unwrap().iter().filter(|b| b["type"] == "tool_result").cloned().collect()
    }
}

fn delete_p2() -> String {
    fake::claude_tools(&[("get_text", json!({})), ("select_text", json!({"text": P2})), ("execute", json!({"command": "text.delete"}))])
}

#[test]
fn claude_edits_are_tracked_changes_by_claude_and_one_undo_step() {
    let mut r = rig(
        &["The quick fox"],
        vec![
            fake::claude_tools(&[("get_text", json!({})), ("select_text", json!({"text": "quick"})), ("type_text", json!({"text": "slow"}))]),
            fake::claude_tools(&[("execute", json!({"command": "format.bold"}))]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("Replaced “quick” with “slow” and made it bold."),
        ],
    );
    r.ask("make it slow");
    assert!(r.s.doc.settings.track_changes, "tracking is on while the assistant works");
    assert_eq!(r.s.author, AUTHOR);
    r.drive();
    // Only the allowed tools are offered.
    let names: Vec<String> = r.sent.body(0)["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["list_commands", "execute", "batch", "type_text", "select_text", "get_text", "inspect_document", "plan", "ask_user"]);
    // No tool may address another open document.
    assert!(!r.sent.body(0).to_string().contains("\"doc\""));
    assert!(!r.s.doc.settings.track_changes, "tracking is put back");
    assert_eq!(r.s.author, "WordCraft User", "the author is put back");
    assert!(r.s.doc.revisions.iter().any(|rev| rev.author == AUTHOR));
    assert!(accepted(&r.s).contains("slow"));
    assert_eq!(r.s.undo_depth(), 1, "{:?}", r.s.undo_labels());
    r.s.undo();
    assert_eq!(accepted(&r.s), "The quick fox");
    r.s.redo();
    r.s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(accepted(&r.s), "The quick fox");
}

#[test]
fn chatgpt_gets_the_selection_quoted() {
    let (http, sent) = Scripted::new(vec![
        Ok(fake::chatgpt_tools(&[("get_text", json!({})), ("type_text", json!({"text": "Hi there"}))])),
        Ok(fake::chatgpt_tools(&[("get_text", json!({}))])),
        Ok(fake::chatgpt_text("Done.")),
    ]);
    let mut s = session(&["Hello"]);
    s.run("select.all", &json!({})).unwrap();
    let mut run = DocsRun::default();
    let mut agent = Agent::default();
    agent.ask("friendlier", &settings("chatgpt"), &mut DocsWorkspace { session: &mut s, run: &mut run }, &*http).unwrap();
    assert_eq!(s.author, "ChatGPT (gpt-5)");
    for _ in 0..20 {
        agent.poll(&mut DocsWorkspace { session: &mut s, run: &mut run }, &*http);
    }
    assert!(!agent.busy());
    assert!(sent.body(0)["messages"][1]["content"].as_str().unwrap().contains("<selection>\nHello"));
    assert_eq!(accepted(&s), "Hi there");
}

#[test]
fn blocked_commands_and_other_documents_are_refused_and_hidden() {
    let mut r = rig(
        &["Text"],
        vec![
            fake::claude_tools(&[
                ("execute", json!({"command": "file.save", "params": {"path": "/tmp/x.docx"}})),
                ("execute", json!({"command": "review.trackChanges", "params": {"value": false}})),
                ("execute", json!({"command": "edit.undo"})),
                ("execute", json!({"command": "view.switchWindows", "params": {"id": 2}})),
                ("execute", json!({"command": "document.text", "doc": 7})),
                ("save_document", json!({"path": "/etc/passwd"})),
                ("list_commands", json!({"query": "file."})),
            ]),
            fake::claude_text("ok"),
        ],
    );
    r.ask("go");
    r.drive();
    let res = r.results(1);
    assert_eq!(res.len(), 7);
    for x in &res[..6] {
        assert_eq!(x["is_error"], true, "{x}");
    }
    assert!(!res[6]["content"].as_str().unwrap().contains("\"file.save\""), "blocked commands aren't listed");
    assert!(r.s.path.is_none() && !r.s.dirty && r.s.undo_depth() == 0);
}

#[test]
fn edits_are_refused_until_the_document_is_read() {
    let mut r = rig(
        &["Hello"],
        vec![
            fake::claude_tools(&[("type_text", json!({"text": " world"})), ("execute", json!({"command": "format.bold"}))]),
            fake::claude_tools(&[("get_text", json!({})), ("execute", json!({"command": "caret.docEnd"})), ("type_text", json!({"text": " world"}))]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("Added “world”."),
        ],
    );
    r.ask("add world");
    r.drive();
    let refused = r.results(1);
    assert!(refused.iter().all(|x| x["is_error"] == true && x["content"].as_str().unwrap().contains("read the document first")), "{refused:?}");
    assert!(r.results(2).iter().all(|x| x["is_error"] == false));
    assert_eq!(accepted(&r.s), "Hello world");
}

#[test]
fn deleting_a_paragraph_asks_and_allow_once_runs_it() {
    let mut r = rig(&[P1, P2, P3], vec![delete_p2(), fake::claude_tools(&[("get_text", json!({}))]), fake::claude_text("Deleted it.")]);
    r.ask("delete the warehouse paragraph");
    r.drive();
    let Some(Pending::Permission { kind, description }) = r.agent.pending().cloned() else { panic!("{:?}", r.agent.pending()) };
    assert_eq!(kind, PermissionKind::Delete);
    assert!(description.contains("warehouse"), "{description}");
    assert_eq!(accepted(&r.s), format!("{P1}\n{P2}\n{P3}"), "nothing changes while it waits");
    r.decide(Decision::AllowOnce);
    r.drive();
    assert_eq!(accepted(&r.s), format!("{P1}\n\n{P3}"));
    assert_eq!(r.s.undo_depth(), 1, "{:?}", r.s.undo_labels());
    r.s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(accepted(&r.s), format!("{P1}\n{P2}\n{P3}"));
}

#[test]
fn deny_changes_nothing() {
    let mut r = rig(&[P1, P2, P3], vec![delete_p2(), fake::claude_text("I left it.")]);
    r.ask("delete it");
    r.drive();
    r.decide(Decision::Deny);
    r.drive();
    let res = r.results(1);
    assert_eq!(res.len(), 3);
    assert!(res[2]["content"].as_str().unwrap().contains("declined"));
    assert_eq!(accepted(&r.s), format!("{P1}\n{P2}\n{P3}"));
    assert_eq!(r.s.undo_depth(), 0);
}

#[test]
fn rewriting_a_sentence_does_not_ask() {
    let mut r = rig(
        &[P1, P2],
        vec![
            fake::claude_tools(&[
                ("get_text", json!({})),
                ("select_text", json!({"text": P2})),
                ("type_text", json!({"text": "Before the move we worked in an old warehouse whose roof leaked and whose pipes were noisy."})),
                ("select_text", json!({"text": "in the spring"})),
                ("type_text", json!({"text": "in April"})),
            ]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("Rewrote it."),
        ],
    );
    r.ask("rewrite the second paragraph");
    r.drive();
    assert!(r.agent.pending().is_none() && !r.agent.busy());
    let text = accepted(&r.s);
    assert!(text.contains("whose roof leaked") && text.contains("in April") && !text.contains("leaking"), "{text}");
}

#[test]
fn removal_thresholds() {
    let m = |original: usize, own: usize, paras: usize| Measure { original, own, paras, objects: 0 };
    assert!(removal(&m(1000, 0, 5), &m(800, 190, 5), 1000, "").is_none(), "a rewrite");
    assert!(removal(&m(1000, 0, 5), &m(870, 0, 5), 1000, "").is_some(), "a net loss of 130");
    assert!(removal(&m(1000, 0, 5), &m(930, 15, 5), 1000, "").is_some(), "a long passage made much shorter");
    assert!(removal(&m(1000, 0, 5), &m(960, 20, 5), 1000, "").is_none(), "a short shortening");
    assert!(removal(&m(1000, 0, 5), &m(985, 0, 4), 1000, "").is_some(), "a paragraph went");
    assert!(removal(&m(1000, 0, 5), &m(1000, 0, 4), 1000, "").is_none(), "two paragraphs merged");
    assert!(removal(&m(720, 0, 5), &m(690, 0, 5), 1000, "").is_some(), "small deletions add up");
    assert!(removal(&Measure { objects: 2, ..m(1000, 0, 5) }, &m(1000, 0, 5), 1000, "").is_some(), "a picture went");
}

#[test]
fn style_changes_ask_and_ordinary_formatting_does_not() {
    assert!(style_change("format.color", &json!({"color": "FF0000"})));
    assert!(style_change("format.set", &json!({"props": {"size": 14}})));
    assert!(!style_change("format.set", &json!({"props": {"bold": true}})));
    assert!(!style_change("format.set", &json!({"props": "junk"})));
    assert!(!style_change("format.bold", &json!({})));
    assert!(!style_change("para.style", &json!({"style": "Heading1"})));
    let s = session(&["x"]);
    for id in guard::STYLE_COMMANDS {
        assert!(s.registry.get(id).is_some(), "{id} is a command");
    }
    let mut r = rig(
        &["Make this red"],
        vec![
            fake::claude_tools(&[
                ("get_text", json!({})),
                ("select_text", json!({"text": "red"})),
                ("execute", json!({"command": "format.color", "params": {"color": "FF0000"}})),
            ]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("Coloured."),
        ],
    );
    r.ask("make red red");
    r.drive();
    let Some(Pending::Permission { kind, description }) = r.agent.pending().cloned() else { panic!("{:?}", r.agent.pending()) };
    assert_eq!(kind, PermissionKind::Style);
    assert!(description.contains("red"), "{description}");
    r.decide(Decision::AllowOnce);
    r.drive();
    r.s.run("select.text", &json!({"text": "red"})).unwrap();
    assert_eq!(r.s.run("format.state", &json!({})).unwrap()["color"], "FF0000");
}

#[test]
fn edits_outside_the_selection_are_refused() {
    let mut r = rig(
        &[P1, P2, P3],
        vec![
            fake::claude_tools(&[
                ("get_text", json!({})),
                ("select_text", json!({"text": "spring"})),
                ("type_text", json!({"text": "autumn"})),
                ("select_text", json!({"text": "leaking"})),
                ("type_text", json!({"text": "dripping"})),
                ("select_text", json!({"text": "concerts"})),
                ("type_text", json!({"text": "plays"})),
            ]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("ok"),
        ],
    );
    r.s.run("select.text", &json!({"text": P2})).unwrap();
    r.ask("fix the wording");
    r.drive();
    let errs: Vec<bool> = r.results(1).iter().map(|x| x["is_error"] == true).collect();
    assert_eq!(errs, [false, false, true, false, false, false, true]);
    let text = accepted(&r.s);
    assert!(text.starts_with(P1) && text.ends_with(P3) && text.contains("dripping"), "{text}");
}

#[test]
fn a_read_only_document_refuses_edits() {
    let mut r =
        rig(&["Hello"], vec![fake::claude_tools(&[("get_text", json!({})), ("type_text", json!({"text": "X"}))]), fake::claude_text("Can't.")]);
    r.s.viewing = true;
    r.ask("change it");
    r.drive();
    let res = r.results(1);
    assert_eq!(res[0]["is_error"], false, "reading works");
    assert_eq!(res[1]["is_error"], true);
    assert!(res[1]["content"].as_str().unwrap().contains("read only"), "{res:?}");
    assert_eq!(accepted(&r.s), "Hello");
}

#[test]
fn the_users_typing_after_a_request_is_its_own_undo_step() {
    let mut r = rig(
        &["Text"],
        vec![
            fake::claude_tools(&[("get_text", json!({})), ("execute", json!({"command": "caret.docEnd"})), ("type_text", json!({"text": " AI"}))]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("done"),
        ],
    );
    r.ask("add");
    r.drive();
    r.s.run("text.insert", &json!({"text": " me"})).unwrap();
    assert_eq!(r.s.undo_depth(), 2, "{:?}", r.s.undo_labels());
}

// The app: the button, the frames, the saved name.

fn app_with(replies: Vec<String>) -> WordApp {
    let (http, _) = Scripted::new(replies.into_iter().map(Ok).collect());
    let services = Services { assistant: Some(http), ..Default::default() };
    let mut app = WordApp::new(session(&["Hello"]), services);
    // With a key the pane opens on the chat (on Settings it would fetch the model list).
    app.assistant.ui = craft_assistant::AssistantUi::with_settings(settings("claude"));
    app
}

fn frames(app: &mut WordApp, n: usize) {
    let ctx = egui::Context::default();
    for _ in 0..n {
        ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx())).textures_delta.clear();
    }
}

#[test]
fn ui_assistant_needs_the_web_transport() {
    let mut a = WordApp::new(session(&["x"]), Services::default());
    assert!(!super::available(&a));
    assert!(a.run("ui.assistant", json!({})).is_err());
    let mut a = app_with(vec![]);
    assert!(super::available(&a));
    assert_eq!(a.run("ui.assistant", json!({})).unwrap()["open"], true);
    assert_eq!(a.run("ui.assistant", json!({})).unwrap()["open"], false);
    assert_eq!(a.run("ui.assistant", json!({"open": true})).unwrap()["open"], true);
    for junk in [json!({"open": 3, "ask": 5, "stop": "x", "clear": null}), json!([1, 2]), json!(null), json!({"ask": ""})] {
        let _ = a.run("ui.assistant", junk);
    }
}

#[test]
fn asking_runs_through_logic_frames_and_reports_no_settings() {
    let mut a = app_with(vec![
        fake::claude_tools(&[("get_text", json!({})), ("type_text", json!({"text": "Hi "}))]),
        fake::claude_tools(&[("get_text", json!({}))]),
        fake::claude_text("Done"),
    ]);
    let r = a.run("ui.assistant", json!({"ask": "Say hi"})).unwrap();
    assert_eq!((r["open"].clone(), r["busy"].clone()), (json!(true), json!(true)));
    frames(&mut a, 8);
    let r = a.run("ui.assistant", json!({"open": true})).unwrap();
    assert_eq!(r["busy"], false, "{r}");
    assert!(accepted(&a.session).contains("Hi"));
    let kinds: Vec<&str> = r["log"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["user", "action", "action", "action", "assistant"]);
    assert_eq!(r["log"][4]["text"], "Done");
    assert!(!r.to_string().contains("test-key") && !r.to_string().contains("apiKey"));
    assert_eq!(a.run("ui.assistant", json!({"clear": true})).unwrap()["log"], json!([]));
}

#[test]
fn prefs_keep_the_users_name_while_a_request_runs() {
    let mut a = app_with(vec![fake::claude_text("Done")]);
    a.session.author = "Ana Writer".into();
    a.run("ui.assistant", json!({"ask": "Hello"})).unwrap();
    assert_eq!(a.session.author, AUTHOR, "edits are the model's while it runs");
    assert_eq!(a.prefs().author.as_deref(), Some("Ana Writer"));
    frames(&mut a, 3);
    assert!(!a.assistant.ui.agent.busy());
    assert_eq!(a.session.author, "Ana Writer");
}

#[test]
fn the_pane_draws_when_open() {
    let mut a = app_with(vec![]);
    a.assistant.ui.open = true;
    a.assistant.ui.agent.log.push(Entry::Assistant("A reply to read".into()));
    let texts = drawn(&mut a);
    assert!(texts.contains("A reply to read") && texts.contains("New chat"), "{texts}");
    a.run("ui.assistant", json!({"clear": true})).unwrap();
    assert!(drawn(&mut a).contains("Rewrite"), "an empty chat offers the quick actions");
    a.assistant.ui.open = false;
    assert!(!drawn(&mut a).contains("New chat"));
}

/// The text the pane draws, after a few frames.
fn drawn(a: &mut WordApp) -> String {
    fn collect(shape: &egui::epaint::Shape, out: &mut String) {
        match shape {
            egui::epaint::Shape::Text(t) => {
                out.push_str(t.galley.text());
                out.push('\n');
            }
            egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    // The whole window: the pane host decides whether the Assistant pane is shown.
    let ctx = crate::test_harness::context();
    let mut texts = String::new();
    for _ in 0..3 {
        let input =
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0))), ..Default::default() };
        let shapes = crate::test_harness::pass_shapes(&ctx, a, input);
        texts.clear();
        shapes.iter().for_each(|c| collect(&c.shape, &mut texts));
    }
    texts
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
    // Frames of the whole window; where `part` is drawn in the last.
    let run = |app: &mut WordApp, ctx: &egui::Context, events: Vec<Event>, part: &str| {
        let mut at = None;
        for e in [events, vec![], vec![]] {
            let shapes = crate::test_harness::pass_shapes(ctx, app, input(e));
            at = shapes.iter().find_map(|c| find(&c.shape, part));
        }
        at
    };
    let ctx = crate::test_harness::context();
    let mut desktop = WordApp::new(session(&["x"]), Services::default());
    for _ in 0..3 {
        run(&mut desktop, &ctx, vec![], "Dictate");
    }
    assert!(run(&mut desktop, &ctx, vec![], "Dictate").is_some(), "the Home tab is drawn");
    assert!(run(&mut desktop, &ctx, vec![], "Assistant").is_none(), "no button on the desktop");
    let ctx = crate::test_harness::context();
    let mut web = app_with(vec![]);
    for _ in 0..3 {
        run(&mut web, &ctx, vec![], "Assistant");
    }
    let at = run(&mut web, &ctx, vec![], "Assistant").expect("the button is drawn").center();
    let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    run(&mut web, &ctx, vec![Event::PointerMoved(at), press(true)], "");
    run(&mut web, &ctx, vec![press(false)], "");
    assert!(web.assistant.ui.open, "the button opens the pane");
    assert!(run(&mut web, &ctx, vec![], "New chat").is_some(), "the pane shows");
}

/// The app's Assistant starts with the settings stored in this browser.
#[test]
fn a_new_app_loads_the_stored_settings() {
    craft_assistant::store::save(&settings("chatgpt"));
    assert!(super::State::default().ui.settings == settings("chatgpt"));
}

/// Co-editing: everyone's copy names an edit's sender (the relay sees to that), so the edits stay
/// the person's own, as their own Suggesting: the document's settings, which are everyone's, are
/// left alone.
#[test]
fn co_editing_suggests_under_the_persons_name_and_leaves_the_document_settings() {
    let mut r = rig(
        &["Hello"],
        vec![
            fake::claude_tools(&[("get_text", json!({})), ("execute", json!({"command": "caret.docEnd"})), ("type_text", json!({"text": " world"}))]),
            fake::claude_tools(&[("get_text", json!({}))]),
            fake::claude_text("done"),
        ],
    );
    r.s.set_collab(true);
    r.s.author = "Ann".into();
    r.ask("add");
    assert_eq!(r.s.author, "Ann", "the relay names the sender anyway");
    assert!(!r.s.doc.settings.track_changes, "the document's Track Changes is everyone's");
    assert!(r.s.tracking(), "the person's own Suggesting is on");
    r.drive();
    assert_eq!(r.s.collab_track(), None, "put back as it was");
    assert!(r.s.doc.revisions.iter().all(|rev| rev.author == "Ann"));
    assert!(!r.s.doc.revisions.is_empty(), "the edit is a tracked change");
}
