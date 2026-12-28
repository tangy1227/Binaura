//! The window's controls that belong to one plugin parameter. Every change reaches the host as begin, set, end.

use egui::{pos2, vec2, Align2, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui};
use nice_plug::prelude::*;
use spatializer_ui::controls::{segmented, switch};
use spatializer_ui::position::{wheel, FINE_SCALE};
use spatializer_ui::Tokens;

use crate::help::{explain, Help};

/// Height of a [`Slider`] in spacing units.
pub const SLIDER_HEIGHT: f32 = 4.0;

pub fn set_once<P: Param>(setter: &ParamSetter, param: &P, value: P::Plain) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

/// Horizontal slider with the same rules as the position widgets: drag, click to place, Shift for fine (relative,
/// no jump), double-click or Ctrl/Cmd-click to reset, wheel to nudge.
pub struct Slider<'a> {
    param: &'a FloatParam,
    label: &'a str,
    help: &'a Help,
    from_default: bool,
}

impl<'a> Slider<'a> {
    pub fn new(param: &'a FloatParam, label: &'a str, help: &'a Help) -> Self {
        Self { param, label, help, from_default: false }
    }

    /// Fill the track from the default value instead of the left end, for controls that go both ways.
    pub fn from_default(mut self) -> Self {
        self.from_default = true;
        self
    }

    /// Returns where the label is.
    pub fn show(self, ui: &mut Ui, setter: &ParamSetter, rect: Rect) -> Rect {
        let Self { param, label, help, from_default } = self;
        let tokens = Tokens::get(ui.ctx());
        let p = tokens.palette;
        let response = ui.interact(rect, ui.id().with(param.name()), Sense::click_and_drag());
        let id = response.id;
        let knob_r = tokens.space(0.8);
        let track_y = rect.bottom() - knob_r - 1.0;
        let track = Rect::from_min_max(
            pos2(rect.left() + knob_r, track_y - tokens.space(0.25)),
            pos2(rect.right() - knob_r, track_y + tokens.space(0.25)),
        );
        let norm_at = |x: f32| ((x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
        let mods = ui.input(|i| i.modifiers);
        let current = param.unmodulated_normalized_value();
        let set_norm = |norm: f32| {
            setter.begin_set_parameter(param);
            setter.set_parameter_normalized(param, norm);
            setter.end_set_parameter(param);
        };

        if response.double_clicked() || (response.clicked() && mods.command) {
            set_once(setter, param, param.default_plain_value());
        } else if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                set_norm(norm_at(pos.x));
            }
        }
        if response.drag_started() {
            setter.begin_set_parameter(param);
            let x = response.interact_pointer_pos().map_or(track.center().x, |pos| pos.x);
            ui.data_mut(|d| d.insert_temp(id, (x, current)));
        }
        if let (true, Some(pos)) = (response.dragged(), response.interact_pointer_pos()) {
            let (last_x, last_norm) = ui.data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or((pos.x, current));
            let norm = if mods.shift {
                (last_norm + FINE_SCALE * (pos.x - last_x) / track.width().max(1.0)).clamp(0.0, 1.0)
            } else {
                norm_at(pos.x)
            };
            if norm != current {
                setter.set_parameter_normalized(param, norm);
            }
            ui.data_mut(|d| d.insert_temp(id, (pos.x, norm)));
        }
        if response.drag_stopped() {
            setter.end_set_parameter(param);
        }
        if response.hovered() && !response.dragged() {
            let dy = wheel(ui);
            if dy != 0.0 {
                set_norm((current + dy * 0.0004 * if mods.shift { FINE_SCALE } else { 1.0 }).clamp(0.0, 1.0));
            }
        }

        let painter = ui.painter().with_clip_rect(rect.expand(tokens.space(0.75)));
        let radius = CornerRadius::same(tokens.radii.sm);
        let enabled = ui.is_enabled();
        let dim = |c: egui::Color32| if enabled { c } else { c.gamma_multiply(0.35) };
        let value = param.unmodulated_normalized_value();
        let x_of = |norm: f32| track.left() + track.width() * norm;
        let (from, to) = (if from_default { x_of(param.default_normalized_value()) } else { track.left() }, x_of(value));
        let font = tokens.font(tokens.type_scale.label);
        let label = painter.text(rect.left_top(), Align2::LEFT_TOP, label, font.clone(), dim(p.ink_muted));
        painter.text(rect.right_top(), Align2::RIGHT_TOP, param.to_string(), font, dim(p.ink));
        painter.rect_filled(track, radius, p.surface_alt);
        painter.rect_filled(Rect::from_min_max(pos2(from.min(to), track.top()), pos2(from.max(to), track.bottom())), radius, dim(p.accent.gamma_multiply(0.55)));
        let knob = pos2(to, track.center().y);
        if response.hovered() || response.dragged() {
            painter.circle_stroke(knob, knob_r + tokens.space(0.4), Stroke::new(tokens.strokes.thin, p.accent_soft));
        }
        painter.circle(knob, knob_r, dim(p.accent), Stroke::new(tokens.strokes.thin, p.surface));
        explain(&response.on_hover_cursor(CursorIcon::ResizeHorizontal), help);
        label
    }
}

/// Buttons for a parameter with a few named values.
pub fn choice<T: Enum + PartialEq + Copy + 'static>(ui: &mut Ui, setter: &ParamSetter, rect: Rect, param: &EnumParam<T>, options: &[(T, &str, Help)]) {
    let labels: Vec<&str> = options.iter().map(|o| o.1).collect();
    let selected = options.iter().position(|o| o.0 == param.value()).unwrap_or(usize::MAX);
    let buttons = segmented(ui, rect, ui.id().with(param.name()), &labels, selected, false);
    for (button, (value, _, help)) in buttons.iter().zip(options) {
        if button.clicked() && *value != param.value() {
            set_once(setter, param, *value);
        }
        explain(button, help);
    }
}

pub fn toggle(ui: &mut Ui, setter: &ParamSetter, rect: Rect, param: &BoolParam, label: &str, help: &Help) {
    let response = switch(ui, rect, ui.id().with(param.name()), label, param.value());
    if response.clicked() {
        set_once(setter, param, !param.value());
    }
    explain(&response, help);
}

/// Rows of the same height below each other.
pub struct Rows {
    next: Rect,
    gap: f32,
}

impl Rows {
    pub fn new(area: Rect, gap: f32) -> Self {
        Self { next: area, gap }
    }

    pub fn row(&mut self, height: f32) -> Rect {
        let row = Rect::from_min_size(self.next.min, vec2(self.next.width(), height));
        self.next.min.y += height + self.gap;
        row
    }

    /// Where the last row ended.
    pub fn end(&self) -> f32 {
        self.next.min.y - self.gap
    }
}

/// `count` equal parts of a row.
pub fn columns(row: Rect, count: usize, gap: f32) -> impl Iterator<Item = Rect> {
    let width = (row.width() - gap * (count - 1) as f32) / count as f32;
    (0..count).map(move |n| Rect::from_min_size(row.min + vec2(n as f32 * (width + gap), 0.0), vec2(width, row.height())))
}
