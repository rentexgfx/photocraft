use egui::{Modifiers, Pos2};
use egui_kittest::kittest::Queryable;

use super::tests::{app, choose_open, harness, right_click, work_path};
use super::{is_shape_picker, menu_rect_if_open, open};
use crate::state::Tool;

#[test]
fn custom_shape_picker_shows_a_new_preset_without_scrolling() {
    let mut app = app();
    app.ui.tool = Tool::Pen;
    work_path(&mut app);
    choose_open(&mut app, "edit.defineCustomShape");
    let id = app.ui.dialogs.last().unwrap().id;
    app.ui.dialog_mut(id).unwrap().fields.insert("name".into(), serde_json::json!("Menu Shape"));
    crate::dialogs::confirm(&mut app, id).unwrap();
    app.ui.tool = Tool::CustomShape;

    let mut h = harness(app);
    let center = h.state().last_canvas_rect.center();
    right_click(&mut h, center, Modifiers::NONE);
    h.get_by_label("Menu Shape").click();
    h.run_steps(2);
    assert_eq!(h.state().ui.presets_ui.shape(), "Menu Shape");
    crate::vector_ui::finish_shape(h.state_mut(), Tool::CustomShape, [4.0, 4.0], [24.0, 24.0], Modifiers::NONE);
    let doc = h.state().session.active().unwrap();
    assert_eq!(doc.doc.layer(doc.active_layer.unwrap()).unwrap().name, "Menu Shape 1");
}

#[test]
fn custom_shape_picker_selects_the_shape_for_the_next_drag() {
    let mut app = app();
    app.ui.tool = Tool::CustomShape;
    let mut h = harness(app);
    let center = h.state().last_canvas_rect.center();
    let revision = h.state().session.active().unwrap().revision;
    right_click(&mut h, center, Modifiers::NONE);
    assert!(h.state().ui.canvas_tool_menu.as_ref().is_some_and(is_shape_picker));
    h.get_by_label("Star").click();
    h.run_steps(2);
    assert!(h.state().ui.canvas_tool_menu.is_none());
    assert_eq!(h.state().ui.presets_ui.shape(), "Star");
    assert_eq!(h.state().session.active().unwrap().revision, revision);
    crate::vector_ui::finish_shape(h.state_mut(), Tool::CustomShape, [4.0, 4.0], [24.0, 24.0], Modifiers::NONE);
    let doc = h.state().session.active().unwrap();
    assert_eq!(doc.doc.layer(doc.active_layer.unwrap()).unwrap().name, "Star 1");

    h.state_mut().ui.tool_options.shape_mode = "path".into();
    right_click(&mut h, center, Modifiers::SHIFT);
    assert!(h.state().ui.canvas_tool_menu.as_ref().is_some_and(is_shape_picker));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().ui.canvas_tool_menu.is_none());
    right_click(&mut h, center, Modifiers::COMMAND);
    assert!(h.state().ui.canvas_tool_menu.as_ref().is_none_or(|menu| !is_shape_picker(menu)));
}

#[test]
fn shape_picker_at_the_edge_fits_and_dismisses_from_outside() {
    let mut app = app();
    app.ui.tool = Tool::CustomShape;
    let mut h = harness(app);
    let ctx = h.ctx.clone();
    let screen = ctx.content_rect();
    let edge = screen.right_bottom();
    assert!(open(h.state_mut(), &ctx, Tool::CustomShape, [edge.x - 1.0, edge.y - 1.0]));
    h.run_steps(3);
    let rect = menu_rect_if_open(h.state(), &ctx).unwrap();
    assert!(screen.contains_rect(rect));
    let outside = Pos2::new(rect.left() - 20.0, rect.center().y);
    let revision = h.state().session.active().unwrap().revision;
    h.event(egui::Event::PointerMoved(outside));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    assert!(h.state().ui.canvas_tool_menu.is_none());
    assert_eq!(h.state().session.active().unwrap().revision, revision);
}
