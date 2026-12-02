//! The browser shell: the framework host (files, intake, clipboard, print, settings), the
//! unsaved-changes guard and the eframe web runner.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use craft::automation::control::ControlChannel;
use craft::host::{Files, Host, Wake};
use craft::platform::appearance::SystemReader;
use craft::platform::browser_files::BrowserFiles;
use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard, Flavor, LateOffers, TEXT};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::print::spool::Spool;
use craft::settings::SharedSettings;
use craft::ui::InstallSpec;
use craft::ui::shell::embed;
use craft::window::system::NoWindows;
use wasm_bindgen::JsCast as _;
use wordcraft_engine::Session;
use wordcraft_ui_egui::prefs::Prefs;
use wordcraft_ui_egui::{Services, WordApp};

mod font_store;
const CANVAS_ID: &str = "wordcraft_canvas";
const LOADING_ID: &str = "wordcraft_loading";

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
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing WordCraft, opens documents in
        // it and stores what it saves (`host`); unframed there is no parent, so that URL on its
        // own stays the normal app with downloads. `data-host="page"` on the canvas opts a page
        // in instead: it runs WordCraft in its own document and talks over DOM `CustomEvent`s
        // on the canvas (`host`). The host guards leaving the page, so this one doesn't.
        let bridge = crate::host::Bridge::detect(&canvas);
        let app_bridge = bridge.clone();
        let dirty = Rc::new(Cell::new(false));
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    if let Some(rs) = &cc.wgpu_render_state {
                        log::info!("wordcraft-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                    }
                    let ctx = cc.egui_ctx.clone();
                    // Fonts the user added on an earlier visit (#582); the app notices them arrive.
                    font_store::load_all(ctx.clone());

                    // The clipboard: the browser's paste event feeds it; a late paste (a picture read
                    // asynchronously) arrives through `late_offers`. The pass clock counts frames, so a late
                    // offer is readable in every pass of its frame.
                    let frame_ctx = ctx.clone();
                    let copy_ctx = ctx.clone();
                    let event_clipboard = EventClipboard::new(move || frame_ctx.cumulative_frame_nr(), move |flavors| copy_out(&copy_ctx, flavors))
                        .with_wake(waker(&ctx));
                    let late_offers = event_clipboard.late_offers();
                    if let Err(e) = listen_for_pasted_pictures(late_offers) {
                        log::error!("pasting pictures is unavailable: {e}");
                    }

                    // The browser's locale picks the new document's paper, the units and the
                    // decimal separator (#838).
                    let region = wordcraft_ui_egui::i18n::system_region();

                    // The stored interface language picks the fonts' script coverage, so the settings open first.
                    let (settings, report) = crate::prefs::open();
                    if report.has_problems() {
                        log::warn!("preferences: {report:?}");
                    }
                    let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
                    let spec = InstallSpec::new(craft::host::target::ShellInfo::current(), Arc::new(NoWindows))
                        .app_id("wordcraft")
                        .system(SystemReader::start(waker(&ctx)))
                        .clipboard(Clipboard::new(event_clipboard));
                    if let Err(e) = embed::install(&ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)) {
                        log::error!("wordcraft-web: the UI runtime did not install: {e:?}");
                    }

                    // Files: the browser's pickers and downloads; a host page stores what is saved instead.
                    let browser = Arc::new(BrowserFiles::new(waker(&ctx)));
                    if app_bridge.is_none()
                        && let Err(e) = guard_unload(dirty.clone(), browser.clone())
                    {
                        log::error!("no unsaved-changes guard: {e}");
                    }
                    let files: Arc<dyn Files> =
                        if app_bridge.is_some() { Arc::new(crate::host::HostedFiles::new(browser.clone())) } else { browser.clone() };

                    let host = Arc::new(
                        Host::builder(wordcraft_ui_egui::APP)
                            .i18n(wordcraft_ui_egui::i18n::catalogs())
                            .files(files)
                            .settings(Arc::new(settings.clone()))
                            .lang(lang.craft_lang())
                            .build(),
                    );

                    let (intake, sender) = FileIntake::new(Wake::new(waker(&ctx)));

                    // In host mode the parent sends the document to edit; no sample meanwhile.
                    let sample = app_bridge.is_none() && query().contains("sample");
                    let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::blank_document(&region) };
                    let mut session = Session::new(doc);
                    session.system_region = region;
                    let messages = Rc::new(RefCell::new(Vec::new()));
                    let mut services = services(&host, ctx.clone(), dirty, messages.clone(), intake);
                    if let Some(bridge) = &app_bridge {
                        bridge.connect(&mut services, sender.clone());
                    }
                    let requests = crate::api::install(ctx.clone());
                    let mut app =
                        WordApp::new(session, services).with_host(host).with_settings(settings.clone()).with_control(ControlChannel::new(requests));
                    app.autosave = false;
                    app.tell_about_font_downloads();
                    // A region chosen in File › Options replaces the browser's for the first blank
                    // document too (#838).
                    if !sample && app.session.prefs.region.is_some() {
                        let doc = app.session.blank_document();
                        app.session.set_document(doc);
                    }
                    // No document to show: start on File › Home, as the desktop app does (#766).
                    if !sample {
                        app.start_screen();
                    }
                    // The host's name for the user signs this visit's work, but isn't stored as the
                    // browser's own preference, which a visit outside the host would restore.
                    let mut author = None;
                    if app_bridge.is_some()
                        && let Some(name) = query_param("author")
                    {
                        let own = app.session.author.clone();
                        crate::host::Bridge::set_author(&mut app, &name);
                        author = crate::prefs::HostAuthor::new(&app.session.author, &own);
                    }
                    // `?lang=ar`: the host page picks the interface language (the browser's otherwise).
                    if let Some(lang) = query_param("lang")
                        && let Err(e) = app.execute("ui.language", serde_json::json!({ "value": lang }))
                    {
                        log::warn!("?lang={lang}: {e}");
                    }
                    // The suite's page API and co-editing (`craft-collab-page`), with a framing page.
                    let page = app_bridge.as_ref().and_then(|_| craft_collab_page::PageChannel::connect("wordcraft", waker(&ctx)));
                    // `?collab=1`: co-editing through the parent page (`collab_link`).
                    let collab = (page.is_some() && query_param("collab").as_deref() == Some("1")).then(|| {
                        let link = crate::collab_link::CollabLink::new(query_param("docName"));
                        // `?collabNew=1`: the page opens no file; the first person shares what is open.
                        if query_param("collabNew").as_deref() == Some("1") { link.sharing_what_is_open() } else { link }
                    });
                    Ok(Box::new(WebShell {
                        app,
                        sender,
                        messages,
                        settings,
                        author,
                        bridge: app_bridge.clone(),
                        page,
                        collab,
                        collab_status: (0, None, 1),
                        watcher: crate::suite_api::Watcher::default(),
                        batch: crate::remote_batch::RemoteBatch::default(),
                    }))
                }),
            )
            .await;
        // Ready only once the runner is up: starting can still fail after the app is made.
        if let Some(bridge) = &bridge {
            match &result {
                Ok(()) => bridge.post_ready(),
                Err(e) => bridge.post_failed(&format!("{e:?}")),
            }
        }
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>WordCraft failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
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

