//! Small controls drawn into a given rectangle. They report what the user wants and leave the change to the caller.

use egui::{pos2, vec2, Align2, CornerRadius, CursorIcon, Id, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};

use crate::tokens::Tokens;

/// A row of buttons of which one is on, `loud` if that is something to notice. Returns the buttons in order.
pub fn segmented(ui: &mut Ui, rect: Rect, id: Id, labels: &[&str], selected: usize, loud: bool) -> Vec<Response> {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let radius = CornerRadius::same(tokens.radii.md);
    let (fill, ink_on) = if loud { (p.accent, p.bg) } else { (p.surface_alt, p.accent) };
    ui.painter().rect(rect, radius, p.bg, Stroke::new(st.hairline, p.surface_alt), StrokeKind::Inside);
    let width = rect.width() / labels.len().max(1) as f32;
    let button = |(n, label): (usize, &&str)| {
        let cell = Rect::from_min_size(rect.min + vec2(n as f32 * width, 0.0), vec2(width, rect.height()));
        let response = ui.interact(cell, id.with(n), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let on = n == selected;
        if on {
            ui.painter().rect_filled(cell.shrink(2.0), CornerRadius::same(tokens.radii.md - 2), fill);
        }
        let ink = if on { ink_on } else if response.hovered() { p.ink } else { p.ink_muted };
        ui.painter().with_clip_rect(cell).text(cell.center(), Align2::CENTER_CENTER, label, tokens.font(tokens.type_scale.label), ink);
        response
    };
    labels.iter().enumerate().map(button).collect()
}

/// A label with a switch on the right.
pub fn switch(ui: &mut Ui, rect: Rect, id: Id, label: &str, on: bool) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let response = ui.interact(rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let slide = ui.ctx().animate_bool_with_time(id, on, 0.1);
    let size = vec2(tokens.space(3.5), tokens.space(2.0));
    let track = Rect::from_min_size(pos2(rect.right() - size.x, rect.center().y - 0.5 * size.y), size);
    let fill = if on { p.accent } else { p.surface_alt };
    let edge = if response.hovered() { p.accent_soft } else { p.surface_alt };
    ui.painter().rect(track, CornerRadius::same((0.5 * size.y) as u8), fill, Stroke::new(st.hairline, edge), StrokeKind::Outside);
    let knob = track.left_center() + Vec2::X * (0.5 * size.y + slide * (size.x - size.y));
    ui.painter().circle_filled(knob, 0.5 * size.y - 2.5, if on { p.bg } else { p.ink });
    let ink = if on || response.hovered() { p.ink } else { p.ink_muted };
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, tokens.font(tokens.type_scale.label), ink);
    response
}

/// A padlock to click on, shut and lit while `locked`.
pub fn lock_button(ui: &mut Ui, rect: Rect, id: Id, locked: bool) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let p = tokens.palette;
    // Takes drags as well, or they would go to the control it sits on.
    let response = ui.interact(rect, id, Sense::click_and_drag()).on_hover_cursor(CursorIcon::PointingHand);
    let colour = if locked { p.accent } else if response.hovered() { p.ink } else { p.ink_muted };
    let body = Rect::from_center_size(rect.center() + vec2(0.0, 2.0), vec2(9.0, 7.0));
    // The shackle: up on the left, over the top and down again on the right, where an open one ends in the air.
    let (r, lift) = (2.75, if locked { 1.5 } else { 3.0 });
    let top = pos2(body.center().x, body.top() - lift);
    let over = (0..=8).map(|n| top - r * Vec2::angled(std::f32::consts::PI * n as f32 / 8.0));
    let mut shackle = vec![pos2(top.x - r, body.top())];
    shackle.extend(over);
    if locked {
        shackle.push(pos2(top.x + r, body.top()));
    }
    ui.painter().add(Shape::line(shackle, Stroke::new(tokens.strokes.thin, colour)));
    ui.painter().rect_filled(body, CornerRadius::same(2), colour);
    response
}

/// A button that opens something below it: muted name, value, arrow. Takes the width it needs, ending at `right`.
pub fn drop_button(ui: &mut Ui, right: Pos2, height: f32, id: Id, name: &str, value: &str) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let font = tokens.font(tokens.type_scale.label);
    let text = |s: &str, colour| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), colour);
    let (name, value) = (text(name, p.ink_muted), text(value, p.ink));
    let (pad, gap, arrow) = (tokens.space(1.25), tokens.space(0.75), tokens.space(1.0));
    let width = 2.0 * pad + name.size().x + gap + value.size().x + gap + arrow;
    let rect = Rect::from_min_max(pos2(right.x - width, right.y), pos2(right.x, right.y + height));
    let response = ui.interact(rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let edge = if response.hovered() { p.accent_soft } else { p.surface_alt };
    ui.painter().rect(rect, CornerRadius::same(tokens.radii.md), p.surface, Stroke::new(st.hairline, edge), StrokeKind::Inside);
    let y = |h: f32| rect.center().y - 0.5 * h;
    let x = rect.left() + pad;
    let after = x + name.size().x + gap;
    ui.painter().galley(pos2(x, y(name.size().y)), name, p.ink_muted);
    ui.painter().galley(pos2(after, y(value.size().y)), value, p.ink);
    let tip = pos2(rect.right() - pad - 0.5 * arrow, rect.center().y + 2.0);
    ui.painter().add(Shape::line(vec![tip + vec2(-3.5, -3.5), tip, tip + vec2(3.5, -3.5)], Stroke::new(st.thin, p.ink_muted)));
    response
}
