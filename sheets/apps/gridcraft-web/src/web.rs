//! The browser shell: web `Services`, drag-and-drop, and the eframe web runner.

use gridcraft_engine::Session;
use gridcraft_ui_egui::{Inbox, Services, SheetApp};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;

const CANVAS_ID: &str = "gridcraft_canvas";
const LOADING_ID: &str = "gridcraft_loading";

/// Starts the eframe web runner for the GridCraft canvas. It adjusts the WebGPU device limits to the adapter's, optionally selects the WebGL backend from the query string, and builds the shell with the requested sample or host bridge, browser language rules, stored preferences and the loading/error page state.
pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let mut options = eframe::WebOptions::default();
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
            let default_descriptor = std::sync::Arc::clone(&setup.device_descriptor);

            setup.device_descriptor = std::sync::Arc::new(move |adapter| {
                let mut descriptor = default_descriptor(adapter);

                descriptor.required_limits = descriptor.required_limits.or_worse_values_from(&adapter.limits());

                descriptor
            });
        }
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing GridCraft (such
        // as a Nextcloud app), opens workbooks in it and stores what it saves (`host`). Unframed
        // there is no parent, so that URL on its own stays the normal app with downloads.
        // `data-host="page"` on the canvas opts a page in instead: it runs GridCraft in its own
        // document and talks over DOM `CustomEvent`s on the canvas.
        let bridge = crate::host::Bridge::detect(&canvas);
        let app_bridge = bridge.clone();
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    gridcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
                    let inbox: Inbox = Inbox::default();
                    let mut session = Session::new();
                    // In host mode the host sends the workbook to edit; no sample meanwhile.
                    let q = if app_bridge.is_some() { String::new() } else { query() };
                    if let Some(name) = q.split(['?', '&']).find_map(|kv| kv.strip_prefix("sample=")) {
                        let _ = session.execute("file.new", serde_json::json!({"sample": name}));
                    } else if q.contains("sample") {
                        let _ = session.execute("file.new", serde_json::json!({"sample": "sales"}));
                    }
                    let mut services = services(inbox.clone(), cc.egui_ctx.clone());
                    if let Some(bridge) = &app_bridge {
                        bridge.connect(&mut services, inbox.clone(), cc.egui_ctx.clone());
                    }
                    let mut app = SheetApp::new(session, services);
                    app.ui.system_theme = true;
                    // `?chrome=none|notitlebar|nofiletab`: a host that embeds the sheet in its own window and owns the files
                    // can leave the title bar and/or the File tab undrawn (`Chrome`, #1877). An unknown value keeps
                    // everything, as the default does.
                    if let Some(chrome) = query_param("chrome") {
                        match chrome.as_str() {
                            "none" => app.chrome = gridcraft_ui_egui::Chrome { title_bar: false, file_tab: false },
                            "notitlebar" => app.chrome.title_bar = false,
                            "nofiletab" => app.chrome.file_tab = false,
                            _ => {}
                        }
                    }
                    // Follow the browser's language, except a CJK one. CJK coverage comes from
                    // optional craft-fonts input, not a guaranteed web font set, so a CJK browser
                    // cannot be assumed to render localized labels without tofu. Users can still
                    // choose a language explicitly.
                    let browser = gridcraft_ui_egui::i18n::Language::system();
                    if !matches!(
                        browser,
                        gridcraft_ui_egui::i18n::Language::Zh | gridcraft_ui_egui::i18n::Language::Ja | gridcraft_ui_egui::i18n::Language::Ko
                    ) {
                        app.ui.language = browser;
                    }
                    // Preferences from an earlier visit (#1562), as the desktop app reads `ui.json`
                    // and `prefs.json`; a saved language replaces the browser's.
                    let (stored_ui, stored_prefs) = (stored(crate::prefs::UI_KEY), stored(crate::prefs::PREFS_KEY));
                    crate::prefs::restore(&mut app, stored_ui.as_deref(), stored_prefs.as_deref());
                    let mut prefs = crate::prefs::PrefsSync::new(stored_ui, stored_prefs);
                    // `?lang=ar`: the host page picks the interface language (over the saved one).
                    if let Some(lang) = query_param("lang").and_then(|l| gridcraft_ui_egui::i18n::Language::parse(&l)) {
                        app.ui.language = lang;
                    }
                    SheetApp::setup_context_for_language(&cc.egui_ctx, false, app.ui.language);
                    if let Some(bridge) = &app_bridge {
                        prefs.keep_user_name(app.session.prefs.user_name.clone());
                        if let Some(author) = query_param("author") {
                            crate::host::Bridge::set_author(&mut app, &author);
                        }
                        bridge.post_ready();
                    }
                    crate::api::install(&mut app, cc.egui_ctx.clone());
                    // The suite's page API and co-editing (`craft-collab-page`), with a framing page.
                    let wake = cc.egui_ctx.clone();
                    let page = app_bridge.as_ref().and_then(|_| craft_collab_page::PageChannel::connect("gridcraft", move || wake.request_repaint()));
                    // `?collab=1`: co-edit the workbook the page's relay shares.
                    let collab = (page.is_some() && query_param("collab").as_deref() == Some("1")).then(|| {
                        let link = gridcraft_collab::link::CollabLink::new(query_param("docName"));
                        // `?collabNew=1`: the page opens no file; the first person shares what is open.
                        if query_param("collabNew").as_deref() == Some("1") { link.sharing_what_is_open() } else { link }
                    });
                    Ok(Box::new(WebShell {
                        app,
                        inbox,
                        bridge: app_bridge,
                        page,
                        prefs,
                        collab,
                        batch: Default::default(),
                        status: (0, None, 1),
                        watcher: crate::suite_api::Watcher::default(),
                    }))
                }),
            )
            .await;
        if let (Err(e), Some(bridge)) = (&result, &bridge) {
            bridge.post_failed(&format!("{e:?}"));
        }
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>GridCraft failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
            }
        }
    });
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

