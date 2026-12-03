//! The Arabic interface reads from the right, as in Craft Docs and Craft Sheets.
//! `CRAFT_SLIDES_RTL_SCREENSHOT=path.png` saves the window.

use deckcraft_engine::Session;
use egui_kittest::kittest::Queryable;

use crate::i18n::Language;
use crate::{Services, SlideApp};

/// The window at 1280 × 800 in `language`, after its first frames.
fn window(language: Language, setup: impl FnOnce(&mut SlideApp)) -> egui_kittest::Harness<'static, SlideApp> {
    let mut h = crate::test_harness::harness_with(
        Session::with_new(),
        Services::default(),
        egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)),
        |_| {},
    );
    h.state_mut().ui.language = language;
    setup(h.state_mut());
    h.run_steps(6);
    h
}

fn arabic() -> egui_kittest::Harness<'static, SlideApp> {
    window(Language::Ar, |_| {})
}

fn shot(h: &mut egui_kittest::Harness<'static, SlideApp>, name: &str) {
    if let Ok(path) = std::env::var("CRAFT_SLIDES_RTL_SCREENSHOT")
        && let Ok(img) = h.render()
    {
        let _ = img.save(std::path::Path::new(&path).with_file_name(name));
    }
}

/// The framework's controls (ribbon tabs, the status bar) read the suite's Arabic too, not only
/// the app's own egui labels.
#[test]
fn the_ribbon_tabs_are_in_arabic() {
    let h = arabic();
    assert!(h.query_all_by_label("الصفحة الرئيسية").next().is_some(), "Home in Arabic");
    assert!(h.query_all_by_label("إدراج").next().is_some(), "Insert in Arabic");
    assert!(h.query_all_by_label("Insert").next().is_none(), "no English Insert tab");
    assert!(h.query_all_by_label("تقديم").next().is_some(), "Present in Arabic");
}

/// A dialog, which the framework draws in a layer of its own, reads the interface language too.
#[test]
fn dialogs_are_in_arabic() {
    let mut h = arabic();
    h.state_mut().open_dialog("replaceFonts", serde_json::json!({}));
    h.run_steps(6);
    assert!(crate::dialogs::open_keys(&h.ctx).iter().any(|key| key == "replaceFonts"), "the dialog is open");
    assert!(h.query_all_by_label("إلغاء").next().is_some(), "Cancel in Arabic");
    assert!(h.query_all_by_label("Cancel").next().is_none(), "no English Cancel");
}

/// The Arabic, Persian and Hebrew interfaces draw in every build, the browser's included: the
/// interface has Arabic and Hebrew faces even when craft-fonts embedded none (its web build embeds
/// only Inter and BIZ UDPGothic).
#[test]
fn right_to_left_interfaces_have_their_faces() {
    use craft::ui::fonts::{FontRef, Sample, missing_glyphs};
    let stack = crate::app::ui_fonts().ui_language("ar").stack();
    for (code, script, text) in [("ar", "Arab", "الصفحة الرئيسية"), ("fa", "Arab", "صفحه اصلی"), ("he", "Hebr", "דף הבית")]
    {
        let missing = missing_glyphs(&stack, &FontRef::proportional(), [Sample::new(code, script, text)], false);
        assert!(missing.is_empty(), "{code}: {missing:?}");
    }
}

#[test]
fn the_window_reads_from_the_right_in_arabic() {
    let mut h = arabic();
    assert!(craft_collab_ui::direction::is_rtl(&h.ctx));
    shot(&mut h, "slides-ar.png");
    let home = h.query_all_by_label("الصفحة الرئيسية").next().map(|n| n.rect());
    let insert = h.query_all_by_label("إدراج").next().map(|n| n.rect());
    if let (Some(home), Some(insert)) = (home, insert) {
        assert!(home.center().x > insert.center().x, "Home before Insert, from the right: {home:?} {insert:?}");
    }
    // The thumbnails pane is at the right, so the slide ends before it.
    let canvas = h.state().canvas_rect().expect("canvas");
    assert!(canvas.right() < 1280.0 - 140.0, "the thumbnails pane is at the right: {canvas:?}");
}

