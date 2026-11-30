//! Streamed replies (server-sent events): text shows as it arrives, tool calls are put together
//! from their pieces, and the result is the same [`Reply`] a whole body gives.
//!
//! Bytes arrive in any pieces (a piece may end inside a character or a line), so events are cut
//! from a byte buffer and read only once whole. A server that ignores `stream` answers with one
//! JSON body; that is read as a whole reply at the end.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::providers::Protocol;
use crate::wire::{self, Reply, ToolCall};

/// Most tool calls taken from one reply.
const MAX_CALLS: usize = 64;
/// Most bytes kept for one event, or for a body that isn't a stream.
const MAX_BUFFER: usize = 16 << 20;

/// What the UI can show before the reply is complete.
#[derive(Clone, Debug, PartialEq)]
pub enum Delta {
    Text(String),
}

#[derive(Default)]
struct Partial {
    id: String,
    name: String,
    args: String,
}

#[derive(Clone, Copy)]
enum Block {
    Text,
    Tool(usize),
}

/// One streamed reply being read.
pub struct Stream {
    protocol: Protocol,
    buf: Vec<u8>,
    /// Every byte (until it is clearly a stream), for a body that turns out to be plain JSON.
    whole: Vec<u8>,
    events: bool,
    text: String,
    calls: Vec<Partial>,
    /// Anthropic: content block index → what it is. OpenAI: tool call index → slot.
    blocks: BTreeMap<u64, Block>,
    done: bool,
    error: Option<String>,
}

impl Stream {
    pub fn new(protocol: Protocol) -> Self {
        Stream {
            protocol,
            buf: Vec::new(),
            whole: Vec::new(),
            events: false,
            text: String::new(),
            calls: Vec::new(),
            blocks: BTreeMap::new(),
            done: false,
            error: None,
        }
    }

    /// Take in the next bytes; returns the text that became known.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Delta> {
        // A carriage return is never inside an event's JSON (it would be escaped there).
        let bytes = bytes.iter().copied().filter(|b| *b != b'\r');
        if !self.events && self.whole.len() < MAX_BUFFER {
            self.whole.extend(bytes.clone());
        }
        self.buf.extend(bytes);
        let mut out = Vec::new();
        while let Some(end) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let event: Vec<u8> = self.buf.drain(..end + 2).collect();
            self.event(&event, &mut out);
        }
        if self.buf.len() > MAX_BUFFER {
            self.buf.clear();
            self.fail("A reply event was too long.".into());
        }
        out
    }

    /// The reply, once the stream has ended.
    pub fn finish(mut self) -> Result<Reply, String> {
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            self.event(&rest, &mut Vec::new());
        }
        if let Some(e) = self.error {
            return Err(e);
        }
        if !self.events {
            return wire::parse(self.protocol, &String::from_utf8_lossy(&self.whole));
        }
        if !self.done {
            return Err("The reply ended early (the connection was cut). Try again.".into());
        }
        let mut calls: Vec<ToolCall> = self.calls.into_iter().map(|p| ToolCall { id: p.id, name: p.name, args: wire::args_of(&p.args) }).collect();
        wire::name_calls(&mut calls);
        Ok(Reply { text: self.text, calls })
    }

    fn fail(&mut self, e: String) {
        if self.error.is_none() {
            self.error = Some(e);
        }
    }

    /// One event: its `data:` lines joined.
    fn event(&mut self, raw: &[u8], out: &mut Vec<Delta>) {
        let raw = String::from_utf8_lossy(raw);
        let data: Vec<&str> = raw.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
        if data.is_empty() {
            return;
        }
        self.events = true;
        self.whole = Vec::new();
        let data = data.join("\n");
        if data.trim() == "[DONE]" {
            self.done = true;
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(&data) else { return };
        if v.get("error").is_some_and(|e| !e.is_null()) {
            self.fail(wire::error_message(&data));
            return;
        }
        match self.protocol {
            Protocol::Anthropic => self.anthropic(&v, out),
            Protocol::OpenAi => self.openai(&v, out),
        }
    }

    fn show(&mut self, t: &str, out: &mut Vec<Delta>) {
        if !t.is_empty() {
            self.text.push_str(t);
            out.push(Delta::Text(t.to_string()));
        }
    }

    /// A new tool call slot, or `None` past [`MAX_CALLS`].
    fn slot(&mut self, id: &str, name: &str) -> Option<usize> {
        if self.calls.len() >= MAX_CALLS {
            return None;
        }
        self.calls.push(Partial { id: id.to_string(), name: name.to_string(), args: String::new() });
        Some(self.calls.len() - 1)
    }

    fn anthropic(&mut self, v: &Value, out: &mut Vec<Delta>) {
        let index = v.get("index").and_then(Value::as_u64);
        match v.get("type").and_then(Value::as_str) {
            Some("content_block_start") => {
                let (Some(i), Some(b)) = (index, v.get("content_block")) else { return };
                self.anthropic_start(i, b, out);
            }
            Some("content_block_delta") => {
                let (Some(i), Some(d)) = (index, v.get("delta")) else { return };
                self.anthropic_delta(i, d, out);
            }
            Some("message_stop") => self.done = true,
            _ => {}
        }
    }

    fn anthropic_start(&mut self, i: u64, b: &Value, out: &mut Vec<Delta>) {
        let s = |k: &str| b.get(k).and_then(Value::as_str).unwrap_or("");
        match s("type") {
            "text" => {
                if !self.text.is_empty() {
                    self.show("\n", out);
                }
                self.blocks.insert(i, Block::Text);
                let t = s("text").to_string();
                self.show(&t, out);
            }
            "tool_use" => {
                let (id, name) = (s("id").to_string(), s("name").to_string());
                if let Some(slot) = self.slot(&id, &name) {
                    self.blocks.insert(i, Block::Tool(slot));
                }
            }
            _ => {}
        }
    }

    fn anthropic_delta(&mut self, i: u64, d: &Value, out: &mut Vec<Delta>) {
        let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        match (self.blocks.get(&i).copied(), d.get("type").and_then(Value::as_str)) {
            (Some(Block::Text), Some("text_delta")) => self.show(&s("text"), out),
            (Some(Block::Tool(slot)), Some("input_json_delta")) => {
                if let Some(p) = self.calls.get_mut(slot) {
                    p.args.push_str(&s("partial_json"));
                }
            }
            _ => {}
        }
    }

    fn openai(&mut self, v: &Value, out: &mut Vec<Delta>) {
        let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else { return };
        if choice.get("finish_reason").is_some_and(|f| !f.is_null()) {
            self.done = true;
        }
        let Some(delta) = choice.get("delta") else { return };
        if let Some(t) = delta.get("content").and_then(Value::as_str) {
            self.show(t, out);
        }
        for c in delta.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
            self.openai_call(c);
        }
    }

    fn openai_call(&mut self, c: &Value) {
        let Some(i) = c.get("index").and_then(Value::as_u64) else { return };
        let f = c.get("function");
        let s = |v: Option<&Value>, k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).unwrap_or("").to_string();
        let slot = match self.blocks.get(&i) {
            Some(Block::Tool(slot)) => *slot,
            _ => {
                let Some(slot) = self.slot(&s(Some(c), "id"), &s(f, "name")) else { return };
                self.blocks.insert(i, Block::Tool(slot));
                slot
            }
        };
        if let Some(p) = self.calls.get_mut(slot) {
            if p.id.is_empty() {
                p.id = s(Some(c), "id");
            }
            if p.name.is_empty() {
                p.name = s(f, "name");
            }
            p.args.push_str(&s(f, "arguments"));
        }
    }
}
