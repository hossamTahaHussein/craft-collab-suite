//! The right-to-left interface (an Arabic, Persian or Hebrew interface language): the framework
//! mirrors the window from the interface direction, as Word's right-to-left versions do;
//! documents keep their own direction, and a right-to-left document's comments sit on the left.

use egui_kittest::kittest::Queryable;
use serde_json::json;

use super::{app, harness};
use crate::WordApp;

/// An app with the interface in `lang`, after its first frames.
fn in_language(lang: &str) -> egui_kittest::Harness<'static, WordApp> {
    let mut a = app();
    a.run("ui.language", json!({"value": lang})).unwrap();
    let mut h = harness(a);
    h.run_steps(4);
    h
}

#[test]
fn an_arabic_interface_is_right_to_left() {
    let _h = in_language("ar");
    assert!(crate::i18n::current().rtl(), "Arabic reads from the right");
    assert_eq!(crate::chrome::interface_direction(), craft::i18n::Direction::Rtl);
    assert_ne!(crate::tl!("Home"), "Home", "the interface is in Arabic");
}

#[test]
fn persian_and_hebrew_are_right_to_left_too() {
    for lang in ["fa", "he"] {
        let _h = in_language(lang);
        assert!(crate::i18n::current().rtl(), "{lang}");
    }
}

#[test]
fn switching_back_to_english_restores_left_to_right() {
    let mut h = in_language("ar");
    h.state_mut().run("ui.language", json!({"value": "en"})).unwrap();
    h.run_steps(4);
    assert!(!crate::i18n::current().rtl());
    assert_eq!(crate::chrome::interface_direction(), craft::i18n::Direction::Ltr);
}

/// The tab strip reads from the right: File is the rightmost tab and Home is to the left of it.
#[test]
fn the_ribbon_tabs_start_at_the_right() {
    let h = in_language("ar");
    let x = |label: &str| h.get_by_label(label).rect().center().x;
    let (file, home, insert) = (x(crate::tl!("File")), x(crate::tl!("Home")), x(crate::tl!("Insert")));
    assert!(file > home && home > insert, "File {file}, Home {home}, Insert {insert}");
    let h = in_language("en");
    let x = |label: &str| h.get_by_label(label).rect().center().x;
    assert!(x("File") < x("Home") && x("Home") < x("Insert"), "left to right in English");
}

/// The page is not mirrored with the interface: an English document still reads from the left.
#[test]
fn the_document_keeps_its_own_direction() {
    let mut h = in_language("ar");
    h.state_mut().run("text.insert", json!({"text": "Hello world"})).unwrap();
    h.run_steps(2);
    let s = &h.state().session;
    assert!(!s.doc.reads_right_to_left(), "an English document stays left to right in an Arabic interface");
}

/// Word puts a right-to-left document's markup area on the left, whatever the interface
/// language; a left-to-right one keeps it on the right.
#[test]
fn comment_balloons_sit_at_the_documents_reading_end() {
    let mut a = app();
    a.run("text.insert", json!({"text": "Hello world"})).unwrap();
    assert!(!crate::canvas::geometry::markup_on_left(&a), "a left-to-right document's comments are on the right");
    a.run("select.all", json!({})).unwrap();
    a.run("para.rtl", json!({})).unwrap();
    assert!(crate::canvas::geometry::markup_on_left(&a), "a right-to-left document's comments are on the left");
}

/// With balloons showing, a right-to-left document's page sits after the markup column at its
/// left, where the same document left to right keeps the column at its right.
#[test]
fn a_right_to_left_documents_markup_column_is_at_the_left_of_its_page() {
    let page_x = |rtl: bool| {
        let mut a = app();
        a.run("text.insert", json!({"text": "Hello world"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("review.newComment", json!({"text": "Note"})).unwrap();
        // New Comment opens the Comments pane, which takes the comments from the margin: close it.
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        if rtl {
            a.run("para.rtl", json!({})).unwrap();
        }
        let mut h = harness(a);
        h.run_steps(6);
        assert!(crate::canvas::geometry::markup_width(h.state()) > 0.0, "balloons show");
        h.state().canvas.shown.laid.first().expect("the page is laid out").min.x
    };
    let (ltr, rtl) = (page_x(false), page_x(true));
    assert!(rtl > ltr + 100.0, "the page moves right of the markup column: {ltr} -> {rtl}");
}
