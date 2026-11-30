//! A toy app for the agent and pane tests: the document is a list of lines.

use serde_json::{Value, json};

use crate::agent::{AppKind, CallCx, Called, PermissionKind, Workspace};
use crate::wire::ToolCall;

#[derive(Default)]
pub(crate) struct Toy {
    pub doc: Vec<String>,
    pub selection: Option<String>,
    pub began: Vec<String>,
    pub ended: usize,
}

impl Toy {
    pub fn with(lines: &[&str]) -> Self {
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