/// A wake that asks `ctx` for a frame; callable from any task.
fn waker(ctx: &egui::Context) -> impl Fn() + Send + Sync + Clone + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

/// The clipboard's copy path: eframe's own text copy is the browser's only write.
fn copy_out(ctx: &egui::Context, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
    let (index, text) = flavors.iter().enumerate().find(|(_, f)| f.mime == TEXT).ok_or(ClipboardError::NoFormat)?;
    ctx.copy_text(String::from_utf8_lossy(&text.data).into_owned());
    Ok(index)
}

/// Wraps the app to read dropped files asynchronously (browsers can't read them synchronously)
/// and feed them through the intake.
struct WebShell {
    app: WordApp,
    sender: IntakeSender,
    messages: Rc<RefCell<Vec<String>>>,
    settings: SharedSettings<Prefs>,
    /// Set when a host page named the user: its name is not kept in the stored preferences.
    author: Option<crate::prefs::HostAuthor>,
    /// The host page (`craft-web-host`), for Save my copy.
    bridge: Option<crate::host::Bridge>,
    /// The suite's messages with a framing page: the JavaScript API and co-editing.
    page: Option<craft_collab_page::PageChannel>,
    collab: Option<crate::collab_link::CollabLink>,
    /// The co-editing status last posted to the page (pending edits, revision, people).
    collab_status: (usize, Option<u64>, usize),
    /// What the page's JavaScript API was last told (`crate::suite_api::Watcher`).
    watcher: crate::suite_api::Watcher,
    /// Other people's edits wait here to be applied together (`crate::remote_batch`).
    batch: crate::remote_batch::RemoteBatch,
}

