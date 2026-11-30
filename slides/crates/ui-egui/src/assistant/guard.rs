//! The rules enforced on every command the model runs in Craft Slides: read before edit, nothing
//! a read-only presentation refuses, no files, local media, undo, the show or windows, and
//! permission before removing content.
//!
//! Removals are judged before the command runs, from what it would remove: in a co-edited
//! presentation a command goes out to everyone as it runs, so it can't be taken back after.

use deckcraft_engine::model::{Shape, ShapeId, ShapeKind};
use deckcraft_engine::{DocState, Session, find_command};
use serde_json::Value;

/// Removing this many characters of text in one command asks.
pub const TEXT_MIN_CHARS: usize = 120;

pub const READ_FIRST: &str =
    "Refused: read the presentation first (inspect_document or inspect_slide). Edits are allowed once you have read it in this request.";
pub const READ_ONLY: &str =
    "Refused: the presentation is read only for this person, so the assistant can't change it either. You can still read it and answer questions.";

/// Commands that remove something whole: they always ask.
const REMOVE_WHOLE: &[&str] = &["master.deleteLayout", "section.removeAll", "table.deleteRow", "table.deleteColumn", "comment.delete"];

/// Commands the assistant may not run: files and anything read from this computer, undo, the
/// slide show, windows and the app's own dialogs.
pub fn blocked(id: &str) -> bool {
    const PREFIXES: &[&str] = &["file.", "app.", "show.", "window.", "ui.", "macro.", "record."];
    PREFIXES.iter().any(|p| id.starts_with(p))
        || matches!(
            id,
            "edit.undo" | "edit.redo" | "edit.repeat" | "review.suggesting" | "insert.picture" | "insert.video" | "insert.audio" | "insert.object"
        )
}

/// Whether `id` changes the presentation (so it needs the model to have read it first).
pub fn mutates(id: &str) -> bool {
    find_command(id).is_none_or(|c| c.undoable || c.journal)
}

fn chars(s: &Shape) -> usize {
    let own = s.text.as_ref().map_or(0, |t| t.text().chars().filter(|c| !c.is_whitespace()).count());
    let kids = match &s.kind {
        ShapeKind::Group { children, .. } => children.iter().map(chars).sum(),
        _ => 0,
    };
    own + kids
}

/// A shape worth asking about: it has text, or is more than an empty box (a picture, a table, a
/// chart, a group).
fn has_content(s: &Shape) -> bool {
    chars(s) > 0 || !matches!(s.kind, ShapeKind::Shape)
}

/// The characters a text selection covers.
fn selected_chars(d: &DocState) -> usize {
    let Some(sel) = &d.selection.text else { return 0 };
    let Some(body) = d.shape(sel.shape).and_then(|s| s.text.as_ref()) else { return 0 };
    let (a, b) = if sel.anchor <= sel.caret { (sel.anchor, sel.caret) } else { (sel.caret, sel.anchor) };
    let lens: Vec<usize> = body.paragraphs.iter().map(|p| p.text().chars().count()).collect();
    if a.0 == b.0 {
        return b.1.saturating_sub(a.1);
    }
    let first = lens.get(a.0).copied().unwrap_or(0).saturating_sub(a.1);
    let middle: usize = lens.get(a.0 + 1..b.0).map_or(0, |m| m.iter().sum());
    first + middle + b.1
}

/// Why running `id` with `p` needs the user's permission to remove content, if it does.
pub fn removal(s: &Session, id: &str, p: &Value) -> Option<String> {
    let d = s.active()?;
    let label = find_command(id).map_or(id, |c| c.label);
    match id {
        "slide.delete" => {
            let n = p.get("ids").and_then(Value::as_array).map_or(d.selection.slides.len().max(1), Vec::len);
            Some(format!("Delete {n} slide(s), starting at slide {}", d.selection.slide + 1))
        }
        _ if REMOVE_WHOLE.contains(&id) => Some(label.trim_end_matches('…').to_string()),
        "edit.delete" | "edit.cut" | "text.delete" if d.selection.text.is_some() => {
            let n = selected_chars(d);
            (n >= TEXT_MIN_CHARS).then(|| format!("{label}: about {n} characters of text"))
        }
        "edit.delete" | "edit.cut" => {
            let gone: Vec<&Shape> = d.selected_shapes().into_iter().filter(|s| has_content(s)).collect();
            (!gone.is_empty()).then(|| {
                let names: Vec<&str> = gone.iter().map(|s| s.name.as_str()).collect();
                format!("Delete {} shape(s): {}", gone.len(), names.join(", "))
            })
        }
        "text.set" => {
            let target =
                p.get("id").and_then(Value::as_u64).and_then(|i| u32::try_from(i).ok()).map(ShapeId).or_else(|| d.selection.shapes.first().copied());
            let before = target.and_then(|t| d.shape(t)).map_or(0, chars);
            let after = p.get("text").and_then(Value::as_str).map_or(0, |t| t.chars().filter(|c| !c.is_whitespace()).count());
            let removed = before.saturating_sub(after);
            (removed >= TEXT_MIN_CHARS).then(|| format!("Replace text: about {removed} characters fewer"))
        }
        _ => None,
    }
}
