use egui::{Align2, Context, Layout};

use super::{Direction, align2, apply, end_panel, is_rtl, row, start_panel, trailing};

#[test]
fn a_context_is_left_to_right_until_a_direction_is_applied() {
    let ctx = Context::default();
    assert!(!is_rtl(&ctx));
    apply(&ctx, Direction::Rtl);
    assert!(is_rtl(&ctx));
    assert!(ctx.global_style().right_to_left, "egui's own chrome mirrors too");
    apply(&ctx, Direction::Ltr);
    assert!(!is_rtl(&ctx) && !ctx.global_style().right_to_left);
}

#[test]
fn rows_and_anchors_follow_the_direction() {
    let (ltr, rtl) = (Direction::Ltr, Direction::Rtl);
    assert_eq!(row(&ltr), Layout::left_to_right(egui::Align::Center));
    assert_eq!(row(&rtl), Layout::right_to_left(egui::Align::Center));
    assert_eq!(trailing(&rtl), Layout::left_to_right(egui::Align::Center));
    assert_eq!(align2(&rtl, Align2::LEFT_TOP), Align2::RIGHT_TOP);
    assert_eq!(align2(&ltr, Align2::LEFT_TOP), Align2::LEFT_TOP);
}

#[test]
fn panels_sit_at_the_reading_start_and_end() {
    // A panel's side shows in where it lays out: a start panel takes the left edge left to right.
    for (dir, start_left) in [(Direction::Ltr, true), (Direction::Rtl, false)] {
        let ctx = Context::default();
        let mut start = egui::Rect::NOTHING;
        let mut end = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            start = start_panel(&dir, "start").show(ui, |ui| ui.label("start")).response.rect;
            end = end_panel(&dir, "end").show(ui, |ui| ui.label("end")).response.rect;
        });
        out.textures_delta.clear();
        assert_eq!(start.center().x < end.center().x, start_left, "{dir:?}: start {start:?}, end {end:?}");
    }
}