impl eframe::App for WebShell {
    /// Runs one browser frame: forwards queued host messages to the status bar, advances the app,
    /// then ticks the settings store, which writes changed preferences to browser storage at once
    /// (a reload or closed tab never runs an exit path). The browser has no window-close path.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let msgs = std::mem::take(&mut *self.messages.borrow_mut());
        for msg in msgs {
            self.app.status(msg);
        }
        if let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) {
            for msg in page.take_collab() {
                self.batch.push(msg);
            }
            let now = ctx.input(|i| i.time) * 1000.0;
            for msg in self.batch.release(now) {
                for out in link.on_message(&msg, &mut self.app.session) {
                    page.post_collab(&out);
                }
            }
            if let Some(wait) = self.batch.wait(now) {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait / 1000.0));
            }
            if link.take_document_ready() {
                self.app.ui.backstage = false;
            }
            if let Some(note) = link.take_note() {
                self.app.status(note);
            }
        }
        self.app.logic(ctx);
        self.page_api();
        self.co_editing(ctx);
        self.page_events();
        if let Some(author) = &self.author {
            author.keep_own_author(&self.settings);
        }
        self.settings.lock().tick(web_time::Instant::now());
    }

    /// Takes the browser's dropped files once per frame, before any pass, and spawns asynchronous
    /// byte reads into the intake (browsers can't read them synchronously); then hands the runtime's
    /// output to the app and gives the coming passes the app's input.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for f in std::mem::take(&mut raw.dropped_files) {
            let sender = self.sender.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped".into());
                match f.bytes_async().await {
                    Ok(bytes) => {
                        let file = DroppedFile { path: None, name, bytes: Some(Arc::from(bytes)) };
                        sender.dropped(vec![file]);
                    }
                    Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                }
            });
        }
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    /// Draws the app.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // No `embed::before_ui`: it fits and routes a native window, and the page's canvas is neither.
        self.app.ui(ui);
    }
}

impl WebShell {
    /// The page's JavaScript API calls, and the relay's HTTP API requests (exports and commands)
    /// this editor answers. They run before the co-editing tick, so their edits go out this frame.
    fn page_api(&mut self) {
        let Some(page) = self.page.as_ref() else { return };
        for call in page.take_calls() {
            page.post_result(call.id, crate::suite_api::call(&mut self.app, &call.method, &call.params));
        }
        let Some(link) = self.collab.as_mut() else { return };
        for request in link.take_host_requests() {
            let answer = match request {
                crate::collab_link::HostRequest::Export { id, format } => {
                    crate::collab_link::CollabLink::exported(id, crate::suite_api::document_file(&self.app, &format).map(|(_, bytes)| bytes))
                }
                crate::collab_link::HostRequest::Run { id, cmd, params, author } => {
                    crate::collab_link::CollabLink::ran(id, crate::suite_api::run_as(&mut self.app, &cmd, params, &author))
                }
            };
            page.post_collab(&answer);
        }
    }

    /// Co-editing: send this person's edits and presence, show everyone else's, autosave when
    /// the relay asks, and keep the co-editing interface (undo, offline, Version history) current.
    fn co_editing(&mut self, ctx: &egui::Context) {
        let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) else { return };
        let now = js_sys::Date::now();
        for out in link.tick(&mut self.app.session, now) {
            page.post_collab(&out);
        }
        let peers = link.peers(&self.app.session);
        // A name flag shows for a few seconds after someone types: look again to hide it.
        if peers.iter().any(|p| p.typing(now)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        self.app.peers =
            peers.into_iter().map(|p| wordcraft_ui_egui::RemotePeer { typing: p.typing(now), name: p.name, color: p.color, sel: p.sel }).collect();
        // A moved selection waits out the presence limit: come back for it without input.
        if link.presence_pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // Autosave: the relay chose this editor to save the shared document.
        if link.take_save_request() {
            match self.app.execute("file.save", serde_json::json!({})) {
                Ok(_) => page.post_collab(&link.saved()),
                Err(e) => log::warn!("co-editing: autosave failed: {e}"),
            }
        }
        self.app.collab.active = link.rev().is_some();
        self.app.collab.can_undo = link.can_undo();
        self.app.collab.can_redo = link.can_redo();
        self.app.collab.offline = link.offline_locked();
        self.app.collab.connected = link.online();
        self.app.collab.sync = self.app.collab.active.then(|| {
            use wordcraft_ui_egui::collab_ui::SyncState;
            if !link.online() {
                SyncState::Offline
            } else if link.pending() > 0 {
                SyncState::Saving
            } else {
                SyncState::Saved
            }
        });
        if let (Some(versions), Some(history)) = (link.take_versions(), self.app.collab.history.as_mut()) {
            history.rows =
                Some(versions.into_iter().map(|v| wordcraft_ui_egui::collab_ui::VersionRow { rev: v.rev, at: v.at, users: v.users }).collect());
        }
        if let Some((rev, doc)) = link.take_version_doc()
            && let Some(history) = self.app.collab.history.as_mut()
            && history.preview.as_ref().is_some_and(|(r, _)| *r == rev)
        {
            let doc = doc.and_then(|json| crate::collab_link::version_doc(&json));
            history.preview = Some((rev, Some(wordcraft_ui_egui::collab_ui::VersionPreview::new(doc))));
        }
        for request in self.app.take_collab_requests() {
            use wordcraft_ui_egui::collab_ui::CollabRequest;
            match request {
                CollabRequest::ListVersions => page.post_collab(&link.list_versions()),
                CollabRequest::Preview(rev) => page.post_collab(&link.get_version(rev)),
                CollabRequest::Restore(rev) => {
                    link.restore(rev);
                }
                CollabRequest::SaveMyCopy => {
                    let name = format!("{} (my copy).docx", self.app.title_stem());
                    let saved = crate::suite_api::document_file(&self.app, "docx").and_then(|(_, bytes)| match &self.bridge {
                        Some(bridge) => bridge.post_save(&name, &bytes, true),
                        None => Err("no host page".to_string()),
                    });
                    match saved {
                        Ok(()) => self.app.status(format!("Saved {name}")),
                        Err(e) => self.app.status(e),
                    }
                }
            }
        }
        let status = (link.pending(), link.rev(), self.app.peers.len() + 1);
        if status != self.collab_status {
            self.collab_status = status;
            page.post_collab_status(status.0, status.1, status.2);
        }
    }

