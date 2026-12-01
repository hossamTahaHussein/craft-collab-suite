//! Co-editing through the drawn interface: Version history from the status bar to Restore, the
//! title bar's save indicator and role, and undo while co-editing. The host side (the relay's
//! list, preview and restore) is the web app's; here it is played by filling `app.collab`.

use std::sync::Arc;

use deckcraft_engine::Session;
use deckcraft_engine::collab::CollabRole;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::Services;

fn shared_session() -> Session {
    let mut session = Session::with_new();
    session.set_collab(true);
    session
}

/// A co-edited presentation's app, without a window.
fn shared_app() -> SlideApp {
    let mut app = crate::test_harness::app_on(&egui::Context::default(), shared_session(), Services::default(), |_| {});
    app.collab.active = true;
    app
}

/// The window of a co-edited presentation, set up by `setup`, after its first frames.
fn harness(setup: impl FnOnce(&mut SlideApp)) -> Harness<'static, SlideApp> {
    let mut h =
        crate::test_harness::harness_with(shared_session(), Services::default(), Harness::builder().with_size(egui::vec2(1400.0, 800.0)), |_| {});
    h.state_mut().collab.active = true;
    setup(h.state_mut());
    h.run_steps(4);
    h
}

/// A presentation of `n` slides.
fn deck(n: usize) -> Arc<Presentation> {
    let mut s = Session::with_new();
    for _ in 1..n {
        s.execute("slide.new", &serde_json::json!({})).unwrap();
    }
    s.active().unwrap().doc.clone()
}

#[test]
fn version_history_from_the_status_bar_to_restore() {
    let mut h = harness(|_| {});
    h.get_by_label("Version history").click();
    h.run_steps(3);
    assert!(h.state_mut().take_collab_requests().contains(&CollabRequest::ListVersions), "the list is asked for");
    h.state_mut().collab.set_versions(vec![VersionRow { rev: 7, at: "2026-10-30T09:15:00Z".into(), users: vec!["Ann Lee".into()] }]);
    h.run_steps(3);
    let row = h.query_all_by(|n| n.label().is_some_and(|l| l.contains("Ann Lee"))).next().expect("the version is listed");
    row.click();
    h.run_steps(3);
    assert_eq!(h.state_mut().take_collab_requests(), [CollabRequest::Preview(7)], "picking it asks for it");
    h.state_mut().collab.set_preview(7, DeckPreview::new(Some(deck(2))));
    h.run_steps(3);
    assert!(h.query_by_label("Kept slide 2").is_some(), "the kept slides show");
    h.get_by_label("Restore this version").click();
    h.run_steps(3);
    assert_eq!(h.state_mut().take_collab_requests(), [CollabRequest::Restore(7)]);
    assert!(h.state().collab.history.is_none(), "the window closes");
}

#[test]
fn version_history_is_offered_only_while_co_editing_and_viewers_cannot_restore() {
    let h = harness(|app| {
        app.collab.active = false;
        app.session.set_collab(false);
    });
    assert!(h.query_by_label("Version history").is_none());
    let h = harness(|app| {
        app.session.set_collab_role(CollabRole::View);
        app.collab.history = Some(VersionHistory { rows: Some(Vec::new()), preview: Some((7, Some(DeckPreview::new(Some(deck(1)))))) });
    });
    assert!(h.query_by_label("Kept slide 1").is_some());
    assert!(h.query_by_label("Restore this version").is_none());
}

#[test]
fn a_version_previews_as_its_slides() {
    let ctx = egui::Context::default();
    assert_eq!(DeckPreview::new(Some(deck(3))).slides(&ctx, PREVIEW_WIDTH).len(), 3);
    assert!(DeckPreview::new(None).slides(&ctx, PREVIEW_WIDTH).is_empty());
}

#[test]
fn the_title_bar_says_whether_changes_are_saved_and_the_role() {
    let mut h = harness(|app| {
        app.session.set_collab_role(CollabRole::Comment);
    });
    for state in [SyncState::Saving, SyncState::Saved, SyncState::Offline] {
        h.state_mut().collab.sync = Some(state);
        h.run_steps(2);
        let at = h.get_by_label(state.label()).rect();
        assert!(at.max.y < 40.0, "{} is in the title bar: {at:?}", state.label());
    }
    assert!(h.query_by_label("Commenting").is_some());
}

#[test]
fn undo_while_co_editing_is_the_hosts_and_never_a_viewers() {
    let mut app = shared_app();
    assert_eq!(app.collab_undo_state(), Some((false, false)));
    assert!(!crate::qat::is_enabled(&app, "edit.undo"));
    app.collab.can_undo = true;
    assert_eq!(app.collab_undo_state(), Some((true, false)));
    assert!(crate::qat::is_enabled(&app, "edit.undo"));
    app.session.set_collab_role(CollabRole::View);
    assert_eq!(app.collab_undo_state(), Some((false, false)));
    app.collab.active = false;
    assert_eq!(app.collab_undo_state(), None, "not co-editing: the presentation's own undo");
}

#[test]
fn the_read_only_notice_offers_a_copy() {
    let mut h = harness(|app| {
        app.collab.offline = true;
    });
    h.get_by_label("Save my copy").click();
    h.run_steps(3);
    assert_eq!(h.state_mut().take_collab_requests(), [CollabRequest::SaveMyCopy]);
}