fn query_param(key: &str) -> Option<String> {
    web_sys::UrlSearchParams::new_with_str(&query()).ok()?.get(key)
}

struct WebShell {
    app: SheetApp,
    inbox: Inbox,
    bridge: Option<crate::host::Bridge>,
    /// The suite's messages with a framing page: the JavaScript API and co-editing.
    page: Option<craft_collab_page::PageChannel>,
    prefs: crate::prefs::PrefsSync,
    /// Co-editing (`?collab=1`): the link between the replica and the page's relay.
    collab: Option<gridcraft_collab::link::CollabLink>,
    /// Other people's edits wait here to be applied together.
    batch: craft_collab_link::batch::RemoteBatch,
    /// The co-editing status last posted to the parent (pending edits, revision, people).
    status: (usize, Option<u64>, usize),
    /// What the page's JavaScript API has been told (`gridcraft:event`).
    watcher: crate::suite_api::Watcher,
}

impl WebShell {
    /// The page's JavaScript API calls, and the relay's HTTP API requests (exports and commands)
    /// this editor answers.
    fn page_api(&mut self) {
        // The page's JavaScript API: its calls run before the co-editing tick, so their edits
        // go to the relay this frame.
        if let Some(page) = self.page.as_ref() {
            for call in page.take_calls() {
                page.post_result(call.id, crate::suite_api::call(&mut self.app, &call.method, &call.params));
            }
        }
        // The relay's HTTP API: exports and commands it asked this editor for.
        if let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) {
            for request in link.take_host_requests() {
                use gridcraft_collab::link::{CollabLink, HostRequest};
                let answer = match request {
                    HostRequest::Export { id, format } if format == "txt" => {
                        CollabLink::exported(id, crate::suite_api::workbook_text(&self.app).map(String::into_bytes))
                    }
                    HostRequest::Export { id, format } => {
                        CollabLink::exported(id, crate::suite_api::document_file(&mut self.app, &format).map(|(_, b)| b))
                    }
                    HostRequest::Run { id, cmd, params, author } => {
                        CollabLink::ran(id, crate::suite_api::run_as(&mut self.app, &cmd, params, &author))
                    }
                };
                page.post_collab(&answer);
            }
        }
    }

    /// Tell the page what changed this frame.
    fn page_events(&mut self) {
        if let Some(page) = self.page.as_ref() {
            let (rev, edited_by) = match self.collab.as_mut() {
                Some(link) => (link.rev().unwrap_or(0), link.take_edited_by()),
                None => (crate::suite_api::local_rev(&self.app), Vec::new()),
            };
            let people: Vec<(String, u8)> = self.app.peers.iter().map(|p| (p.name.clone(), p.color)).collect();
            for (event, detail) in self.watcher.events(&self.app, rev, &edited_by, &people) {
                page.post_event(event, &detail);
            }
        }
    }
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// A value stored on an earlier visit, if the browser allows storage.
fn stored(key: &str) -> Option<String> {
    local_storage()?.get_item(key).ok()?
}