    /// Tell the page what changed this frame (`wordcraft:event`).
    fn page_events(&mut self) {
        let Some(page) = self.page.as_ref() else { return };
        let (rev, edited_by) = match self.collab.as_mut() {
            Some(link) => (link.rev().unwrap_or(0), link.take_edited_by()),
            None => (self.app.session.rev(), Vec::new()),
        };
        let people: Vec<(String, u8)> = self.app.peers.iter().map(|p| (p.name.clone(), p.color)).collect();
        for (event, detail) in self.watcher.events(&self.app, rev, &edited_by, &people) {
            page.post_event(event, &detail);
        }
    }
}

/// Largest picture pasted from the browser's clipboard (as `insert.picture` allows).
const MAX_PASTED_BYTES: f64 = (200u32 << 20) as f64;
/// Most pictures one paste inserts.
const MAX_PASTED_PICTURES: u32 = 20;

/// Pasting a picture (#45): eframe's paste handler only reads text, so a clipboard holding just
/// pictures (a screenshot, a browser's Copy Image) is read here and offered to the clipboard as a
/// late paste; the app inserts it only when the page is the edit target (#1349). A clipboard with
/// text is left to eframe.
fn listen_for_pasted_pictures(late: LateOffers) -> Result<(), String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let late = Rc::new(late);
    let on_paste = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
        // The target is always eframe's hidden text input while the page has focus; the app decides (#1349).
        let Some(data) = e.clipboard_data() else { return };
        if !data.get_data("text").unwrap_or_default().is_empty() {
            return;
        }
        let Some(files) = data.files() else { return };
        for i in 0..files.length().min(MAX_PASTED_PICTURES) {
            let Some(file) = files.get(i) else { continue };
            if !file.type_().starts_with("image/") {
                continue;
            }
            if file.size() > MAX_PASTED_BYTES {
                log::warn!("pasted picture is larger than 200 MB; not inserted");
                continue;
            }
            let late = late.clone();
            let mime = file.type_();
            wasm_bindgen_futures::spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await {
                    Ok(buf) => {
                        let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                        late.offer(vec![Flavor::new(mime, bytes)]);
                    }
                    Err(e) => log::error!("couldn't read the pasted picture: {e:?}"),
                }
            });
        }
    });
    document.add_event_listener_with_callback("paste", on_paste.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_paste.forget();
    Ok(())
}

/// `dirty` is the flag the `beforeunload` guard reads ([`guard_unload`]).
fn services(host: &Host, ctx: egui::Context, dirty: Rc<Cell<bool>>, messages: Rc<RefCell<Vec<String>>>, intake: FileIntake) -> Services {
    let assistant_ctx = ctx.clone();
    let font_ctx = ctx;
    let font_messages = messages;
    Services {
        // The Assistant calls ChatGPT or Claude from this page with the user's own key.
        assistant: Some(craft_assistant::web::http(assistant_ctx)),
        print: Some(Spool::new(host.jobs_shared().clone())),
        intake: Some(intake),
        on_dirty: Some(Box::new(move |d| dirty.set(d))),
        store_font: Some(Box::new(font_store::store)),
        forget_font: Some(Box::new(font_store::forget)),
        load_system_fonts: Some(Box::new(move || {
            load_system_fonts(font_ctx.clone(), font_messages.clone());
        })),
        ..Default::default()
    }
}

