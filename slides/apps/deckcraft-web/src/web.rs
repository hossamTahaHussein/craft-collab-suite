//! The browser shell: platform services, the embedding page, and the eframe web runner.

use std::sync::Arc;

use craft::automation::control::ControlChannel;
use craft::host::target::ShellInfo;
use craft::host::{AppInfo, Host, Wake};
use craft::platform::browser_files::BrowserFiles;
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::settings::Location;
use craft::ui::runtime::InstallSpec;
use craft::ui::runtime::env::SystemReader;
use craft::web_host::link::role_token;
use craft::window::policy::Frame;
use craft::window::system::SystemWindows;
use deckcraft_ui_egui::{Platform, SlideApp};
use wasm_bindgen::JsCast as _;

const CANVAS_ID: &str = "deckcraft_canvas";
const LOADING_ID: &str = "deckcraft_loading";

/// Start the browser shell: install logging, locate the canvas, launch the eframe runner,
/// build the sample or blank deck, and replace the loading element when launch finishes.
pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    craft::font_catalog::app::start(craft::font_catalog::app::AppFonts { store_poll: None, ..Default::default() });
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing DeckCraft,
        // opens presentations in it and stores what it saves (`host`); `data-host="page"` on the
        // canvas opts a page in that runs DeckCraft in its own document. The presenter popup is
        // never the framed page.
        let hash = web_sys::window().and_then(|window| window.location().hash().ok()).unwrap_or_default();
        let hosted = role_token(&hash).is_none();
        let bridge = if hosted { crate::host::Bridge::detect(&canvas) } else { None };
        if hosted && bridge.is_none() && query_param("host").as_deref() == Some("parent") {
            log::warn!("?host=parent needs a framing page on the same origin; saves download instead");
        }
        let app_bridge = bridge.clone();
        let mut options = eframe::WebOptions::default();
        if query_has("webgl")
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
                        log::info!("deckcraft-web {}: wgpu backend {:?}", env!("CARGO_PKG_VERSION"), rs.adapter.get_info().backend);
                    }
                    let shell_info = ShellInfo::default();
                    let repaint = cc.egui_ctx.clone();
                    let install = InstallSpec::new(shell_info, Arc::new(SystemWindows))
                        .system(SystemReader::start(move || repaint.request_repaint()))
                        .app_id(deckcraft_ui_egui::os_window::app_id());
                    if role_token(&hash).is_some() {
                        let presenter = crate::presenter::PopupApp::new(&cc.egui_ctx, install).map_err(std::io::Error::other)?;
                        return Ok(Box::new(presenter) as Box<dyn eframe::App>);
                    }
                    let wake = cc.egui_ctx.clone();
                    let files = BrowserFiles::new(move || wake.request_repaint());
                    let files = if app_bridge.is_some() { files.page_saves(craft::web_host::files::page_save) } else { files };
                    let host =
                        Host::builder(AppInfo { id: "deckcraft", name: deckcraft_ui_egui::flavor::app_name(), version: env!("CARGO_PKG_VERSION") })
                            .files(Arc::new(files))
                            .build();
                    let wake = cc.egui_ctx.clone();
                    let (intake, drops) = FileIntake::new(Wake::new(move || wake.request_repaint()));
                    let platform = Platform {
                        install,
                        host,
                        settings: Location::Memory,
                        intake: Some(intake),
                        audio_out: None,
                        control: Some(ControlChannel::new(crate::api::install(cc.egui_ctx.clone()))),
                        frame: Frame::Native,
                        at_exit: None,
                    };
                    if let Some(bridge) = &app_bridge {
                        bridge.listen(cc.egui_ctx.clone());
                    }
                    let mut app = SlideApp::new(&cc.egui_ctx, platform).map_err(|error| std::io::Error::other(error.to_string()))?;
                    app.services.presenter = crate::presenter::opener(&cc.egui_ctx);
                    // In host mode the parent sends the presentation to edit; no sample meanwhile.
                    if app_bridge.is_some() {
                        if let Err(e) = app.start_for_host() {
                            log::error!("new presentation: {e}");
                        }
                    } else if !query_has("blank") {
                        if let Err(e) = deckcraft_engine::sample::open_sample(&mut app.session) {
                            log::error!("sample deck: {e}");
                        }
                    } else if let Err(e) = app.run("file.new", serde_json::json!({})) {
                        log::error!("new presentation: {e}");
                    }
                    if query_has("show") {
                        app.start_show(0, false);
                    }
                    if app_bridge.is_some()
                        && let Some(author) = query_param("author")
                    {
                        crate::host::Bridge::set_author(&mut app, &author);
                    }
                    // `?lang=ar`: the host page picks the interface language; else the browser's.
                    let browser = web_sys::window().and_then(|w| w.navigator().language());
                    if let Some(lang) = query_param("lang").or(browser).and_then(|l| deckcraft_ui_egui::i18n::Language::parse(&l)) {
                        app.ui.language = lang;
                    }
                    // The Assistant calls ChatGPT or Claude from this page with the user's own key.
                    app.services.assistant = Some(craft_assistant::web::http(cc.egui_ctx.clone()));
                    // The suite's page API and co-editing (`craft-collab-page`), with a framing page.
                    let wake = cc.egui_ctx.clone();
                    let page = app_bridge.as_ref().and_then(|_| craft_collab_page::PageChannel::connect("deckcraft", move || wake.request_repaint()));
                    // `?collab=1`: co-edit the presentation the page's relay shares.
                    let collab = (page.is_some() && query_param("collab").as_deref() == Some("1")).then(|| {
                        let link = deckcraft_collab::link::CollabLink::new(query_param("docName"));
                        // `?collabNew=1`: the page opens no file; the first person shares what is open.
                        if query_param("collabNew").as_deref() == Some("1") { link.sharing_what_is_open() } else { link }
                    });
                    Ok(Box::new(WebShell {
                        app,
                        bridge: app_bridge,
                        drops,
                        page,
                        collab,
                        batch: Default::default(),
                        status: (0, None, 1),
                        watcher: crate::suite_api::Watcher::default(),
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
                Err(e) => {
                    el.set_text_content(None);
                    for text in [format!("DeckCraft failed to start: {e:?}"), "A browser with WebGPU or WebGL2 is required.".to_owned()] {
                        match document.create_element("p") {
                            Ok(paragraph) => {
                                paragraph.set_text_content(Some(&text));
                                if let Err(error) = el.append_child(&paragraph) {
                                    log::error!("couldn't display startup failure: {error:?}");
                                }
                            }
                            Err(error) => log::error!("couldn't display startup failure: {error:?}"),
                        }
                    }
                }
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

/// Whether the URL has the flag `key` (`?show`, `&blank=1`). A whole parameter, never a substring:
/// `?author=` is free text.
fn query_has(key: &str) -> bool {
    web_sys::UrlSearchParams::new_with_str(&query()).is_ok_and(|q| q.has(key))
}

/// Opens the embedding page's files before app logic and reports dirtiness afterwards.
struct WebShell {
    app: SlideApp,
    /// The parent page that keeps the files (`?host=parent`).
    bridge: Option<crate::host::Bridge>,
    /// Feeds the files dropped on the canvas into the app's intake once the browser has read them.
    drops: IntakeSender,
    /// The suite's messages with a framing page: the JavaScript API and co-editing.
    page: Option<craft_collab_page::PageChannel>,
    /// Co-editing (`?collab=1`): the link between the replica and the page's relay.
    collab: Option<deckcraft_collab::link::CollabLink>,
    /// Other people's edits wait here to be applied together.
    batch: craft_collab_link::batch::RemoteBatch,
    /// The co-editing status last posted to the page (pending edits, revision, people).
    status: (usize, Option<u64>, usize),
    /// What the page's JavaScript API has been told (`deckcraft:event`).
    watcher: crate::suite_api::Watcher,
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
            use deckcraft_collab::link::{CollabLink, HostRequest};
            let answer = match request {
                HostRequest::Export { id, format } if format == "txt" => {
                    CollabLink::exported(id, crate::suite_api::outline(&self.app).map(String::into_bytes))
                }
                HostRequest::Export { id, format } => {
                    CollabLink::exported(id, crate::suite_api::document_file(&self.app, &format, None).map(|(_, b)| b))
                }
                HostRequest::Run { id, cmd, params, author } => CollabLink::ran(id, crate::suite_api::run_as(&mut self.app, &cmd, params, &author)),
            };
            page.post_collab(&answer);
        }
    }

    /// Other people's edits in, before the app's logic.
    fn co_editing_in(&mut self, ctx: &egui::Context, now: f64) {
        let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) else { return };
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
        link.take_document_ready();
    }

    /// This person's edits and presence out, everyone else's shown, and the co-editing interface.
    fn co_editing_out(&mut self, ctx: &egui::Context, now: f64) {
        let (Some(link), Some(page)) = (self.collab.as_mut(), self.page.as_ref()) else { return };
        for out in link.tick(&mut self.app.session, now) {
            page.post_collab(&out);
        }
        if let Some(note) = link.take_note() {
            self.app.notify(note);
        }
        let peers = link.peers(&self.app.session);
        let status = (link.pending(), link.rev(), peers.len() + 1);
        self.app.peers = peers
            .into_iter()
            .map(|p| deckcraft_ui_egui::canvas::peers::RemotePeer { typing: p.typing(now), name: p.name, color: p.color, place: p.sel })
            .collect();
        if status != self.status {
            self.status = status;
            page.post_collab_status(status.0, status.1, status.2);
        }
        if link.presence_pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // Autosave: the relay chose this editor to save the shared presentation.
        if link.take_save_request() {
            match self.app.run("file.save", serde_json::json!({})) {
                Ok(_) => page.post_collab(&link.saved()),
                Err(e) => log::warn!("co-editing: autosave failed: {e}"),
            }
        }
        co_editing_ui(&mut self.app, link, page, self.bridge.as_ref());
    }

    /// Tell the page what changed this frame.
    fn page_events(&mut self) {
        let Some(page) = self.page.as_ref() else { return };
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

/// The co-editing interface from the link: undo, the offline notice, the save state, Version
/// history and Save my copy.
fn co_editing_ui(
    app: &mut SlideApp,
    link: &mut deckcraft_collab::link::CollabLink,
    page: &craft_collab_page::PageChannel,
    bridge: Option<&crate::host::Bridge>,
) {
    use deckcraft_ui_egui::collab_ui::{CollabRequest, DeckPreview, SyncState, VersionRow};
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
        let deck = json.and_then(|json| <deckcraft_collab::SlidesDoc as craft_collab_link::LinkHost>::decode(&json));
        app.collab.set_preview(rev, DeckPreview::new(deck));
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
                let title = d.title().to_string();
                let stem = std::path::Path::new(&title).file_stem().map_or_else(|| title.clone(), |s| s.to_string_lossy().to_string());
                let name = format!("{stem} (my copy).pptx");
                let saved = deckcraft_pptx::export(&d.doc).map_err(|e| e.to_string()).and_then(|bytes| match bridge {
                    Some(bridge) => bridge.post_save(&name, &bytes),
                    None => Err("no host page".to_string()),
                });
                app.notify(saved.map_or_else(|e| e, |()| format!("Saved {name}")));
            }
        }
    }
}

