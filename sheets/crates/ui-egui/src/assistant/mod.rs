//! The Assistant in Craft Sheets on the web: ChatGPT or Claude reads and edits the open workbook
//! through the MCP tools ([`gridcraft_mcp::tools`]), run on the live app through its control
//! methods. A request is one Undo step (outside co-editing: a co-edited workbook undoes command
//! by command). The pane, the providers and the loop are the suite's (`craft_assistant`); the
//! rules for a spreadsheet are [`guard`]'s.
//!
//! Web only: the page gives the transport ([`crate::Services::assistant`]).

use std::sync::Arc;

use craft_assistant::pane::{self, QuickAction};
use craft_assistant::{AppKind, AssistantUi, CallCx, Called, PermissionKind, ToolCall, Workspace};
use gridcraft_engine::model::Workbook;
use gridcraft_mcp::Backend;
use serde_json::{Value as Json, json};

use crate::SheetApp;

mod guard;

/// The MCP tools the model gets: the open workbook only. No files, windows, undo or screenshots.
const TOOLS: &[&str] = &[
    "inspect_workbook",
    "read_range",
    "get_cell",
    "evaluate_formula",
    "list_functions",
    "list_commands",
    "select",
    "set_cell",
    "write_range",
    "format_range",
    "insert_chart",
    "create_table",
    "sort_range",
    "filter",
    "execute_command",
];

const QUICK: &[QuickAction] = &[
    QuickAction { label: "Explain this formula", prompt: "Explain the formula in the selected cell in plain words. Don't change the workbook." },
    QuickAction {
        label: "Write a formula",
        prompt: "Help me write a formula for the selected cell: ask me what it should calculate, then write it.",
    },
    QuickAction {
        label: "Analyze this data",
        prompt: "Look at the selected data (or the sheet's data) and tell me the main trends and outliers. Don't change the workbook.",
    },
    QuickAction { label: "Chart this", prompt: "Make a chart of the selected data, next to it, of the kind that shows it best." },
];

const NOT_HERE: &str = "The Assistant is available in Craft Sheets on the web.";
/// Most cells of the selection quoted to the model.
const CONTEXT_CELLS: &str = "A1:Z200";

/// The pane and the request it runs.
pub struct State {
    pub ui: AssistantUi,
    /// The window's context, from the last frame: `ui.assistant` run as a command has none.
    ctx: Option<egui::Context>,
    /// After the assistant's last edit: the document, its Undo depth and its workbook. While
    /// nobody else edits, the next edit joins the same Undo step.
    mark: Option<(u64, usize, Arc<Workbook>)>,
}

impl Default for State {
    /// With the settings stored in this browser.
    fn default() -> Self {
        State { ui: AssistantUi::new(), ctx: None, mark: None }
    }
}

/// The open workbook as the agent sees it.
pub(crate) struct SheetsWorkspace<'a> {
    pub app: &'a mut SheetApp,
    pub ctx: &'a egui::Context,
}

/// The app's control methods, limited to what the assistant may do.
struct Local<'a, 'b> {
    ws: &'a mut SheetsWorkspace<'b>,
    cx: &'a CallCx,
    read: bool,
    need: Option<(PermissionKind, String)>,
}

impl Local<'_, '_> {
    fn control(&mut self, method: &str, p: &Json) -> Result<Json, String> {
        match crate::control::handle(self.ws.app, self.ws.ctx, method, p) {
            crate::control::Outcome::Done(v) if v["ok"] == true => Ok(v["result"].clone()),
            crate::control::Outcome::Done(v) => Err(v["error"].as_str().unwrap_or("failed").to_string()),
            crate::control::Outcome::Screenshot { .. } => Err("not available to the assistant".into()),
        }
    }

    fn execute(&mut self, p: &Json) -> Result<Json, String> {
        let id = p.get("command").and_then(Json::as_str).ok_or("missing `command`")?;
        if guard::blocked(id) {
            return Err(format!("`{id}` isn't available to the assistant"));
        }
        if !guard::mutates(id) {
            let r = self.control("engine.execute", p);
            self.read |= r.is_ok();
            return r;
        }
        if !self.cx.read {
            return Err(guard::READ_FIRST.into());
        }
        if self.ws.app.session.read_only().0 {
            return Err(guard::READ_ONLY.into());
        }
        let params = p.get("params").cloned().unwrap_or(json!({}));
        if let Some(why) = guard::removal(&self.ws.app.session, id, &params)
            && !self.cx.allows(PermissionKind::Delete)
        {
            self.need.get_or_insert((PermissionKind::Delete, why));
            return Err("Waiting for the user's permission.".into());
        }
        self.control("engine.execute", p)
    }
}