impl eframe::App for WebShell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        for f in dropped {
            let inbox = self.inbox.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped.xlsx".into());
                match f.bytes_async().await {
                    Ok(bytes) => {
                        inbox.lock().unwrap_or_else(|e| e.into_inner()).push((name, bytes));
                        ctx.request_repaint();
                    }
                    Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                }
            });
        }
        let now = ctx.input(|i| i.time) * 1000.0;
        if let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) {
            for msg in page.take_collab() {
                self.batch.push(msg);
            }
            for msg in self.batch.release(now) {
                for out in link.on_message(&msg, &mut self.app.session) {
                    page.post_collab(&out);
                }
            }
            if let Some(wait) = self.batch.wait(now) {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait / 1000.0));
            }
            if link.take_document_ready() {
                self.app.backstage = None;
            }
        }
        self.app.logic(ctx);
        self.app.close_path(ctx);
        self.page_api();
        if let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) {
            for out in link.tick(&mut self.app.session, now) {
                page.post_collab(&out);
            }
            if let Some(note) = link.take_note() {
                self.app.toast = Some((note, gridcraft_ui_egui::now_ms()));
            }
            let peers = link.peers(&self.app.session);
            let status = (link.pending(), link.rev(), peers.len() + 1);
            self.app.peers = peers
                .into_iter()
                .map(|p| gridcraft_ui_egui::grid::peers::RemotePeer { typing: p.typing(now), name: p.name, color: p.color, place: p.sel })
                .collect();
            if status != self.status {
                self.status = status;
                page.post_collab_status(status.0, status.1, status.2);
            }
            if link.presence_pending() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            // Autosave: the relay chose this editor to save the shared workbook.
            if link.take_save_request() {
                match self.app.run("file.save", serde_json::json!({})) {
                    Ok(_) => page.post_collab(&link.saved()),
                    Err(e) => log::warn!("co-editing: autosave failed: {e}"),
                }
            }
            co_editing_ui(&mut self.app, link, page, self.bridge.as_ref());
        }
        self.page_events();
        // Store changed preferences straight away: a reload or closed tab runs no exit code (#1562).
        let changed = self.prefs.changed(&self.app);
        if !changed.is_empty() {
            match local_storage() {
                Some(store) => {
                    for (key, json) in changed {
                        if let Err(e) = store.set_item(key, &json) {
                            log::warn!("preferences: cannot save {key}: {e:?}");
                        }
                    }
                }
                None => log::warn!("preferences: browser storage is unavailable"),
            }
        }
    }

    /// Forwards a browser frame's raw input to the shared app before eframe handles it.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
        self.app.before_input(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
        if let Some(bridge) = &self.bridge {
            bridge.sync(&mut self.app);
        }
    }
}

fn services(inbox: Inbox, ctx: egui::Context) -> Services {
    let open_inbox = inbox.clone();
    let picture_ctx = ctx.clone();
    let assistant_ctx = ctx.clone();
    Services {
        // The Assistant calls ChatGPT or Claude from this page with the user's own key.
        assistant: Some(craft_assistant::web::http(assistant_ctx)),
        copy_html: Some(Box::new(copy_html)),
        open_async: Some(Box::new(move || {
            let inbox = open_inbox.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("Spreadsheets", &["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv", "txt", "slk", "json"])
                    .pick_file()
                    .await
                else {
                    return;
                };
                let bytes = file.read().await;
                inbox.lock().unwrap_or_else(|e| e.into_inner()).push((file.file_name(), bytes));
                ctx.request_repaint();
            });
        })),
        pick_picture_async: Some(Box::new(move |inbox| {
            let ctx = picture_ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let Some(file) = rfd::AsyncFileDialog::new().add_filter("Pictures (PNG, JPEG)", &["png", "jpg", "jpeg"]).pick_file().await else {
                    return;
                };
                let bytes = file.read().await;
                inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((file.file_name(), bytes));
                ctx.request_repaint();
            });
        })),
        download: Some(Box::new(|name: &str, bytes: &[u8]| {
            if let Err(e) = download(name, bytes) {
                log::error!("download of {name} failed: {e}");
            }
        })),
        print: Some(Box::new(|bytes: &[u8]| {
            if let Err(e) = print_pdf(bytes) {
                log::error!("print failed: {e}");
            }
        })),
        open_url: Some(Box::new(|url: &str| {
            if let Some(w) = web_sys::window()
                && let gridcraft_engine::links::LinkKind::External(url) = gridcraft_engine::links::classify(url)
            {
                // With `noopener` the new browsing context can't hold a reference back to the
                // editor window and navigate it while the user reads the linked page. It must be a
                // window *feature*: inside the target string it would only name the new window.
                let _ = w.open_with_url_and_target_and_features(&url, "_blank", "noopener,noreferrer");
            }
        })),
        inbox: Some(inbox),
        ..Default::default()
    }
}

