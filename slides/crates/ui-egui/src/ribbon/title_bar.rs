//! The window title, Quick Access Toolbar and presentation actions.

use craft::keymap::CommandRef;
use craft::theme::Variant;
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::contract::{BodyCx, Props as _, Show as _};
use craft::ui::display::Text;
use craft::ui::shell::{Title, TitleBar, UnsavedMark};
use serde_json::json;

use crate::SlideApp;
use crate::icons::Icon;

/// Shows the document title and command bars using the host's window frame.
pub fn title_bar(app: &mut SlideApp, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>) {
    let text = app.session.active().map(|doc| doc.title().to_string()).unwrap_or_else(|| crate::flavor::app_name().into());
    let dirty = app.session.active().is_some_and(|doc| doc.is_dirty());
    let title = if dirty { Title::unsaved(text).mark(UnsavedMark::Edited) } else { Title::new(text) };
    let dark = app.ui.brightness == crate::state::Brightness::Dark;
    let mut switch_appearance = false;
    // The bar's two ends are separate closures: the co-editing part works on copies.
    let peers = app.peers.clone();
    let words = crate::collab_ui::title_words(app);
    let mut go_to = None;
    // The bar under the OS frame still carries the document's title, centred.
    TitleBar::new().title_when_native().show_titled(
        ui,
        title,
        |ui, _| super::qat::bar(app, ui),
        |ui, _| {
            // The icon names the appearance, so the button rests flat in both, as the old title bar's did: no on plate.
            switch_appearance =
                IconButton::new(if dark { Icon::Sparkle } else { Icon::Palette }.id()).label("Light/Dark appearance").show(ui).clicked();
            ToggleButton::command(CommandRef::with_params("view.pane", json!({"pane": "comments", "toggle": true})))
                .label("Comments")
                .icon(Icon::CommentsBubble.id())
                .icon_only()
                .show(ui);
            Button::command(CommandRef::new("show.fromCurrent")).label(craft::i18n::Word::plain("Present")).variant(Variant::PRIMARY).show(ui);
            IconButton::command(Icon::Search.id(), "app.palette").label("Search commands").show(ui);
            // Co-editing: the other people here (a click goes to them), whether this person's
            // changes have reached the others, and their role.
            if let Some(i) = crate::canvas::peers::avatars(ui, &peers) {
                go_to = peers.get(i).and_then(|p| p.place.clone());
            }
            for words in &words {
                Text::new(crate::i18n::tr(words).to_string()).show(ui);
            }
        },
    );
    if let Some(place) = go_to {
        app.session.set_collab_place(&place);
    }
    if switch_appearance {
        let _ = app.run("view.dark", json!({}));
    }
}
