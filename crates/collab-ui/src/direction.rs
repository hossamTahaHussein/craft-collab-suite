//! The interface direction Craft Sheets and Craft Slides lay their chrome out by: right to left in
//! an Arabic, Persian or Hebrew interface, as Craft Docs draws it. Kept from craft-ui's former
//! `direction` module (storytold/craft-libs c5a1cbfb), which the craft framework replaced with its
//! own environment direction; these two apps still draw with egui directly.
//!
//! [`apply`] stores the direction on the context and sets egui's `Style::right_to_left`, which
//! mirrors egui's own chrome (submenus, scroll bars, window title bars). Installing a whole new
//! style resets that field, so call [`apply`] again after a theme change.

use egui::{Align, Align2, AsIdSalt, Context, Id, Layout, Panel, Ui};

pub use craft_i18n::Direction;

fn key() -> Id {
    Id::unique("craft_collab_ui::direction")
}

/// Draw the interface on `ctx` in `dir` from the next layout on.
pub fn apply(ctx: &Context, dir: Direction) {
    ctx.data_mut(|d| d.insert_temp(key(), dir));
    ctx.all_styles_mut(|style| style.set_right_to_left(dir == Direction::Rtl));
}

/// The direction of a UI language tag, by its script.
pub fn of_language(tag: &str) -> Direction {
    craft_i18n::direction(tag)
}

/// Anything the interface direction can be read from.
pub trait HasDirection {
    /// The direction.
    fn direction(&self) -> Direction;
}

impl HasDirection for Direction {
    fn direction(&self) -> Direction {
        *self
    }
}

impl HasDirection for Context {
    /// The direction last [`apply`]-ed to this context; left to right before that.
    fn direction(&self) -> Direction {
        self.data(|d| d.get_temp(key())).unwrap_or(Direction::Ltr)
    }
}

impl HasDirection for Ui {
    fn direction(&self) -> Direction {
        self.ctx().direction()
    }
}

/// Is the interface drawn right to left?
pub fn is_rtl(d: &impl HasDirection) -> bool {
    d.direction() == Direction::Rtl
}

/// A side panel at the reading start: left, or right in a right-to-left interface.
pub fn start_panel(d: &impl HasDirection, id_salt: impl AsIdSalt) -> Panel {
    if is_rtl(d) { Panel::right(id_salt) } else { Panel::left(id_salt) }
}

/// A side panel at the reading end: right, or left in a right-to-left interface.
pub fn end_panel(d: &impl HasDirection, id_salt: impl AsIdSalt) -> Panel {
    if is_rtl(d) { Panel::left(id_salt) } else { Panel::right(id_salt) }
}

/// A vertically centred row in reading order.
pub fn row(d: &impl HasDirection) -> Layout {
    if is_rtl(d) { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) }
}

/// A vertically centred row that starts from the reading end, for groups pinned to the far end
/// of a bar: a dialog's buttons, a title bar's controls, a status bar's zoom field.
pub fn trailing(d: &impl HasDirection) -> Layout {
    if is_rtl(d) { Layout::left_to_right(Align::Center) } else { Layout::right_to_left(Align::Center) }
}

/// An anchor written for left to right, mirrored in a right-to-left interface.
pub fn align2(d: &impl HasDirection, ltr: Align2) -> Align2 {
    if is_rtl(d) { ltr.flipped_x() } else { ltr }
}

#[cfg(test)]
mod tests;