/// Start inside the copy gesture; deferring `write` can lose browser user activation.
fn copy_html(html: &str, text: &str) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let clipboard = window.navigator().clipboard();
    if clipboard.is_undefined() || clipboard.is_null() {
        return Err("browser clipboard is unavailable (a secure context is required)".into());
    }
    if !js_sys::Reflect::get(&clipboard, &"write".into()).map_err(js)?.is_function() {
        return Err("browser does not support rich clipboard writes".into());
    }
    let data = js_sys::Object::new();
    for (mime, value) in [("text/html", html), ("text/plain", text)] {
        let opts = web_sys::BlobPropertyBag::new();
        opts.set_type(mime);
        let parts = js_sys::Array::of1(&wasm_bindgen::JsValue::from_str(value));
        let blob = web_sys::Blob::new_with_str_sequence_and_options(&parts, &opts).map_err(js)?;
        js_sys::Reflect::set(&data, &mime.into(), &blob).map_err(js)?;
    }
    let item = web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&data).map_err(js)?;
    let promise = clipboard.write(&js_sys::Array::of1(&item));
    let text = text.to_owned();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = wasm_bindgen_futures::JsFuture::from(promise).await {
            log::warn!("Rich clipboard write failed; trying plain text: {e:?}");
            if let Err(e) = wasm_bindgen_futures::JsFuture::from(clipboard.write_text(&text)).await {
                log::error!("Plain-text clipboard fallback also failed: {e:?}");
            }
        }
    });
    Ok(())
}

/// Opens `bytes` (a PDF) as an object URL in a hidden iframe and calls the iframe's own
/// `print()` once it has finished loading — the standard way to drive the browser's native print
/// dialog on a PDF without a download or a popup window the browser might block. The blob URL and
/// the iframe are both cleaned up once the print dialog closes, so repeated prints don't leak
/// them.
fn print_pdf(bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;

    let iframe: web_sys::HtmlIFrameElement = document.create_element("iframe").map_err(js)?.dyn_into().map_err(|_| "not an iframe")?;
    iframe.style().set_property("display", "none").map_err(js)?;
    let body = document.body().ok_or("no body")?;

    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/pdf");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;

    if let Err(e) = body.append_child(&iframe) {
        cleanup_print(&iframe, &url);
        return Err(js(e));
    }

    // `onload` fires once the PDF has actually rendered inside the iframe;
    // printing before that would show a blank page. Set the handler BEFORE
    // `src` so a fast/cached load can't fire before we're listening.
    let iframe_for_load = iframe.clone();
    let url_for_cleanup = url.clone();
    let on_load = wasm_bindgen::closure::Closure::once_into_js(move || {
        iframe_for_load.set_onload(None);
        if let Err(e) = print_loaded_pdf(&iframe_for_load, &url_for_cleanup) {
            cleanup_print(&iframe_for_load, &url_for_cleanup);
            log::error!("print failed: {e:?}");
        }
    });
    iframe.set_onload(Some(on_load.unchecked_ref()));
    iframe.set_src(&url);
    Ok(())
}

fn cleanup_print(iframe: &web_sys::HtmlIFrameElement, url: &str) {
    // Both operations are idempotent: print can fail after dispatching `afterprint`.
    web_sys::Url::revoke_object_url(url).ok();
    iframe.remove();
}

fn print_loaded_pdf(iframe: &web_sys::HtmlIFrameElement, url: &str) -> Result<(), JsValue> {
    let content_window = iframe.content_window().ok_or_else(|| JsValue::from_str("no print content window"))?;
    let iframe_for_cleanup = iframe.clone();
    let url_for_cleanup = url.to_owned();
    let on_after_print = wasm_bindgen::closure::Closure::once(move || {
        cleanup_print(&iframe_for_cleanup, &url_for_cleanup);
    });
    // Listen before `print()`, which can dispatch `afterprint` before it returns.
    // A one-shot listener also releases the callback when the dialog closes or is cancelled.
    let options = web_sys::AddEventListenerOptions::new();
    options.set_once(true);
    let callback = on_after_print.as_ref().unchecked_ref();
    content_window.add_event_listener_with_callback_and_add_event_listener_options("afterprint", callback, &options)?;
    if let Err(e) = content_window.print() {
        let _ = content_window.remove_event_listener_with_callback("afterprint", callback);
        return Err(e);
    }
    let _ = on_after_print.into_js_value();
    Ok(())
}