impl Backend for Local<'_, '_> {
    fn call(&mut self, method: &str, params: Json) -> Result<Json, String> {
        if self.need.is_some() {
            return Err("Waiting for the user's permission.".into());
        }
        if ["window", "doc"].iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null())) {
            return Err(guard::OTHER_WINDOW.into());
        }
        match method {
            "engine.execute" => self.execute(&params),
            "engine.commands" => self.control(method, &params).map(|v| match v {
                Json::Array(all) => Json::Array(all.into_iter().filter(|c| c["id"].as_str().is_some_and(|id| !guard::blocked(id))).collect()),
                v => v,
            }),
            "document.inspect" | "sheet.read" => {
                let r = self.control(method, &params);
                self.read |= r.is_ok();
                r
            }
            m => Err(format!("`{m}` isn't available to the assistant")),
        }
    }
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "assistant".into()
    }
}

impl SheetsWorkspace<'_> {
    /// The active document's id, Undo depth and workbook.
    fn now(&self) -> Option<(u64, usize, Arc<Workbook>)> {
        self.app.session.active().map(|d| (d.uid, d.undo.len(), d.wb.clone()))
    }

    /// Fold the Undo steps this call made into one, and into the assistant's step before it when
    /// nobody edited in between. Co-editing keeps its own history, command by command.
    fn join_steps(&mut self, before: Option<(u64, usize, Arc<Workbook>)>) {
        let Some((uid, len, wb)) = before else { return };
        let mark = self.app.assistant.mark.take();
        let collab = self.app.session.collab();
        let Some(d) = self.app.session.active_mut().filter(|d| d.uid == uid) else { return };
        if Arc::ptr_eq(&d.wb, &wb) || collab {
            self.app.assistant.mark = mark;
            return;
        }
        let ours = mark.filter(|(u, l, w)| *u == uid && *l == len && Arc::ptr_eq(w, &wb) && *l > 0);
        let base = ours.map_or(len, |(_, l, _)| l - 1);
        if d.undo.len() > base + 1 {
            d.undo.truncate(base + 1);
        }
        if let Some(step) = d.undo.get_mut(base) {
            step.label = "Assistant".into();
        }
        self.app.assistant.mark = Some((uid, d.undo.len(), d.wb.clone()));
    }
}

impl Workspace for SheetsWorkspace<'_> {
    fn app(&self) -> AppKind {
        AppKind::Sheets
    }

    fn tools(&self) -> Vec<Json> {
        gridcraft_mcp::tool_definitions()
            .into_iter()
            .filter(|t| t["name"].as_str().is_some_and(|n| TOOLS.contains(&n)))
            .map(|mut t| {
                if let Some(p) = t.pointer_mut("/inputSchema/properties").and_then(Json::as_object_mut) {
                    p.remove("window");
                    p.remove("doc");
                }
                t
            })
            .collect()
    }

    fn call(&mut self, call: &ToolCall, cx: &CallCx) -> Called {
        let before = self.now();
        let mut local = Local { ws: self, cx, read: false, need: None };
        let result = gridcraft_mcp::call_tool(&mut local, &call.name, &call.args);
        let (read, need) = (local.read, local.need);
        if let Some((kind, description)) = need {
            // Nothing ran past the command that asked; anything before it in the call stays.
            self.join_steps(before);
            return Called::Ask { kind, description };
        }
        let edited = self.now().zip(before.as_ref()).is_some_and(|(n, b)| !Arc::ptr_eq(&n.2, &b.2));
        self.join_steps(before);
        let text: Vec<&str> = result.content.iter().filter_map(|b| b["text"].as_str()).collect();
        Called::Done { text: text.join("\n"), is_error: result.is_error, read, edited }
    }

    fn context(&self) -> Option<String> {
        let d = self.app.session.active()?;
        let sheet = gridcraft_engine::active_sheet(&self.app.session)?;
        let ranges: Vec<String> = d.selection.ranges.iter().map(|r| r.to_string()).collect();
        let first = d.selection.ranges.last()?;
        let mut lines = vec![format!("Selected on sheet “{}”: {} (active cell {})", sheet.name, ranges.join(", "), d.selection.active.a1())];
        let limit = gridcraft_engine::core::RangeRef::parse(CONTEXT_CELLS)?;
        let rows = (first.end.row.saturating_sub(first.start.row)).min(limit.end.row);
        let cols = (first.end.col.saturating_sub(first.start.col)).min(limit.end.col);
        for r in 0..=rows {
            let cells: Vec<String> = (0..=cols)
                .filter_map(|c| {
                    let at = gridcraft_engine::core::CellRef::new(first.start.row + r, first.start.col + c);
                    let cell = sheet.cells.get(at)?;
                    let shown = match &cell.formula {
                        Some(f) => format!("{}: ={} → {}", at.a1(), f.text.trim_start_matches('='), cell.value.display()),
                        None if cell.has_content() => format!("{}: {}", at.a1(), cell.value.display()),
                        None => return None,
                    };
                    Some(shown)
                })
                .collect();
            if !cells.is_empty() {
                lines.push(cells.join(" | "));
            }
        }
        Some(lines.join("\n"))
    }

    fn begin(&mut self, _author: &str) {
        // Edits are the person's own here (Craft Sheets keeps no author on cells), one Undo step.
        self.app.assistant.mark = None;
    }

    fn end(&mut self) {
        self.app.assistant.mark = None;
    }
}