#[test]
fn the_interface_language_is_a_command_and_survives_a_saved_settings_file() {
    let mut app = crate::test_harness::app_on(&egui::Context::default(), Session::with_new(), Services::default(), |_| {});
    app.run("ui.language", serde_json::json!({"value": "ar"})).unwrap();
    assert_eq!(app.ui.language, Language::Ar);
    assert!(app.run("ui.language", serde_json::json!({"value": "tlh"})).unwrap_err().contains("no interface language"));
    let saved = serde_json::to_value(&app.ui).unwrap();
    assert_eq!(saved["language"], "ar");
    let back: crate::UiState = serde_json::from_value(saved).unwrap();
    assert_eq!(back.language, Language::Ar);
}

/// Task panes (Comments, Format Shape, Animation…) open at the reading end: the left in Arabic,
/// so comment cards are at the left as in Craft Docs.
#[test]
fn task_panes_open_at_the_left_in_arabic() {
    let mut h = arabic();
    h.state_mut().ui.pane = Some("comments".into());
    h.run_steps(4);
    shot(&mut h, "slides-ar-comments.png");
    let canvas = h.state().canvas_rect().expect("canvas");
    assert!(canvas.left() > 200.0, "the Comments pane is at the left of the slide: {canvas:?}");
    // The pane's title, not the status bar's Comments button: the highest of the labels.
    let title = h.query_all_by_label("التعليقات").map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top()));
    let t = title.expect("the Comments pane's title, in Arabic");
    assert!(t.center().x < canvas.left(), "the pane's title is left of the slide: {t:?}");
}

/// About names the suite and credits its author, in the interface language.
#[test]
fn about_credits_hossam_taha_in_the_interface_language() {
    let shows =
        |h: &egui_kittest::Harness<'static, SlideApp>, part: &str| h.query_all_by(|n| n.label().is_some_and(|l| l.contains(part))).next().is_some();
    let mut h = arabic();
    h.state_mut().run("app.about", serde_json::json!({})).unwrap();
    h.run_steps(4);
    assert!(shows(&h, "Craft Slides من تطوير حسام طه"), "the Arabic credit");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.state_mut().run("ui.language", serde_json::json!({"value": "en"})).unwrap();
    h.state_mut().run("app.about", serde_json::json!({})).unwrap();
    h.run_steps(4);
    assert!(shows(&h, "Craft Slides by Hossam Taha"), "the credit");
    assert!(shows(&h, "Part of Craft Collab Suite. Based on DeckCraft by the ArtCraft team."));
}

/// Review › Suggesting: the person's edits become suggestions, marked on the slide, and rejected
/// from the ribbon (`CRAFT_SLIDES_RTL_SCREENSHOT` saves `slides-suggesting.png`).
#[test]
fn suggesting_from_the_review_tab_marks_and_reviews_shapes() {
    let mut h = window(Language::En, |app| {
        app.session.prefs.author = "Ann".into();
        app.ui.tab = "Review".into();
    });
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Suggesting").click();
    h.run_steps(2);
    assert!(h.state().session.suggesting, "the button turns Suggesting on");
    let shapes = |h: &egui_kittest::Harness<'static, SlideApp>| h.state().session.active().unwrap().doc.slides[0].shapes.len();
    let before = shapes(&h);
    h.state_mut().run("shape.insert", serde_json::json!({"preset": "rect", "rect": [300, 200, 200, 120]})).unwrap();
    h.state_mut().run("text.exit", serde_json::json!({})).ok();
    h.run_steps(3);
    shot(&mut h, "slides-suggesting.png");
    assert_eq!(deckcraft_engine::suggest::suggestions(&h.state().session.active().unwrap().doc).len(), 1);
    h.get_by_label("Reject").click();
    h.run_steps(2);
    assert!(deckcraft_engine::suggest::suggestions(&h.state().session.active().unwrap().doc).is_empty());
    assert_eq!(shapes(&h), before, "rejected: the new shape is gone");
}