impl eframe::App for WebShell {
    /// Delegate one eframe logic pass to the wrapped application, opening the files the parent
    /// page sent first and telling it about unsaved changes after.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time) * 1000.0;
        if let Some(bridge) = &self.bridge {
            bridge.open_files(&mut self.app);
        }
        self.co_editing_in(ctx, now);
        self.app.logic(ctx);
        self.page_api();
        self.co_editing_out(ctx, now);
        self.page_events();
        if let Some(bridge) = &self.bridge {
            bridge.report_dirty(&self.app);
        }
        if self.app.show.is_none()
            && let Some(host) = self.app.services.presenter.as_mut()
        {
            host.close();
        }
    }

    /// Delegate only this pass's input to the app's framework hooks. Browsers read dropped files
    /// only asynchronously: this pass's drops are taken here and reach the app's intake, in drop
    /// order, once read. A file that cannot be read arrives without bytes, which the app reports.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let dropped = std::mem::take(&mut raw.dropped_files);
        if !dropped.is_empty() {
            let drops = self.drops.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let mut files = Vec::with_capacity(dropped.len());
                for file in dropped {
                    let name = file.path().file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                    let bytes = match file.bytes_async().await {
                        Ok(bytes) => Some(bytes.into()),
                        Err(error) => {
                            log::error!("couldn't read dropped file {name}: {error}");
                            None
                        }
                    };
                    files.push(DroppedFile { path: None, name, bytes });
                }
                drops.dropped(files);
            });
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}