/// The page gave a transport (the web).
pub fn available(app: &SheetApp) -> bool {
    app.services.assistant.is_some()
}

/// Runs `f` with the agent's pane state and the workspace, if there is a transport.
fn with<R>(
    app: &mut SheetApp,
    ctx: &egui::Context,
    f: impl FnOnce(&mut AssistantUi, &mut SheetsWorkspace, &craft_assistant::Http) -> R,
) -> Option<R> {
    let http = app.services.assistant.take()?;
    let mut ui = std::mem::take(&mut app.assistant.ui);
    let r = f(&mut ui, &mut SheetsWorkspace { app, ctx }, &*http);
    app.assistant.ui = ui;
    app.services.assistant = Some(http);
    Some(r)
}

/// Every frame: take in what arrived (also with the pane closed).
pub fn poll(app: &mut SheetApp, ctx: &egui::Context) {
    if app.assistant.ctx.is_none() {
        app.assistant.ctx = Some(ctx.clone());
    }
    if with(app, ctx, |ui, ws, http| pane::poll(ui, ws, http)) == Some(true) {
        ctx.request_repaint();
    }
}

/// Ask (tests).
#[cfg(test)]
pub(crate) fn ask(app: &mut SheetApp, ctx: &egui::Context, text: &str) -> Result<(), String> {
    with(app, ctx, |ui, ws, http| ui.agent.ask(text, &ui.settings.clone(), ws, http)).unwrap_or(Err(NOT_HERE.into()))
}

/// Answer a permission prompt (tests).
#[cfg(test)]
pub(crate) fn decide(app: &mut SheetApp, ctx: &egui::Context, d: craft_assistant::Decision) {
    with(app, ctx, |ui, ws, http| ui.agent.decide(d, ws, http));
}

/// The pane, on the right of the grid, when open.
pub fn show(app: &mut SheetApp, ui: &mut egui::Ui) {
    if !app.assistant.ui.open || !available(app) {
        return;
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    let ctx = ui.ctx().clone();
    let lang = app.ui.language;
    let tr = move |s: &str| lang.tr(s).to_string();
    egui::Panel::right("assistant_pane")
        .default_size(340.0)
        .resizable(true)
        .frame(egui::Frame::NONE.fill(t.ribbon).inner_margin(10).stroke(egui::Stroke::new(1.0, t.ribbon_border)))
        .show(ui, |ui| {
            with(app, &ctx, |st, ws, http| pane::show(ui, st, ws, http, &tr, QUICK));
        });
}

/// `ui.assistant` {open?, ask?, stop?, clear?}: see [`pane::command`].
pub(crate) fn command(app: &mut SheetApp, ctx: Option<&egui::Context>, p: &Json) -> Result<Json, String> {
    let ctx = ctx.cloned().or_else(|| app.assistant.ctx.clone()).unwrap_or_default();
    with(app, &ctx, |ui, ws, http| pane::command(ui, ws, http, p)).unwrap_or(Err(NOT_HERE.into()))
}

#[cfg(test)]
mod tests;
