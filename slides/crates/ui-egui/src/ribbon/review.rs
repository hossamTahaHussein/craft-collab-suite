use super::{Icon, SlideApp, json};
use craft::keymap::CommandRef;
use craft::menu::ribbon::{RibbonGroup, RibbonRow};
use craft::ui::buttons::{Arrangement, Button, ToggleButton};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _, TooltipSpec, Trigger};
use craft::ui::controls::disclosure::DisclosureGlyph;
use craft::ui::layout_components::Stack;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::commands;

/// Opens proofing, comparison and comment commands.
pub(crate) fn review(app: &mut SlideApp, row: &mut RibbonRow<'_>) {
    row.group(RibbonGroup::new("review.proofing", "Proofing", Icon::Spelling.id().into()), |ui| {
        Button::command(CommandRef::with_params("app.dialog", json!({"id": "spelling"})))
            .icon(Icon::Spelling.id())
            .label("Spelling")
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Button::command("review.thesaurusPane").icon(Icon::Thesaurus.id()).label("Thesaurus").arrangement(Arrangement::Stacked).show(ui);
    });
    row.group(RibbonGroup::new("review.accessibility", "Accessibility", Icon::Accessibility.id().into()), |ui| {
        Button::command(CommandRef::with_params("app.dialog", json!({"id": "accessibility"})))
            .icon(Icon::Accessibility.id())
            .label("Check Accessibility")
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
    row.group(RibbonGroup::new("review.language", "Language", Icon::Language.id().into()), |ui| {
        Button::new("Translate")
            .icon(Icon::Translate.id())
            .arrangement(Arrangement::Stacked)
            .enabled(false)
            .tooltip(TooltipSpec::new("Translate").disabled_text("Translation needs a language model (not bundled)"))
            .show(ui);
        Button::command(CommandRef::with_params("app.dialog", json!({"id": "language"})))
            .icon(Icon::Language.id())
            .label("Language")
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
    row.group(RibbonGroup::new("review.compare", "Compare", Icon::Compare.id().into()), |ui| {
        Button::command("app.compareDialog").icon(Icon::Compare.id()).label("Compare").arrangement(Arrangement::Stacked).show(ui);
        let comparing = commands::resolve(ui.ctx(), "review.endCompare").enabled;
        Button::command(CommandRef::with_params("review.accept", json!({"all": true})))
            .icon(Icon::Check.id())
            .label("Accept All")
            .enabled(comparing)
            .arrangement(Arrangement::Stacked)
            .show(ui);
        if Button::command("review.endCompare").icon(Icon::Close.id()).label("End Review").arrangement(Arrangement::Stacked).show(ui).clicked()
            && app.ui.pane.as_deref() == Some("revisions")
        {
            // The pane close follows End Review in the bound command's dispatch queue.
            let _ = commands::fire(ui.ctx(), CommandRef::with_params("view.pane", json!({"pane": null})), commands::FireSource::Pointer);
        }
    });
    suggesting(app, row);
    row.group(RibbonGroup::new("review.comments", "Comments", Icon::ShowComments.id().into()), |ui| {
        Button::command(CommandRef::with_params("app.dialog", json!({"id": "comment"})))
            .icon(Icon::NewComment.id())
            .label("New Comment")
            .arrangement(Arrangement::Stacked)
            .show(ui);
        Stack::new().show(ui, |ui, _| {
            let params = match app.ui.comment_focus {
                Some((slide, index)) if app.session.active().is_some_and(|d| d.selection.slide == slide) => json!({"slide": slide, "index": index}),
                _ => json!({}),
            };
            Button::command(CommandRef::with_params("comment.prev", params.clone())).icon(Icon::PrevComment.id()).label("Previous").show(ui);
            Button::command(CommandRef::with_params("comment.next", params)).icon(Icon::NextComment.id()).label("Next").show(ui);
        });
        Button::command("comment.delete").icon(Icon::DeleteComment.id()).label("Delete").arrangement(Arrangement::Stacked).show(ui);
        ToggleButton::command(CommandRef::with_params("view.pane", json!({"pane": "comments", "toggle": true})))
            .icon(Icon::ShowComments.id())
            .label("Show Comments")
            .arrangement(Arrangement::Stacked)
            .show(ui);
    });
}

/// Suggesting: this person's edits become suggestions, and the buttons that accept or reject them
/// (the selected shapes', else the slide's; or everyone's, or one person's, from the menu).
fn suggesting(app: &mut SlideApp, row: &mut RibbonRow<'_>) {
    let tr = crate::i18n::tr;
    let suggester = app.session.collab_role() == deckcraft_engine::collab::CollabRole::Suggest;
    let on = app.session.suggesting || suggester;
    let (any, here) = app.session.active().map_or((false, false), |d| {
        let list = deckcraft_engine::suggest::cached(&d.doc);
        (!list.is_empty(), !deckcraft_engine::suggest::reachable(&d.doc, &d.selection, &list).is_empty())
    });
    let mut people: Vec<String> =
        app.session.active().map(|d| deckcraft_engine::suggest::cached(&d.doc).iter().map(|x| x.author.clone()).collect()).unwrap_or_default();
    people.sort();
    people.dedup();
    row.group(RibbonGroup::new("review.suggesting", "Suggesting", Icon::Pen.id().into()), |ui| {
        // A suggester's edits are always suggestions: the role decides, not the button.
        ToggleButton::command(CommandRef::with_params("review.suggesting", json!({"on": !on})))
            .icon(Icon::Pen.id())
            .label("Suggesting")
            .arrangement(Arrangement::Stacked)
            .selected(on)
            .enabled(!suggester)
            .tooltip(TooltipSpec::new(tr("Suggest changes that others accept or reject")))
            .show(ui);
        // Reviewing is for people who may edit, as in Craft Docs.
        if suggester {
            return;
        }
        Stack::new().show(ui, |ui, _| {
            for (icon, label, id) in [(Icon::Check, "Accept", "review.acceptSuggestion"), (Icon::Close, "Reject", "review.rejectSuggestion")] {
                Button::command(id).icon(icon.id()).label(label).enabled(here).show(ui);
            }
        });
        let opener = Button::new("All Suggestions")
            .icon(Icon::Check.id())
            .arrangement(Arrangement::Stacked)
            .trailing_icon(DisclosureGlyph::menu_button())
            .enabled(any)
            .show(ui);
        Menu::new("All Suggestions").opened_by(&opener.response, Trigger::Click).show(ui, |ui, cx| {
            let mut item = |label: String, id: &str, params: serde_json::Value| {
                if MenuItem::command(CommandRef::with_params(id, params)).label(label).show(ui).ran {
                    cx.request_close();
                }
            };
            item(tr("Accept All Suggestions").to_string(), "review.acceptAllSuggestions", json!({}));
            item(tr("Reject All Suggestions").to_string(), "review.rejectAllSuggestions", json!({}));
            for person in &people {
                for (label, id) in
                    [("Accept {}'s Suggestions", "review.acceptAllSuggestions"), ("Reject {}'s Suggestions", "review.rejectAllSuggestions")]
                {
                    item(tr(label).replace("{}", person), id, json!({"author": person}));
                }
            }
        });
    });
}
