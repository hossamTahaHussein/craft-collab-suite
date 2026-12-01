//! The channel itself, over `postMessage` to the same-origin parent.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::{Closure, JsValue};

use crate::{Call, Reply};

/// The suite's messages with the page that frames the editor. Clones share the one channel.
#[derive(Clone)]
pub struct PageChannel {
    prefix: &'static str,
    parent: web_sys::Window,
    origin: String,
    calls: Rc<RefCell<VecDeque<Call>>>,
    collab: Rc<RefCell<VecDeque<String>>>,
}

impl PageChannel {
    /// The channel to the page framing this editor (`?host=parent`, same origin), listening from
    /// now on; `wake` runs when a message arrives, to bring the next frame. `None` when the editor
    /// isn't framed by a page on its own origin.
    pub fn connect(prefix: &'static str, wake: impl Fn() + 'static) -> Option<Self> {
        let window = web_sys::window()?;
        let query = window.location().search().unwrap_or_default();
        if !web_sys_query_has_parent_host(&query) {
            return None;
        }
        let parent = window.parent().ok().flatten()?;
        if js_sys::Object::is(&parent, &window) {
            return None;
        }
        let origin = window.location().origin().ok()?;
        if origin == "null" || parent.location().origin().ok()? != origin {
            return None;
        }
        let channel = Self { prefix, parent, origin, calls: Rc::default(), collab: Rc::default() };
        channel.listen(&window, wake);
        Some(channel)
    }

    /// The API calls the page sent since the last frame.
    pub fn take_calls(&self) -> Vec<Call> {
        self.calls.borrow_mut().drain(..).collect()
    }

    /// Answer API call `id`; a file goes as a transferred `ArrayBuffer`. A result that can't be
    /// sent is still answered, with an error, so the page doesn't wait for its timeout.
    pub fn post_result(&self, id: f64, reply: Result<Reply, String>) {
        let kind = self.kind("result");
        let sent = match reply {
            Ok(Reply { result, file }) => {
                let result = js_sys::JSON::parse(&result.to_string()).unwrap_or(JsValue::NULL);
                let mut fields = vec![("type", JsValue::from(kind.as_str())), ("id", id.into()), ("ok", true.into()), ("result", result)];
                match file {
                    Some((name, bytes)) => {
                        let buffer = js_sys::Uint8Array::from(bytes.as_slice()).buffer();
                        fields.push(("name", name.as_str().into()));
                        fields.push(("bytes", buffer.clone().into()));
                        message(&fields)
                            .is_some_and(|m| self.parent.post_message_with_transfer(&m, &self.origin, &js_sys::Array::of1(&buffer)).is_ok())
                    }
                    None => self.send(&fields),
                }
            }
            Err(error) => self.send(&[("type", kind.as_str().into()), ("id", id.into()), ("ok", false.into()), ("error", error.as_str().into())]),
        };
        if !sent {
            log::warn!("{}: couldn't answer a call", self.prefix);
            let _ =
                self.send(&[("type", kind.as_str().into()), ("id", id.into()), ("ok", false.into()), ("error", "couldn't send the result".into())]);
        }
    }

    /// Tell the page what changed (`<prefix>:event`).
    pub fn post_event(&self, event: &str, detail: &serde_json::Value) {
        let detail = js_sys::JSON::parse(&detail.to_string()).unwrap_or(JsValue::NULL);
        self.send(&[("type", self.kind("event").as_str().into()), ("event", event.into()), ("detail", detail)]);
    }

    /// The co-editing messages the page sent since the last call.
    pub fn take_collab(&self) -> Vec<String> {
        self.collab.borrow_mut().drain(..).collect()
    }

    /// Send a co-editing message to the page, for the relay.
    pub fn post_collab(&self, msg: &str) {
        self.send(&[("type", self.kind("collab").as_str().into()), ("msg", msg.into())]);
    }

    /// The co-editing status: edits not yet confirmed, the revision, and everyone in the
    /// document, this person included.
    pub fn post_collab_status(&self, pending: usize, rev: Option<u64>, people: usize) {
        let rev = rev.map_or(JsValue::NULL, |r| JsValue::from_f64(r as f64));
        self.send(&[
            ("type", self.kind("collab.status").as_str().into()),
            ("pending", JsValue::from_f64(pending as f64)),
            ("rev", rev),
            ("people", JsValue::from_f64(people as f64)),
        ]);
    }

    fn kind(&self, name: &str) -> String {
        format!("{}:{name}", self.prefix)
    }

    /// Queue `<prefix>:call` and `<prefix>:collab` for the next frame. Other messages are the
    /// host's (`craft-web-host`) or not for this editor.
    fn listen(&self, window: &web_sys::Window, wake: impl Fn() + 'static) {
        let (parent, origin) = (self.parent.clone(), self.origin.clone());
        let (calls, collab) = (self.calls.clone(), self.collab.clone());
        let (call, collab_kind) = (self.kind("call"), self.kind("collab"));
        let on_message = Closure::<dyn Fn(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            if event.origin() != origin || !event.source().is_some_and(|s| js_sys::Object::is(&s, &parent)) {
                return;
            }
            let data = event.data();
            let kind = string(&data, "type");
            if kind.as_deref() == Some(call.as_str()) {
                let id = js_sys::Reflect::get(&data, &JsValue::from_str("id")).ok().and_then(|v| v.as_f64());
                let params = match js_sys::Reflect::get(&data, &JsValue::from_str("params")) {
                    Ok(p) if p.is_undefined() || p.is_null() => serde_json::json!({}),
                    Ok(p) if p.is_object() && !js_sys::Array::is_array(&p) => js_sys::JSON::stringify(&p)
                        .ok()
                        .and_then(|p| p.as_string())
                        .and_then(|p| serde_json::from_str(&p).ok())
                        .unwrap_or(serde_json::Value::Null),
                    _ => serde_json::Value::Null,
                };
                if let (Some(id), Some(method)) = (id, string(&data, "method")) {
                    calls.borrow_mut().push_back(Call { id, method, params });
                    wake();
                }
            } else if kind.as_deref() == Some(collab_kind.as_str())
                && let Some(msg) = string(&data, "msg")
            {
                collab.borrow_mut().push_back(msg);
                wake();
            }
        });
        if window.add_event_listener_with_callback("message", on_message.as_ref().unchecked_ref()).is_ok() {
            // The listener lives as long as the page.
            on_message.forget();
        }
    }

    /// Post a message to the page; false if it couldn't be sent.
    fn send(&self, fields: &[(&str, JsValue)]) -> bool {
        message(fields).is_some_and(|m| self.parent.post_message(&m, &self.origin).is_ok())
    }
}

/// `?host=parent` in the query string.
fn web_sys_query_has_parent_host(query: &str) -> bool {
    query.trim_start_matches('?').split('&').any(|pair| pair == "host=parent")
}

fn message(fields: &[(&str, JsValue)]) -> Option<js_sys::Object> {
    let m = js_sys::Object::new();
    for (key, value) in fields {
        js_sys::Reflect::set(&m, &JsValue::from_str(key), value).ok()?;
    }
    Some(m)
}

fn string(data: &JsValue, key: &str) -> Option<String> {
    js_sys::Reflect::get(data, &JsValue::from_str(key)).ok()?.as_string()
}
