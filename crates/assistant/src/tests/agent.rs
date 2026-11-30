use std::sync::mpsc::{Receiver, Sender, channel};

use serde_json::{Value, json};

use super::settings;
use crate::agent::{Agent, AppKind, CallCx, Called, Decision, Entry, Pending, PermissionKind, PlanStep, Workspace};
use crate::fake::{self, Scripted};
use crate::http::{Event, Http};
use crate::wire::{HttpRequest, ToolCall};

/// A toy app: the document is a list of lines.
#[derive(Default)]
struct Toy {
    doc: Vec<String>,
    selection: Option<String>,
    began: Vec<String>,
    ended: usize,
}

impl Toy {
    fn with(lines: &[&str]) -> Self {
        Toy { doc: lines.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }
}

fn done(text: impl Into<String>, is_error: bool, read: bool, edited: bool) -> Called {
    Called::Done { text: text.into(), is_error, read, edited }
}

impl Workspace for Toy {
    fn app(&self) -> AppKind {
        AppKind::Docs
    }
    fn tools(&self) -> Vec<Value> {
        let t = |name: &str, title: &str| json!({"name": name, "title": title, "description": title, "inputSchema": {"type": "object"}});
        vec![t("read", "Read the document"), t("append", "Add a line"), t("remove", "Remove a line")]
    }
    fn call(&mut self, call: &ToolCall, cx: &CallCx) -> Called {
        match call.name.as_str() {
            "read" => done(self.doc.join("\n"), false, true, false),
            _ if !cx.read => done("Refused: read the document first.", true, false, false),
            "append" => {
                self.doc.push(call.args["text"].as_str().unwrap_or("").to_string());
                done("Added.", false, false, true)
            }
            "remove" => {
                let i = call.args["index"].as_u64().unwrap_or(0) as usize;
                if !cx.allows(PermissionKind::Delete) {
                    return Called::Ask { kind: PermissionKind::Delete, description: format!("Remove line {i}") };
                }
                self.doc.remove(i);
                done("Removed.", false, false, true)
            }
            other => done(format!("no tool {other}"), true, false, false),
        }
    }
    fn context(&self) -> Option<String> {
        self.selection.clone()
    }
    fn begin(&mut self, author: &str) {
        self.began.push(author.to_string());
    }
    fn end(&mut self) {
        self.ended += 1;
    }
}

/// Run until the agent is idle or paused.
fn drive(agent: &mut Agent, ws: &mut Toy, http: &Http) {
    for _ in 0..200 {
        if !agent.busy() || agent.pending().is_some() {
            return;
        }
        agent.poll(ws, http);
    }
    panic!("agent never finished");
}

fn tool_results(body: &Value) -> Vec<(String, bool)> {
    let msgs = body["messages"].as_array().unwrap();
    let last = msgs.last().unwrap();
    last["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["type"] == "tool_result")
        .map(|b| (b["content"].as_str().unwrap().to_string(), b["is_error"].as_bool().unwrap()))
        .collect()
}

#[test]
fn reads_then_edits_then_summarizes() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new(vec![
        Ok(fake::claude_tools(&[("read", json!({}))])),
        Ok(fake::claude_tools(&[("append", json!({"text": "two"}))])),
        Ok(fake::claude_tools(&[("read", json!({}))])),
        Ok(fake::claude_text("Added a line.")),
    ]);
    let mut agent = Agent::default();
    agent.ask("add two", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.doc, ["one", "two"]);
    assert_eq!(sent.len(), 4);
    assert_eq!(tool_results(&sent.body(1)), [("one".to_string(), false)]);
    assert_eq!(agent.log.first(), Some(&Entry::User("add two".into())));
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("Added a line.".into())));
    assert!(agent.log.contains(&Entry::Action { label: "Add a line".into(), detail: "two".into(), ok: true }));
    // Every request streams, and carries the tools and the system prompt.
    let b = sent.body(0);
    assert_eq!(b["stream"], true);
    let names: Vec<&str> = b["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["read", "append", "remove", "plan", "ask_user"]);
    assert!(b["system"].as_str().unwrap().contains("Craft Docs"));
    assert!(!agent.busy());
}