fn mime_for(name: &str) -> &'static str {
    match name.rsplit('.').next().map(str::to_ascii_lowercase).as_deref() {
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("xlsm") => "application/vnd.ms-excel.sheet.macroEnabled.12",
        Some("xlsb") => "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("csv") => "text/csv",
        Some("tsv" | "txt") => "text/plain",
        Some("pdf") => "application/pdf",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => "application/octet-stream",
    }
}

/// Trigger a browser save dialog or download of `bytes` named after `name`.
fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;

    let show_picker_fn: Option<js_sys::Function> =
        js_sys::Reflect::get(&window, &JsValue::from_str("showSaveFilePicker")).ok().and_then(|v| v.dyn_into().ok());

    if let Some(picker_fn) = show_picker_fn {
        let ext = std::path::Path::new(name).extension().and_then(std::ffi::OsStr::to_str).unwrap_or("xlsx").to_ascii_lowercase();
        let dot_ext = format!(".{ext}");
        let mime = mime_for(name);

        let accept_obj = js_sys::Object::new();
        let exts_arr = js_sys::Array::new();
        exts_arr.push(&JsValue::from_str(&dot_ext));
        let _ = js_sys::Reflect::set(&accept_obj, &JsValue::from_str(mime), &exts_arr);

        let type_desc = match ext.as_str() {
            "xlsx" => "Excel Workbook (*.xlsx)",
            "xlsm" => "Excel Macro-Enabled Workbook (*.xlsm)",
            "xlsb" => "Excel Binary Workbook (*.xlsb)",
            "ods" => "OpenDocument Spreadsheet (*.ods)",
            "csv" => "CSV (Comma delimited) (*.csv)",
            "tsv" => "Tab Delimited Text (*.tsv)",
            "txt" => "Plain Text (*.txt)",
            "pdf" => "PDF Document (*.pdf)",
            "html" | "htm" => "HTML Document (*.html)",
            "json" => "JSON Document (*.json)",
            "png" => "PNG Image (*.png)",
            "jpg" | "jpeg" => "JPEG Image (*.jpeg)",
            _ => "Spreadsheet",
        };

        let type_obj = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&type_obj, &JsValue::from_str("description"), &JsValue::from_str(type_desc));
        let _ = js_sys::Reflect::set(&type_obj, &JsValue::from_str("accept"), &accept_obj);

        let types_arr = js_sys::Array::new();
        types_arr.push(&type_obj);

        let picker_opts = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&picker_opts, &JsValue::from_str("suggestedName"), &JsValue::from_str(name));
        let _ = js_sys::Reflect::set(&picker_opts, &JsValue::from_str("types"), &types_arr);

        let prom_val = picker_fn.call1(&window, &picker_opts).map_err(js)?;
        let prom: js_sys::Promise = prom_val.dyn_into().map_err(|_| "not a promise".to_string())?;

        let bytes_vec = bytes.to_vec();
        let name_owned = name.to_string();
        // Anything but the user cancelling (no user gesture, a denied permission, a failed write)
        // falls back to an ordinary download, so a save never fails silently.
        let fallback = move |bytes: &[u8]| {
            if let Some(w) = web_sys::window()
                && let Err(e) = trigger_anchor_download(&w, &name_owned, bytes)
            {
                log::error!("download fallback failed: {e}");
            }
        };
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(prom).await {
                Ok(handle_val) => {
                    if let Err(e) = write_file_handle(&handle_val, &bytes_vec).await {
                        log::error!("failed writing to file handle: {e}");
                        fallback(&bytes_vec);
                    } else {
                        log::info!("Successfully saved file through save file picker");
                    }
                }
                Err(e) => {
                    let err_name = js_sys::Reflect::get(&e, &JsValue::from_str("name")).ok().and_then(|v| v.as_string()).unwrap_or_default();
                    if err_name == "AbortError" {
                        log::info!("Save file dialog cancelled by user");
                    } else {
                        log::warn!("showSaveFilePicker refused ({err_name}); downloading instead");
                        fallback(&bytes_vec);
                    }
                }
            }
        });
        return Ok(());
    }

    // Fallback for browsers without showSaveFilePicker (e.g. Firefox, Safari):
    trigger_anchor_download(&window, name, bytes)
}

