//! A scripted provider for tests (this crate's and the apps'): it answers requests in order with
//! streamed bodies and keeps what was sent.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

use crate::http::{Event, Http};
use crate::wire::HttpRequest;

/// The requests a [`Scripted`] transport received.
#[derive(Clone, Default)]
pub struct Sent(Rc<RefCell<Vec<HttpRequest>>>);

impl Sent {
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The `i`th request's JSON body (`Value::Null` when there is none).
    pub fn body(&self, i: usize) -> Value {
        self.0.borrow().get(i).and_then(|r| serde_json::from_str(&r.body).ok()).unwrap_or(Value::Null)
    }
    /// The `i`th request's URL and headers.
    pub fn request(&self, i: usize) -> Option<(String, Vec<(String, String)>)> {
        self.0.borrow().get(i).map(|r| (r.url.clone(), r.headers.clone()))
    }
}

pub struct Scripted;

impl Scripted {
    /// A transport answering each request with the next reply: `Ok` a body (sent in two pieces,
    /// then `Done`), `Err` a failure. Past the last reply a request gets no answer.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(replies: Vec<Result<String, String>>) -> (Box<Http>, Sent) {
        let queue = Rc::new(RefCell::new(VecDeque::from(replies)));
        let sent = Sent::default();
        let log = sent.clone();
        let http = move |req: HttpRequest| -> Receiver<Event> {
            log.0.borrow_mut().push(req);
            let (tx, rx) = channel();
            match queue.borrow_mut().pop_front() {
                Some(Ok(body)) => {
                    let (a, b) = body.as_bytes().split_at(body.len() / 2);
                    let _ = tx.send(Event::Chunk(a.to_vec()));
                    let _ = tx.send(Event::Chunk(b.to_vec()));
                    let _ = tx.send(Event::Done);
                }
                Some(Err(e)) => {
                    let _ = tx.send(Event::Failed(e));
                }
                // Keep the sender alive so the request just waits.
                None => std::mem::forget(tx),
            }
            rx
        };
        (Box::new(http), sent)
    }
}

fn event(data: Value) -> String {
    format!("data: {data}\n\n")
}

/// Claude streaming `text`.
pub fn claude_text(text: &str) -> String {
    claude(text, &[])
}

/// Claude calling `calls` (name, arguments), in order.
pub fn claude_tools(calls: &[(&str, Value)]) -> String {
    claude("", calls)
}

fn claude(text: &str, calls: &[(&str, Value)]) -> String {
    let mut out = event(json!({"type": "message_start", "message": {"content": []}}));
    let mut i = 0;
    if !text.is_empty() {
        out += &event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
        out += &event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}));
        i = 1;
    }
    for (k, (name, args)) in calls.iter().enumerate() {
        let index = i + k;
        out += &event(
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": format!("toolu_{index}"), "name": name, "input": {}}}),
        );
        out +=
            &event(json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": args.to_string()}}));
    }
    out + &event(json!({"type": "message_stop"}))
}

/// ChatGPT streaming `text`.
pub fn chatgpt_text(text: &str) -> String {
    event(json!({"choices": [{"index": 0, "delta": {"content": text}}]}))
        + &event(json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}))
        + "data: [DONE]\n\n"
}

/// ChatGPT calling `calls` (name, arguments), in order.
pub fn chatgpt_tools(calls: &[(&str, Value)]) -> String {
    let mut out = String::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        out += &event(
            json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": i, "id": format!("call_{i}"), "type": "function", "function": {"name": name, "arguments": args.to_string()}}]}}]}),
        );
    }
    out + &event(json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]})) + "data: [DONE]\n\n"
}