/// README pictures (`CRAFT_README_SHOTS=dir` writes `slides.png` and `slides-arabic.png`): a deck
/// co-edited by two people with a suggested shape, and the same in Arabic.
#[test]
fn readme_pictures() {
    let Ok(dir) = std::env::var("CRAFT_README_SHOTS") else { return };
    for (lang, file, title, body, note, me, other) in [
        ("en", "slides.png", "Quarterly review", "Revenue up 18%\nThree new markets\nHiring plan for Q3", "Next steps", "Sara Hassan", "Bob Diaz"),
        (
            "ar",
            "slides-arabic.png",
            "المراجعة الفصلية",
            "نمو الإيرادات 18٪\nثلاثة أسواق جديدة\nخطة التوظيف للربع الثالث",
            "الخطوات التالية",
            "سارة حسن",
            "عمر",
        ),
    ] {
        let mut h = window(Language::En, |app| {
            app.run("ui.language", serde_json::json!({"value": lang})).unwrap();
            app.session.prefs.author = me.into();
        });
        let s = h.state_mut();
        let ids: Vec<u32> = s.session.active().unwrap().doc.slides[0].shapes.iter().map(|x| x.id.0).collect();
        s.run("text.set", serde_json::json!({"id": ids[0], "text": title})).unwrap();
        s.run("slide.new", serde_json::json!({"layout": "Title and Content"})).unwrap();
        let ids2: Vec<u32> = s.session.active().unwrap().doc.slides[1].shapes.iter().map(|x| x.id.0).collect();
        s.run("text.set", serde_json::json!({"id": ids2[0], "text": title})).unwrap();
        s.run("text.set", serde_json::json!({"id": ids2[1], "text": body})).unwrap();
        s.run("slide.new", serde_json::json!({"layout": "Title and Content"})).unwrap();
        let ids3: Vec<u32> = s.session.active().unwrap().doc.slides[2].shapes.iter().map(|x| x.id.0).collect();
        s.run("text.set", serde_json::json!({"id": ids3[0], "text": note})).unwrap();
        if lang == "ar" {
            // An English template's placeholders are left-aligned: Arabic text set right, as its author would.
            for (slide, ids) in [(0, &ids), (1, &ids2), (2, &ids3)] {
                s.run("slide.go", serde_json::json!({"index": slide})).unwrap();
                for id in ids.iter().take(2) {
                    s.run("edit.select", serde_json::json!({"ids": [id]})).ok();
                    s.run("format.alignRight", serde_json::json!({})).ok();
                }
            }
        }
        s.run("slide.go", serde_json::json!({"index": 1})).unwrap();
        s.run("review.suggesting", serde_json::json!({"on": true})).unwrap();
        s.run("shape.insert", serde_json::json!({"preset": "roundRect", "rect": [640, 330, 260, 110]})).unwrap();
        s.run("text.exit", serde_json::json!({})).ok();
        s.run("review.suggesting", serde_json::json!({"on": false})).unwrap();
        s.run("edit.deselect", serde_json::json!({})).ok();
        let slide = s.session.active().unwrap().doc.slides[1].id;
        let mut sel = s.session.active().unwrap().selection.clone();
        sel.shapes = vec![deckcraft_model::ShapeId(ids2[1])];
        s.peers = vec![crate::canvas::peers::RemotePeer {
            name: other.into(),
            color: 1,
            place: Some(deckcraft_engine::collab::SlidePlace { slide, selection: sel }),
            typing: false,
        }];
        h.run_steps(6);
        if let Ok(img) = h.render() {
            img.save(std::path::Path::new(&dir).join(file)).unwrap();
        }
    }
}
