//! The rules enforced on every command the model runs in Craft Sheets: read before edit,
//! nothing a read-only workbook refuses, no files, windows, undo, macros or protection, and
//! permission before removing content.
//!
//! Removals are judged before the command runs, from the cells it would empty: in a co-edited
//! workbook a command goes out to everyone as it runs, so it can't be taken back quietly after.

use gridcraft_engine::core::{CellRef, MAX_COLS, MAX_ROWS, RangeRef};
use gridcraft_engine::{Session, find_command};
use serde_json::Value as Json;

/// Emptying this many filled cells in one command asks.
pub const CLEAR_MIN_CELLS: usize = 20;

pub const READ_FIRST: &str =
    "Refused: read the workbook first (inspect_workbook or read_range). Edits are allowed once you have read it in this request.";
pub const READ_ONLY: &str =
    "Refused: the workbook is read only for this person, so the assistant can't change it either. You can still read it and answer questions.";
pub const OTHER_WINDOW: &str = "Only the open workbook is available to the assistant: leave out `window` and `doc`.";

/// Commands that remove something whole (a sheet, a chart, a script…): they always ask.
const REMOVE_WHOLE: &[&str] = &[
    "home.deleteSheet",
    "object.delete",
    "chart.delete",
    "pivot.delete",
    "slicer.delete",
    "formulas.deleteName",
    "data.scenarioDelete",
    "review.deleteComment",
    "edit.clearComments",
    "data.removeDuplicates",
    "table.removeDuplicates",
];

/// Commands the assistant may not run.
pub fn blocked(id: &str) -> bool {
    const PREFIXES: &[&str] =
        &["file.", "macro.", "automate.", "window.", "app.", "options.", "ui.", "dialog:", "review.protect", "review.unprotect", "python."];
    PREFIXES.iter().any(|p| id.starts_with(p)) || matches!(id, "edit.undo" | "edit.redo" | "edit.repeat" | "review.suggesting")
}

/// Whether `id` changes the workbook (so it needs the model to have read it first).
pub fn mutates(id: &str) -> bool {
    find_command(id).is_none_or(|c| c.undoable || c.journal)
}

/// The ranges a command works on: its `range` param, else the selection.
fn targets(s: &Session, p: &Json) -> Vec<RangeRef> {
    if let Some(r) = p.get("range").and_then(Json::as_str).and_then(|r| RangeRef::parse(r.rsplit('!').next().unwrap_or(r))) {
        return vec![r];
    }
    s.active().map(|d| d.selection.ranges.clone()).unwrap_or_default()
}

fn whole_rows(r: RangeRef) -> RangeRef {
    RangeRef::new(CellRef::new(r.start.row.min(r.end.row), 0), CellRef::new(r.start.row.max(r.end.row), MAX_COLS - 1))
}

fn whole_cols(r: RangeRef) -> RangeRef {
    RangeRef::new(CellRef::new(0, r.start.col.min(r.end.col)), CellRef::new(MAX_ROWS - 1, r.start.col.max(r.end.col)))
}

/// Filled cells of the active sheet in `ranges`.
fn filled(s: &Session, ranges: &[RangeRef]) -> usize {
    let Some(sheet) = gridcraft_engine::active_sheet(s) else { return 0 };
    ranges.iter().map(|r| sheet.cells.iter_range(*r).filter(|(_, c)| c.has_content()).count()).sum()
}

/// Filled cells `range.setValues` would make empty: its blank values over filled cells.
fn blanked(s: &Session, p: &Json) -> usize {
    let Some(sheet) = gridcraft_engine::active_sheet(s) else { return 0 };
    let Some(start) = targets(s, p).first().map(|r| r.start) else { return 0 };
    let rows = p.get("values").and_then(Json::as_array).cloned().unwrap_or_default();
    let mut n = 0;
    for (i, row) in rows.iter().enumerate() {
        for (j, v) in row.as_array().into_iter().flatten().enumerate() {
            let blank = v.is_null() || v.as_str().is_some_and(str::is_empty);
            let (Ok(i), Ok(j)) = (u32::try_from(i), u32::try_from(j)) else { continue };
            let at = CellRef::new(start.row.saturating_add(i), start.col.saturating_add(j));
            if blank && sheet.cells.get(at).is_some_and(|c| c.has_content()) {
                n += 1;
            }
        }
    }
    n
}

fn sheet_name(s: &Session) -> String {
    gridcraft_engine::active_sheet(s).map(|sh| sh.name.clone()).unwrap_or_default()
}

/// Why running `id` with `p` needs the user's permission to remove content, if it does.
pub fn removal(s: &Session, id: &str, p: &Json) -> Option<String> {
    let label = find_command(id).map_or(id, |c| c.label);
    if id == "home.deleteSheet" {
        return Some(format!("Delete the sheet “{}”", sheet_name(s)));
    }
    if REMOVE_WHOLE.contains(&id) {
        return Some(label.trim_end_matches('…').to_string());
    }
    let ranges = targets(s, p);
    let emptied = match id {
        "edit.clearAll" | "edit.clearContents" | "home.deleteCells" | "edit.cut" => filled(s, &ranges),
        "home.deleteRows" => filled(s, &ranges.iter().copied().map(whole_rows).collect::<Vec<_>>()),
        "home.deleteColumns" => filled(s, &ranges.iter().copied().map(whole_cols).collect::<Vec<_>>()),
        "range.setValues" => blanked(s, p),
        _ => 0,
    };
    if emptied < CLEAR_MIN_CELLS {
        return None;
    }
    let at: Vec<String> = ranges.iter().map(|r| r.to_string()).collect();
    Some(format!("{label}: empty {emptied} filled cells in {} ({})", at.join(", "), sheet_name(s)))
}