/// Most local fonts one Load System Installed Fonts installs (a designer's machine has thousands).
const MAX_SYSTEM_FONTS: usize = 500;
/// Most font bytes one Load System Installed Fonts reads into memory (wasm memory is small).
const MAX_SYSTEM_FONT_BYTES: usize = 256 << 20;
/// Most local fonts looked at, installed or not (already available, unreadable, too big).
const MAX_SYSTEM_FONTS_TRIED: u32 = 4000;

/// Query the browser's Local Font Access API (`window.queryLocalFonts()`) and install the faces
/// into the global font database, up to [`MAX_SYSTEM_FONTS`] faces and [`MAX_SYSTEM_FONT_BYTES`].
fn load_system_fonts(ctx: egui::Context, messages: Rc<RefCell<Vec<String>>>) {
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else {
            return;
        };
        let query_fn = match js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("queryLocalFonts")) {
            Ok(val) if val.is_function() => js_sys::Function::from(val),
            _ => {
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access is not supported by your browser.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_promise = match query_fn.call0(&window) {
            Ok(p) => js_sys::Promise::from(p),
            Err(e) => {
                log::warn!("queryLocalFonts call failed: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_val = match wasm_bindgen_futures::JsFuture::from(fonts_promise).await {
            Ok(val) => val,
            Err(e) => {
                log::warn!("queryLocalFonts promise rejected: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let font_list = js_sys::Array::from(&fonts_val);
        let len = font_list.length();
        let mut loaded = 0usize;
        let mut total_bytes = 0usize;
        for i in 0..len.min(MAX_SYSTEM_FONTS_TRIED) {
            if loaded >= MAX_SYSTEM_FONTS || total_bytes >= MAX_SYSTEM_FONT_BYTES {
                log::warn!("local fonts: stopped after {loaded} fonts ({total_bytes} bytes)");
                break;
            }
            let font_data = font_list.get(i);
            let Ok(blob_fn) = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("blob")) else {
                continue;
            };
            if !blob_fn.is_function() {
                continue;
            }
            let Ok(blob_val) = js_sys::Function::from(blob_fn).call0(&font_data) else {
                continue;
            };
            let Ok(blob_js) = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(blob_val)).await else {
                continue;
            };
            let Ok(blob) = blob_js.dyn_into::<web_sys::Blob>() else {
                continue;
            };
            // Skip a face too big on its own or for what is left of the budget, before reading it.
            let size = blob.size().clamp(0.0, usize::MAX as f64) as usize;
            if size > wordcraft_fonts::MAX_FONT_FILE_BYTES || total_bytes.saturating_add(size) > MAX_SYSTEM_FONT_BYTES {
                continue;
            }
            let Ok(array_buffer) = wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await else {
                continue;
            };
            let bytes = js_sys::Uint8Array::new(&array_buffer).to_vec();
            if bytes.len() > wordcraft_fonts::MAX_FONT_FILE_BYTES {
                continue;
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            let ps_name = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("postscriptName"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| format!("local-font-{i}"));
            let name = format!("{ps_name}.ttf");
            match wordcraft_fonts::FontDb::global().install_font(&name, &bytes) {
                Ok(_) => loaded += 1,
                Err(wordcraft_fonts::UserFontError::AlreadyAvailable(_)) => {}
                Err(e) => log::warn!("local font {name} skipped: {e}"),
            }
        }
        if loaded > 0 {
            let msg = wordcraft_ui_egui::i18n::fmt(wordcraft_ui_egui::i18n::t("Loaded {count} system fonts."), &[("count", &loaded.to_string())]);
            messages.borrow_mut().push(msg);
        } else {
            messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("All system fonts are already available.").to_string());
        }
        ctx.request_repaint();
    });
}

/// Closing, reloading or leaving the tab with unsaved changes asks first. Browsers show their own
/// confirmation (a page can only ask for it), so there is no Save button: Cancel, then File › Save.
fn guard_unload(dirty: Rc<Cell<bool>>, files: Arc<BrowserFiles>) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_unload = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        // A save still in the browser's picker hasn't written anything yet.
        if dirty.get() || files.pending_pick().is_some() {
            e.prevent_default();
            // Older browsers ask only when `returnValue` is set.
            e.set_return_value("unsaved changes");
        }
    });
    window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_unload.forget();
    Ok(())
}
