//! The browser transport: `fetch` straight to the provider, the body read as it streams in.
//!
//! Never logs URLs, headers or bodies: they carry the key and the user's text.

use std::sync::mpsc::{Receiver, Sender, channel};

use js_sys::{Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{AbortController, Headers, ReadableStreamDefaultReader, Request, RequestInit, RequestMode, Response};

use crate::http::{Event, Http};
use crate::wire::{HttpRequest, Method, error_message};

/// Longest error body read.
const MAX_ERROR_BODY: usize = 64 << 10;

/// A transport that wakes `ctx` whenever something arrives.
pub fn http(ctx: egui::Context) -> Box<Http> {
    Box::new(move |req: HttpRequest| -> Receiver<Event> {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        spawn_local(async move {
            let abort = AbortController::new().ok();
            let end = match send(&req, abort.as_ref(), &tx, &ctx).await {
                Ok(()) => Event::Done,
                Err(e) => Event::Failed(e),
            };
            let _ = tx.send(end);
            ctx.request_repaint();
        });
        rx
    })
}

fn js(e: JsValue) -> String {
    e.as_string()
        .or_else(|| Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()))
        .unwrap_or_else(|| "the browser refused the request".into())
}

async fn send(req: &HttpRequest, abort: Option<&AbortController>, tx: &Sender<Event>, ctx: &egui::Context) -> Result<(), String> {
    let headers = Headers::new().map_err(js)?;
    for (k, v) in &req.headers {
        headers.set(k, v).map_err(js)?;
    }
    let init = RequestInit::new();
    init.set_mode(RequestMode::Cors);
    init.set_headers(&headers);
    if let Some(a) = abort {
        init.set_signal(Some(&a.signal()));
    }
    match req.method {
        Method::Get => init.set_method("GET"),
        Method::Post => {
            init.set_method("POST");
            init.set_body(&JsValue::from_str(&req.body));
        }
    }
    let request = Request::new_with_str_and_init(&req.url, &init).map_err(js)?;
    let window = web_sys::window().ok_or("no window")?;
    let resp: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|e| format!("network error: {} (check your connection)", js(e)))?
        .dyn_into()
        .map_err(js)?;
    let status = resp.status();
    let body = resp.body().ok_or("the reply has no body")?;
    let reader: ReadableStreamDefaultReader = body.get_reader().dyn_into().map_err(|_| "the reply can't be read")?;
    let mut error_body = Vec::new();
    loop {
        let chunk = JsFuture::from(reader.read()).await.map_err(|e| format!("the reply was cut off: {}", js(e)))?;
        if Reflect::get(&chunk, &"done".into()).ok().and_then(|d| d.as_bool()).unwrap_or(true) {
            break;
        }
        let bytes = Reflect::get(&chunk, &"value".into()).map(|v| Uint8Array::new(&v).to_vec()).unwrap_or_default();
        if !(200..300).contains(&status) {
            if error_body.len() < MAX_ERROR_BODY {
                error_body.extend(bytes);
            }
            continue;
        }
        // The user stopped: the receiver is gone, so cancel the request.
        if tx.send(Event::Chunk(bytes)).is_err() {
            if let Some(a) = abort {
                a.abort();
            }
            return Ok(());
        }
        ctx.request_repaint();
    }
    if (200..300).contains(&status) { Ok(()) } else { Err(format!("HTTP {status}: {}", error_message(&String::from_utf8_lossy(&error_body)))) }
}