async fn write_file_handle(handle: &JsValue, bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let create_fn: js_sys::Function = js_sys::Reflect::get(handle, &JsValue::from_str("createWritable"))
        .map_err(js)?
        .dyn_into()
        .map_err(|_| "createWritable is not a function".to_string())?;
    let stream_prom: js_sys::Promise = create_fn.call0(handle).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    let stream = wasm_bindgen_futures::JsFuture::from(stream_prom).await.map_err(js)?;

    let write_fn: js_sys::Function =
        js_sys::Reflect::get(&stream, &JsValue::from_str("write")).map_err(js)?.dyn_into().map_err(|_| "write is not a function".to_string())?;
    let uint8 = js_sys::Uint8Array::from(bytes);
    let write_prom: js_sys::Promise = write_fn.call1(&stream, &uint8).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    wasm_bindgen_futures::JsFuture::from(write_prom).await.map_err(js)?;

    let close_fn: js_sys::Function =
        js_sys::Reflect::get(&stream, &JsValue::from_str("close")).map_err(js)?.dyn_into().map_err(|_| "close is not a function".to_string())?;
    let close_prom: js_sys::Promise = close_fn.call0(&stream).map_err(js)?.dyn_into().map_err(|_| "not a promise".to_string())?;
    wasm_bindgen_futures::JsFuture::from(close_prom).await.map_err(js)?;
    Ok(())
}

fn trigger_anchor_download(window: &web_sys::Window, name: &str, bytes: &[u8]) -> Result<(), String> {
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime_for(name));
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js)?;
    let a: web_sys::HtmlAnchorElement = document.create_element("a").map_err(js)?.dyn_into().map_err(|_| "not an anchor".to_string())?;
    a.set_href(&url);
    a.set_download(name);
    a.style().set_property("display", "none").map_err(js)?;
    let body = document.body().ok_or("no body")?;
    body.append_child(&a).map_err(js)?;
    a.click();
    a.remove();
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        web_sys::Url::revoke_object_url(&url).ok();
    });
    window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), 10_000).map_err(js)?;
    Ok(())
}

/// The co-editing UI: undo state, the save indicator, the read-only notice and Version history.
fn co_editing_ui(
    app: &mut SheetApp,
    link: &mut gridcraft_collab::link::CollabLink,
    page: &craft_collab_page::PageChannel,
    bridge: Option<&crate::host::Bridge>,
) {
    use gridcraft_ui_egui::collab_ui::{CollabRequest, SyncState, VersionRow, WorkbookPreview};
    app.collab.active = link.rev().is_some();
    app.collab.can_undo = link.can_undo();
    app.collab.can_redo = link.can_redo();
    app.collab.offline = link.offline_locked();
    app.collab.connected = link.online();
    app.collab.sync = app.collab.active.then(|| SyncState::of(link.online(), link.pending()));
    if let Some(versions) = link.take_versions() {
        app.collab.set_versions(versions.into_iter().map(|v| VersionRow { rev: v.rev, at: v.at, users: v.users }).collect());
    }
    if let Some((rev, json)) = link.take_version_doc() {
        let wb = json.and_then(|json| <gridcraft_collab::SheetsDoc as craft_collab_link::LinkHost>::decode(&json));
        app.collab.set_preview(rev, WorkbookPreview::new(wb));
    }
    for request in app.take_collab_requests() {
        match request {
            CollabRequest::ListVersions => page.post_collab(&link.list_versions()),
            CollabRequest::Preview(rev) => page.post_collab(&link.get_version(rev)),
            CollabRequest::Restore(rev) => {
                link.restore(rev);
            }
            CollabRequest::SaveMyCopy => {
                let Some(d) = app.session.active() else { continue };
                let title = d.display_title();
                let stem = std::path::Path::new(&title).file_stem().map_or_else(|| title.clone(), |s| s.to_string_lossy().to_string());
                let name = format!("{stem} (my copy).xlsx");
                let saved = gridcraft_xlsx::write_xlsx(&d.wb).map_err(|e| e.to_string()).and_then(|bytes| match bridge {
                    Some(bridge) => bridge.post_save(&name, &bytes),
                    None => Err("no host page".to_string()),
                });
                app.toast = Some((saved.map_or_else(|e| e, |()| format!("Saved {name}")), gridcraft_ui_egui::now_ms()));
            }
        }
    }
}