#[test]
fn begin_gets_provider_and_model_as_author_and_end_runs_once() {
    let mut ws = Toy::with(&["one"]);
    let (http, _) = Scripted::new(vec![Ok(fake::claude_text("hi")), Ok(fake::chatgpt_text("hello"))]);
    let mut agent = Agent::default();
    agent.ask("hi", &settings("claude"), &mut ws, &*http).unwrap();
    assert_eq!(ws.began, ["Claude (claude-sonnet-5-5)"]);
    assert_eq!(ws.ended, 0);
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.ended, 1);
    agent.ask("hi", &settings("chatgpt"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.began, ["Claude (claude-sonnet-5-5)", "ChatGPT (gpt-5)"]);
    assert_eq!(ws.ended, 2);
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("hello".into())));
}

#[test]
fn the_selection_is_quoted_into_the_message() {
    let mut ws = Toy::with(&["one"]);
    ws.selection = Some("Selected: B2:C3".into());
    let (http, sent) = Scripted::new(vec![Ok(fake::chatgpt_text("ok"))]);
    let mut agent = Agent::default();
    agent.ask("explain", &settings("chatgpt"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(sent.body(0)["messages"][1]["content"], "explain\n\n<selection>\nSelected: B2:C3\n</selection>");
    // The log shows what the user typed, not the quote.
    assert_eq!(agent.log[0], Entry::User("explain".into()));
}

#[test]
fn edit_before_read_is_refused() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new(vec![Ok(fake::chatgpt_tools(&[("append", json!({"text": "x"}))])), Ok(fake::chatgpt_text("sorry"))]);
    let mut agent = Agent::default();
    agent.ask("add", &settings("chatgpt"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.doc, ["one"]);
    let msgs = sent.body(1)["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.last().unwrap()["content"], "Refused: read the document first.");
    assert!(agent.log.contains(&Entry::Action { label: "Add a line".into(), detail: "x".into(), ok: false }));
}

#[test]
fn ask_user_pauses_and_answer_resumes() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new(vec![
        Ok(fake::claude_tools(&[("ask_user", json!({"question": "Formal or casual?", "options": ["Formal", " ", "Casual"]}))])),
        Ok(fake::claude_text("Going formal.")),
    ]);
    let mut agent = Agent::default();
    agent.ask("rewrite", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(agent.pending(), Some(&Pending::Question { question: "Formal or casual?".into(), options: vec!["Formal".into(), "Casual".into()] }));
    assert!(agent.busy());
    assert_eq!(sent.len(), 1, "nothing is sent while the question waits");
    agent.answer("Formal", &mut ws, &*http);
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(tool_results(&sent.body(1)), [("Formal".to_string(), false)]);
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("Going formal.".into())));
}

#[test]
fn permission_deny_keeps_doc_and_tells_model() {
    let mut ws = Toy::with(&["one", "two"]);
    let (http, sent) =
        Scripted::new(vec![Ok(fake::claude_tools(&[("read", json!({})), ("remove", json!({"index": 0}))])), Ok(fake::claude_text("Left it."))]);
    let mut agent = Agent::default();
    agent.ask("tidy", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(agent.pending(), Some(&Pending::Permission { kind: PermissionKind::Delete, description: "Remove line 0".into() }));
    agent.decide(Decision::Deny, &mut ws, &*http);
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.doc, ["one", "two"]);
    let results = tool_results(&sent.body(1));
    assert_eq!(results.len(), 2);
    assert!(results[1].0.contains("declined") && results[1].1, "{results:?}");
    assert!(agent.log.contains(&Entry::Permission { kind: PermissionKind::Delete, description: "Remove line 0".into(), granted: false }));
}

#[test]
fn allow_once_asks_again_but_allow_for_request_does_not() {
    let mut ws = Toy::with(&["a", "b", "c", "d"]);
    let removes = |n: usize| fake::claude_tools(&(0..n).map(|_| ("remove", json!({"index": 0}))).collect::<Vec<_>>());
    let (http, _) = Scripted::new(vec![
        Ok(fake::claude_tools(&[("read", json!({}))])),
        Ok(removes(3)),
        Ok(fake::claude_text("done")),
        Ok(fake::claude_text("checked")),
    ]);
    let mut agent = Agent::default();
    agent.ask("clear", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    agent.decide(Decision::AllowOnce, &mut ws, &*http);
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.doc, ["b", "c", "d"]);
    assert!(matches!(agent.pending(), Some(Pending::Permission { .. })), "allowed once: the next removal asks again");
    agent.decide(Decision::AllowForRequest, &mut ws, &*http);
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(ws.doc, ["d"]);
    assert!(!agent.busy());
}

#[test]
fn stop_answers_unrun_calls_and_calls_end() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) =
        Scripted::new(vec![Ok(fake::claude_tools(&[("ask_user", json!({"question": "Sure?"})), ("read", json!({}))])), Ok(fake::claude_text("ok"))]);
    let mut agent = Agent::default();
    agent.ask("go", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert!(agent.pending().is_some());
    agent.stop(&mut ws);
    assert!(!agent.busy());
    assert_eq!(ws.ended, 1);
    // The next request still has a result for every call.
    agent.ask("again", &settings("claude"), &mut ws, &*http).unwrap();
    let b = sent.body(1);
    let msgs = b["messages"].as_array().unwrap();
    let results: Vec<&Value> = msgs[2]["content"].as_array().unwrap().iter().filter(|c| c["type"] == "tool_result").collect();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r["content"].as_str().unwrap().contains("stopped")));
    drive(&mut agent, &mut ws, &*http);
}

#[test]
fn stops_after_25_rounds() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new((0..40).map(|_| Ok(fake::claude_tools(&[("read", json!({}))]))).collect());
    let mut agent = Agent::default();
    agent.ask("loop", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert!(!agent.busy());
    assert_eq!(sent.len(), 25);
    assert!(matches!(agent.log.last(), Some(Entry::Error(e)) if e.contains("25")));
    assert_eq!(ws.ended, 1);
}

#[test]
fn old_tool_output_is_elided() {
    let mut ws = Toy::with(&["x".repeat(500).as_str()]);
    let mut replies: Vec<Result<String, String>> = (0..5).map(|_| Ok(fake::claude_tools(&[("read", json!({}))]))).collect();
    replies.push(Ok(fake::claude_text("done")));
    let (http, sent) = Scripted::new(replies);
    let mut agent = Agent::default();
    agent.ask("read a lot", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    let b = sent.body(5);
    let results: Vec<String> = b["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter(|c| c["type"] == "tool_result")
        .map(|c| c["content"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(results.len(), 5);
    assert!(results[..2].iter().all(|r| r == "[earlier tool output elided]"), "{results:?}");
    assert!(results[2..].iter().all(|r| r.len() == 500));
}

#[test]
fn unknown_and_blocked_tools_are_errors_and_the_loop_continues() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) =
        Scripted::new(vec![Ok(fake::chatgpt_tools(&[("save_document", json!({"path": "/etc/x"}))])), Ok(fake::chatgpt_text("Can't save."))]);
    let mut agent = Agent::default();
    agent.ask("save", &settings("chatgpt"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    let msgs = sent.body(1)["messages"].as_array().unwrap().clone();
    assert!(msgs.last().unwrap()["content"].as_str().unwrap().contains("unknown tool `save_document`"));
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("Can't save.".into())));
}

#[test]
fn the_plan_tool_keeps_the_plan() {
    let mut ws = Toy::with(&["one"]);
    let plan = json!({"steps": [{"text": "Read", "done": true}, {"text": " Edit ", "done": false}]});
    let (http, _) = Scripted::new(vec![Ok(fake::claude_tools(&[("plan", plan)])), Ok(fake::claude_text("ok"))]);
    let mut agent = Agent::default();
    agent.ask("go", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(agent.plan(), [PlanStep { text: "Read".into(), done: true }, PlanStep { text: "Edit".into(), done: false }]);
}

#[test]
fn an_edit_not_read_back_gets_one_reminder() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new(vec![
        Ok(fake::claude_tools(&[("read", json!({})), ("append", json!({"text": "two"}))])),
        Ok(fake::claude_text("Done.")),
        Ok(fake::claude_text("Checked.")),
    ]);
    let mut agent = Agent::default();
    agent.ask("add", &settings("claude"), &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    assert_eq!(sent.len(), 3);
    let last = sent.body(2)["messages"].as_array().unwrap().last().unwrap().clone();
    assert!(last["content"].as_array().unwrap().iter().any(|c| c["text"].as_str().is_some_and(|t| t.contains("<system-reminder>"))));
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("Checked.".into())));
}

#[test]
fn streamed_text_shows_before_the_reply_is_done() {
    let mut ws = Toy::with(&["one"]);
    let (tx, rx) = channel::<Event>();
    let slot = std::cell::RefCell::new(Some(rx));
    let http = move |_: HttpRequest| -> Receiver<Event> { slot.borrow_mut().take().unwrap_or_else(|| channel().1) };
    let mut agent = Agent::default();
    agent.ask("hi", &settings("claude"), &mut ws, &http).unwrap();
    // Two text events; the first arrives with half of the second.
    let delta = |t: &str| format!("data: {}\n\n", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": t}}));
    let start = format!("data: {}\n\n", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
    let body = format!("{start}{}{}data: {{\"type\":\"message_stop\"}}\n\n", delta("Hello th"), delta("ere"));
    let (a, b) = body.as_bytes().split_at(body.find("ere\"").unwrap());
    send(&tx, a);
    assert!(agent.poll(&mut ws, &http));
    assert_eq!(agent.streaming(), Some("Hello th"));
    assert!(agent.busy());
    send(&tx, b);
    tx.send(Event::Done).unwrap();
    agent.poll(&mut ws, &http);
    assert_eq!(agent.streaming(), None);
    assert_eq!(agent.log.last(), Some(&Entry::Assistant("Hello there".into())));
}

fn send(tx: &Sender<Event>, bytes: &[u8]) {
    tx.send(Event::Chunk(bytes.to_vec())).unwrap();
}

#[test]
fn http_failure_is_logged_without_the_key() {
    let mut ws = Toy::with(&["one"]);
    let key = "sk-test-0123456789abcdefghij";
    let mut s = settings("chatgpt");
    s.current_mut().api_key = key.into();
    let (http, _) = Scripted::new(vec![Err(format!("HTTP 401: Incorrect API key provided: {key}."))]);
    let mut agent = Agent::default();
    agent.ask("hi", &s, &mut ws, &*http).unwrap();
    drive(&mut agent, &mut ws, &*http);
    let Some(Entry::Error(e)) = agent.log.last() else { panic!("{:?}", agent.log) };
    assert!(!e.contains(key) && e.contains("[your key]"), "{e}");
    assert_eq!(ws.ended, 1);
}

#[test]
fn asking_needs_a_key_text_and_an_idle_agent() {
    let mut ws = Toy::with(&["one"]);
    let (http, sent) = Scripted::new(vec![Ok(fake::claude_text("a"))]);
    let mut agent = Agent::default();
    let none = crate::providers::Settings::default();
    assert!(agent.ask("hi", &none, &mut ws, &*http).is_err());
    assert!(matches!(agent.log.last(), Some(Entry::Error(e)) if e.contains("API key")));
    assert!(agent.ask("   ", &settings("claude"), &mut ws, &*http).is_err());
    agent.ask("hi", &settings("claude"), &mut ws, &*http).unwrap();
    assert!(agent.ask("again", &settings("claude"), &mut ws, &*http).is_err());
    assert_eq!(sent.len(), 1);
    assert!(ws.began.len() == 1);
    agent.clear(&mut ws);
    assert!(agent.log.is_empty() && !agent.busy());
}

#[test]
fn hostile_streams_end_the_request_cleanly() {
    for body in ["", "not json", "data: {broken\n\n", "data: {\"type\":\"message_stop\"}\n\n"] {
        let mut ws = Toy::with(&["one"]);
        let (http, _) = Scripted::new(vec![Ok(body.to_string())]);
        let mut agent = Agent::default();
        agent.ask("hi", &settings("claude"), &mut ws, &*http).unwrap();
        drive(&mut agent, &mut ws, &*http);
        assert!(!agent.busy(), "{body}");
        assert_eq!(ws.ended, 1, "{body}");
    }
}
