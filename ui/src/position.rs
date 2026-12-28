//! Position widgets: a top-down pad (azimuth + distance) and an elevation strip.
//!
//! Conventions follow SOFA: azimuth 0° is in front, positive azimuth is to the listener's LEFT,
//! elevation is positive upwards. The readout prints "30° L" / "30° R" so the sign convention is
//! never exposed to the user.
//!
//! Interaction (no typed entry anywhere):
//! - drag: azimuth (and distance when enabled and not locked) follow the pointer;
//! - drag the L or R marker of a stereo source: the angle between them;
//! - click: place;
//! - shift + drag: fine (1/10 speed, relative to the current value, no jump);
//! - alt/option + drag: snap to 15° (angles) and 0.25 m, or 1 m further away (distance);
//! - double-click or cmd/ctrl-click: reset to the parameter defaults;
//! - wheel while hovering: nudge; shift makes the nudge fine;
//! - arrow keys while hovering: 1° nudges (works standalone; hosts often eat key events).
//!
//! Every value change goes through [`PositionHost`], so the plugin adapter can emit
//! begin/end automation gestures exactly where a drag starts and stops.

use std::f32::consts::{PI, TAU};

use egui::{pos2, vec2, Align2, CornerRadius, CursorIcon, Id, Key, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};

use crate::tokens::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PosParam {
    Azimuth,
    Elevation,
    Distance,
    /// The angle between the two channels of a stereo source.
    Width,
}

/// The widget's only link to the outside world. In the plugin this wraps `ParamSetter`;
/// in the standalone example it is a struct of floats plus a gesture log.
pub trait PositionHost {
    /// Degrees, −180…180, positive = left.
    fn azimuth(&self) -> f32;
    /// Degrees, −90…90, positive = up.
    fn elevation(&self) -> f32;
    /// Metres.
    fn distance(&self) -> f32;
    /// Degrees between the left and the right channel, which sit half of it to either side of the azimuth.
    /// `None` for a single source.
    fn width(&self) -> Option<f32> {
        None
    }
    fn set(&mut self, param: PosParam, value: f32);
    /// Called once when a drag starts on `param` (host: `begin_set_parameter`).
    fn begin_gesture(&mut self, param: PosParam);
    /// Called once when that drag ends (host: `end_set_parameter`).
    fn end_gesture(&mut self, param: PosParam);
    fn default_value(&self, param: PosParam) -> f32 {
        match param {
            PosParam::Azimuth | PosParam::Elevation => 0.0,
            PosParam::Distance => 1.0,
            PosParam::Width => 60.0,
        }
    }
    /// (min, max) distance in metres; the pad's outer ring is `max`.
    fn distance_range(&self) -> (f32, f32) {
        (0.2, 3.0)
    }
    /// Where a distance lies between the head (0) and the pad's outer ring (1). Has to rise steadily.
    fn distance_to_fraction(&self, metres: f32) -> f32 {
        let (min, max) = self.distance_range();
        (metres - min) / (max - min)
    }
    /// The way back from [`Self::distance_to_fraction`].
    fn fraction_to_distance(&self, fraction: f32) -> f32 {
        let (min, max) = self.distance_range();
        min + fraction * (max - min)
    }
}

pub const SNAP_DEG: f32 = 15.0;
pub const SNAP_DIST: f32 = 0.25;
/// Distances from here on snap to whole metres.
const FAR: f32 = 3.0;
/// Angle between the channels at most.
const MAX_WIDTH: f32 = 180.0;
/// Candidates for the pad's distance rings, in metres.
const RINGS: [f32; 8] = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
pub const FINE_SCALE: f32 = 0.1;
pub const WHEEL_DEG_PER_POINT: f32 = 0.05;
/// Where the single ring sits when distance is not a parameter.
const RING_FRACTION: f32 = 0.72;

/// Wrap to (−180, 180]; 180 is canonical for "behind".
pub fn wrap_deg(a: f32) -> f32 {
    let w = (a + 180.0).rem_euclid(360.0) - 180.0;
    if w <= -180.0 {
        w + 360.0
    } else {
        w
    }
}

pub fn snap(v: f32, step: f32) -> f32 {
    (v / step).round() * step
}

/// SOFA azimuth to a unit vector in screen space (x right, y down); front is up.
pub fn az_to_dir(az_deg: f32) -> Vec2 {
    let a = az_deg.to_radians();
    vec2(-a.sin(), -a.cos())
}

/// Screen offset from the head centre to SOFA azimuth.
pub fn dir_to_az(d: Vec2) -> f32 {
    if d == Vec2::ZERO {
        0.0
    } else {
        (-d.x).atan2(-d.y).to_degrees()
    }
}

pub fn format_azimuth(az: f32) -> String {
    let a = wrap_deg(az);
    if a.abs() < 0.05 {
        "0° F".to_string()
    } else if (a.abs() - 180.0).abs() < 0.05 {
        "180° B".to_string()
    } else {
        format!("{:.0}° {}", a.abs(), if a > 0.0 { "L" } else { "R" })
    }
}

pub fn format_elevation(el: f32) -> String {
    if el.abs() < 0.05 {
        "0°".to_string()
    } else {
        format!("{}{:.0}°", if el > 0.0 { "+" } else { "−" }, el.abs())
    }
}

pub fn format_distance(d: f32) -> String {
    format!("{d:.2} m")
}

/// A position in words: "30° left · 10° up · 1.50 m". Ear height goes without saying.
pub fn describe(azimuth: f32, elevation: f32, distance: Option<f32>) -> String {
    let a = wrap_deg(azimuth);
    let mut parts = vec![if a.abs() < 0.5 {
        "Front".to_owned()
    } else if a.abs() > 179.5 {
        "Behind".to_owned()
    } else {
        format!("{:.0}° {}", a.abs(), if a > 0.0 { "left" } else { "right" })
    }];
    if elevation.abs() >= 0.5 {
        parts.push(format!("{:.0}° {}", elevation.abs(), if elevation > 0.0 { "up" } else { "down" }));
    }
    parts.extend(distance.map(format_distance));
    parts.join(" · ")
}

fn snap_distance(d: f32) -> f32 {
    snap(d, if d < FAR { SNAP_DIST } else { 1.0 })
}

/// A source drawn for context (another object, or the same source on another track).
#[derive(Clone, Debug)]
pub struct SourceView {
    pub label: String,
    pub azimuth: f32,
    pub elevation: f32,
    pub distance: f32,
    /// 0…1 linear level for the meter arc.
    pub level: f32,
    pub clipping: bool,
    pub color_index: usize,
}

/// The room around the listener, drawn in the same scale as the sources.
#[derive(Clone, Debug, Default)]
pub struct RoomView {
    /// Metres from the listener to the walls in front, on the left, behind and on the right.
    pub walls: [f32; 4],
    pub echoes: Vec<EchoView>,
}

/// A reflection, drawn where it seems to come from.
#[derive(Clone, Copy, Debug)]
pub struct EchoView {
    pub azimuth: f32,
    pub distance: f32,
    /// 0…1: how strong it is next to the direct sound.
    pub strength: f32,
    /// 0…1: how loud the sound is that arrives from there right now.
    pub level: f32,
    pub color_index: usize,
}

/// What a drag on the pad has hold of.
#[derive(Clone, Copy, Default, PartialEq)]
enum Grab {
    #[default]
    Source,
    /// The left (+1) or right (-1) marker of a stereo source.
    Channel(f32),
}

/// Everything there is to see on the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PadPart {
    /// The dot in the middle of the source.
    Source,
    /// The marker of the left channel.
    Left,
    Right,
    /// The arc between the two.
    Spread,
    Head,
    /// One of the reflections.
    Echo,
    Walls,
    /// The line of text below the disc.
    Readout,
    /// All the rest: a place for the source.
    Floor,
}

#[derive(Clone, Copy, Default)]
struct DragState {
    grab: Grab,
    last_angle: f32,
    last_fraction: f32,
    az: f32,
    fraction: f32,
    width: f32,
    /// The distance was not locked when the drag began. What was begun has to be finished.
    distance: bool,
}

#[derive(Clone, Copy, Default)]
struct StripDrag {
    last_y: f32,
    el: f32,
}

pub struct PadResponse {
    pub response: Response,
    /// A parameter was changed this frame.
    pub changed: bool,
    /// The user clicked one of the `others`; the caller decides what selection means.
    pub selected_other: Option<usize>,
    /// What the pointer is on, and a response that covers just that, to explain it.
    pub pointed: Option<(PadPart, Response)>,
}

/// Top-down view: azimuth is the angle around the head, distance the radius.
pub struct PositionPad<'a> {
    id: Id,
    host: &'a mut dyn PositionHost,
    others: &'a [SourceView],
    room: Option<&'a RoomView>,
    label: &'a str,
    level: f32,
    channel_levels: [f32; 2],
    clipping: bool,
    head_yaw: Option<f32>,
    distance_enabled: bool,
    distance_locked: bool,
    select_others: bool,
    color_index: usize,
    size: Option<f32>,
}

/// Screen geometry of the pad.
#[derive(Clone, Copy)]
struct Disc {
    center: Pos2,
    /// Of the outer ring.
    radius: f32,
    /// Where a source at the smallest distance is drawn, clear of the head.
    inner: f32,
}

impl Disc {
    fn radius_at(&self, fraction: f32) -> f32 {
        self.inner + (self.radius - self.inner) * fraction.clamp(0.0, 1.0)
    }

    fn fraction_at(&self, radius: f32) -> f32 {
        ((radius - self.inner) / (self.radius - self.inner)).clamp(0.0, 1.0)
    }
}

impl<'a> PositionPad<'a> {
    pub fn new(id: impl std::hash::Hash + std::fmt::Debug, host: &'a mut dyn PositionHost) -> Self {
        Self {
            id: Id::new(id),
            host,
            others: &[],
            room: None,
            label: "1",
            level: 0.0,
            channel_levels: [0.0; 2],
            clipping: false,
            head_yaw: None,
            distance_enabled: false,
            distance_locked: false,
            select_others: true,
            color_index: 0,
            size: None,
        }
    }

    /// Other sources to draw as ghosts (selectable by click unless [`Self::select_others`] is off).
    pub fn others(mut self, others: &'a [SourceView]) -> Self {
        self.others = others;
        self
    }

    /// Walls and reflections to draw behind the sources. Needs [`Self::distance_enabled`].
    pub fn room(mut self, room: Option<&'a RoomView>) -> Self {
        self.room = room;
        self
    }

    /// Short label drawn inside the active dot ("1", "L", "R"…).
    pub fn label(mut self, label: &'a str) -> Self {
        self.label = label;
        self
    }

    /// Meter arc around the active dot, 0…1.
    pub fn level(mut self, level: f32) -> Self {
        self.level = level;
        self
    }

    /// Meter arcs around the L and R markers, 0…1.
    pub fn channel_levels(mut self, levels: [f32; 2]) -> Self {
        self.channel_levels = levels;
        self
    }

    pub fn clipping(mut self, clipping: bool) -> Self {
        self.clipping = clipping;
        self
    }

    /// Listener yaw in degrees (positive = turned left) when the head is turned.
    pub fn head_yaw(mut self, yaw: Option<f32>) -> Self {
        self.head_yaw = yaw;
        self
    }

    /// When false the dot is constrained to one ring and the radius is not a parameter.
    pub fn distance_enabled(mut self, enabled: bool) -> Self {
        self.distance_enabled = enabled;
        self
    }

    /// When true the source stays on its ring: the pad shows the distance but changes only the direction.
    pub fn distance_locked(mut self, locked: bool) -> Self {
        self.distance_locked = locked;
        self
    }

    /// When false, ghosts are display-only: clicking one places the active source there instead of
    /// reporting `selected_other`. Use this for markers derived from the active source itself.
    pub fn select_others(mut self, selectable: bool) -> Self {
        self.select_others = selectable;
        self
    }

    pub fn color_index(mut self, index: usize) -> Self {
        self.color_index = index;
        self
    }

    /// Side length in points; defaults to the largest square that fits.
    pub fn size(mut self, side: f32) -> Self {
        self.size = Some(side);
        self
    }

    /// Centre and radius of the disc for a pad of this size whose top left corner is at `min`.
    pub fn disc(tokens: &Tokens, min: Pos2, side: f32) -> (Pos2, f32) {
        (min + Vec2::splat(0.5 * side), (0.5 * side - tokens.space(2.25)).max(1.0))
    }

    pub fn show(mut self, ui: &mut Ui) -> PadResponse {
        let tokens = Tokens::get(ui.ctx());
        let side = self
            .size
            .unwrap_or_else(|| {
                let a = ui.available_size();
                a.x.min(a.y)
            })
            .max(tokens.space(12.0));
        // The disc is square; a readout row sits underneath it so text never collides with the
        // label at the back at small sizes.
        let readout_h = ElevationStrip::pad_readout_height(&tokens);
        let (full_rect, response) = ui.allocate_exact_size(vec2(side, side + readout_h), Sense::click_and_drag());
        let (center, radius) = Self::disc(&tokens, full_rect.min, side);
        let disc = Disc { center, radius, inner: tokens.space(3.6).min(0.5 * radius) };

        let (changed, selected_other) = self.interact(ui, &response, &tokens, disc);
        self.paint(ui, &response, &tokens, disc, full_rect);

        let dragging = response.dragged();
        let response = response.on_hover_cursor(if dragging { CursorIcon::Grabbing } else { CursorIcon::Grab });
        let pointed = response.hover_pos().filter(|_| !dragging).map(|at| {
            let (part, around) = self.part_at(&tokens, disc, full_rect, at);
            if part == PadPart::Floor {
                return (part, response.clone());
            }
            let own = ui.interact(around, self.id.with(part), Sense::hover());
            if !own.hovered() {
                // egui learns what is under the pointer from the picture before.
                ui.ctx().request_repaint();
            }
            (part, own)
        });
        PadResponse { response, changed, selected_other, pointed }
    }

    /// What is at `pos` and the space it takes. L, R and the dot win exactly where a drag would take hold of them.
    fn part_at(&self, tokens: &Tokens, disc: Disc, full_rect: Rect, pos: Pos2) -> (PadPart, Rect) {
        let c = disc.center;
        let circle = |part: PadPart, at: Pos2, r: f32| (at.distance(pos) <= r).then(|| (part, Rect::from_center_size(at, Vec2::splat(2.0 * r))));
        let here = |part: PadPart, near: bool| near.then(|| (part, Rect::from_center_size(pos, Vec2::splat(tokens.space(1.5)))));
        let source = self.place(disc, self.host.azimuth(), self.host.distance());
        let channel = |[left, right]: [Pos2; 2]| match self.grab_at(tokens, disc, pos) {
            Grab::Channel(side) if side > 0.0 => circle(PadPart::Left, left, tokens.space(1.6)),
            Grab::Channel(_) => circle(PadPart::Right, right, tokens.space(1.6)),
            Grab::Source => None,
        };
        let on_arc = |width: f32| {
            let away = wrap_deg(dir_to_az(pos - c) - self.host.azimuth()).abs();
            away <= 0.5 * width && (c.distance(pos) - c.distance(source)).abs() < tokens.space(0.6)
        };
        let echo = |room: &RoomView| {
            let at = room.echoes.iter().map(|e| self.place(disc, e.azimuth, e.distance));
            at.min_by(|a, b| a.distance(pos).total_cmp(&b.distance(pos))).and_then(|at| circle(PadPart::Echo, at, tokens.space(0.75)))
        };
        let on_wall = |room: &RoomView| {
            let line = self.wall_line(disc, room.walls);
            let ends = line.iter().zip(line.iter().cycle().skip(1));
            here(PadPart::Walls, ends.map(|(a, b)| distance_to_segment(pos, *a, *b)).fold(f32::INFINITY, f32::min) < tokens.space(0.6))
        };
        let readout = full_rect.with_min_y(full_rect.bottom() - ElevationStrip::pad_readout_height(tokens));
        let room = self.room.filter(|_| self.distance_enabled);
        self.channels(disc)
            .and_then(channel)
            .or_else(|| circle(PadPart::Source, source, tokens.space(2.0)))
            .or_else(|| circle(PadPart::Head, c, tokens.space(2.2)))
            .or_else(|| room.and_then(echo))
            .or_else(|| self.host.width().and_then(|width| here(PadPart::Spread, on_arc(width))))
            .or_else(|| room.and_then(on_wall))
            .or_else(|| readout.contains(pos).then_some((PadPart::Readout, readout)))
            .unwrap_or((PadPart::Floor, full_rect))
    }

    fn place(&self, disc: Disc, azimuth: f32, distance: f32) -> Pos2 {
        let r = if self.distance_enabled {
            disc.radius_at(self.host.distance_to_fraction(distance))
        } else {
            disc.radius * RING_FRACTION
        };
        disc.center + az_to_dir(azimuth) * r
    }

    /// Left and right marker of a stereo source.
    fn channels(&self, disc: Disc) -> Option<[Pos2; 2]> {
        let half = 0.5 * self.host.width()?;
        let (az, dist) = (self.host.azimuth(), self.host.distance());
        Some([1.0, -1.0].map(|side| self.place(disc, az + side * half, dist)))
    }

    /// The marker under the pointer. The centre dot wins where they overlap.
    fn grab_at(&self, tokens: &Tokens, disc: Disc, pos: Pos2) -> Grab {
        let main = (self.place(disc, self.host.azimuth(), self.host.distance()) - pos).length();
        let channels = self.channels(disc).map(|c| c.map(|p| (p - pos).length()));
        match channels {
            Some([l, r]) if l.min(r) < tokens.space(1.6) && l.min(r) < main => Grab::Channel(if l < r { 1.0 } else { -1.0 }),
            _ => Grab::Source,
        }
    }

    fn set_once(&mut self, param: PosParam, value: f32) {
        self.host.begin_gesture(param);
        self.host.set(param, value);
        self.host.end_gesture(param);
    }

    /// What there is to change with a hold on `grab`.
    fn params(grab: Grab, distance: bool) -> &'static [PosParam] {
        match grab {
            Grab::Channel(_) => &[PosParam::Width],
            Grab::Source if distance => &[PosParam::Azimuth, PosParam::Distance],
            Grab::Source => &[PosParam::Azimuth],
        }
    }

    fn gesture(&mut self, state: &DragState, start: bool) {
        for p in Self::params(state.grab, state.distance) {
            if start {
                self.host.begin_gesture(*p);
            } else {
                self.host.end_gesture(*p);
            }
        }
    }

    fn interact(&mut self, ui: &Ui, response: &Response, tokens: &Tokens, disc: Disc) -> (bool, Option<usize>) {
        let id = self.id;
        let mods = ui.input(|i| i.modifiers);
        let (fine, snapping) = (mods.shift, mods.alt);
        let (dmin, dmax) = self.host.distance_range();
        let distance = self.distance_enabled && !self.distance_locked;
        let mut changed = false;
        let mut selected_other = None;
        let polar = |pos: Pos2| (dir_to_az(pos - disc.center), disc.fraction_at((pos - disc.center).length()));
        let grab = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos());
        let grab = grab.map_or(Grab::Source, |pos| self.grab_at(tokens, disc, pos));

        if response.double_clicked() || (response.clicked() && mods.command) {
            for p in Self::params(grab, distance) {
                self.set_once(*p, self.host.default_value(*p));
            }
            changed = true;
        } else if response.clicked() && grab == Grab::Source {
            if let Some(pos) = response.interact_pointer_pos() {
                let other = self.others.iter().position(|o| (self.place(disc, o.azimuth, o.distance) - pos).length() <= tokens.space(1.5));
                if other.is_some() && self.select_others {
                    selected_other = other;
                } else {
                    let (mut az, fraction) = polar(pos);
                    let mut d = self.host.fraction_to_distance(fraction);
                    if snapping {
                        az = wrap_deg(snap(az, SNAP_DEG));
                        d = snap_distance(d);
                    }
                    self.set_once(PosParam::Azimuth, az);
                    if distance {
                        self.set_once(PosParam::Distance, d.clamp(dmin, dmax));
                    }
                    changed = true;
                }
            }
        }

        if response.drag_started() {
            let (last_angle, last_fraction) = polar(response.interact_pointer_pos().unwrap_or(disc.center));
            let state = DragState {
                grab,
                last_angle,
                last_fraction,
                az: self.host.azimuth(),
                fraction: self.host.distance_to_fraction(self.host.distance()),
                width: self.host.width().unwrap_or(0.0),
                distance,
            };
            self.gesture(&state, true);
            ui.data_mut(|d| d.insert_temp(id, state));
        }
        let state = ui.data(|d| d.get_temp::<DragState>(id)).unwrap_or_default();
        if let (true, Some(pos)) = (response.dragged(), response.interact_pointer_pos()) {
            let (angle, fraction) = polar(pos);
            let turned = wrap_deg(angle - state.last_angle);
            let mut next = DragState { last_angle: angle, last_fraction: fraction, ..state };
            match state.grab {
                Grab::Channel(side) => {
                    next.width = if fine {
                        state.width + FINE_SCALE * 2.0 * side * turned
                    } else {
                        let away = side * wrap_deg(angle - self.host.azimuth());
                        // Past the far end of the range rather than on the wrong side of the centre.
                        if away < -90.0 { MAX_WIDTH } else { 2.0 * away }
                    }
                    .clamp(0.0, MAX_WIDTH);
                    let width = if snapping { snap(next.width, SNAP_DEG) } else { next.width };
                    if Some(width) != self.host.width() {
                        self.host.set(PosParam::Width, width);
                        changed = true;
                    }
                }
                Grab::Source => {
                    if fine {
                        next.az = wrap_deg(state.az + FINE_SCALE * turned);
                        next.fraction = (state.fraction + FINE_SCALE * (fraction - state.last_fraction)).clamp(0.0, 1.0);
                    } else {
                        (next.az, next.fraction) = (angle, fraction);
                    }
                    let (mut az, mut dist) = (next.az, self.host.fraction_to_distance(next.fraction));
                    if snapping {
                        (az, dist) = (wrap_deg(snap(az, SNAP_DEG)), snap_distance(dist));
                    }
                    if az != self.host.azimuth() {
                        self.host.set(PosParam::Azimuth, az);
                        changed = true;
                    }
                    let dist = dist.clamp(dmin, dmax);
                    if state.distance && dist != self.host.distance() {
                        self.host.set(PosParam::Distance, dist);
                        changed = true;
                    }
                }
            }
            ui.data_mut(|d| d.insert_temp(id, next));
        }
        if response.drag_stopped() {
            self.gesture(&state, false);
        }

        if response.hovered() && !response.dragged() {
            let dy = wheel(ui);
            let (left, right) = ui.input(|i| (i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight)));
            let step = if fine { FINE_SCALE } else { 1.0 };
            let delta = step * (dy * WHEEL_DEG_PER_POINT + left as i32 as f32 - right as i32 as f32);
            if delta != 0.0 {
                self.set_once(PosParam::Azimuth, wrap_deg(self.host.azimuth() + delta));
                changed = true;
            }
        }
        (changed, selected_other)
    }

    fn paint(&self, ui: &Ui, response: &Response, tokens: &Tokens, disc: Disc, full_rect: Rect) {
        let p = tokens.palette;
        let st = tokens.strokes;
        let ts = tokens.type_scale;
        let (c, radius) = (disc.center, disc.radius);
        let painter = ui.painter().with_clip_rect(full_rect);
        painter.circle(c, radius, p.surface, Stroke::new(st.thin, p.surface_alt));

        let room = self.room.filter(|_| self.distance_enabled);
        if let Some(room) = room {
            painter.add(Shape::convex_polygon(self.wall_line(disc, room.walls), p.bg.gamma_multiply(0.6), Stroke::new(st.thin, p.ink_muted.gamma_multiply(0.55))));
        }

        if self.distance_enabled {
            // From the outside in, leaving out rings that would crowd the label of the last one.
            let (dmin, dmax) = self.host.distance_range();
            let mut last = radius + tokens.space(3.5);
            for d in [dmax].into_iter().chain(RINGS.into_iter().rev().filter(|d| *d > dmin && *d < dmax)) {
                let r = disc.radius_at(self.host.distance_to_fraction(d));
                if last - r < tokens.space(3.25) {
                    continue;
                }
                last = r;
                if d < dmax {
                    painter.circle_stroke(c, r, Stroke::new(st.hairline, p.surface_alt));
                }
                let at = c + az_to_dir(-135.0) * r;
                painter.text(at + vec2(3.0, 1.0), Align2::LEFT_TOP, format!("{d} m"), tokens.font(ts.caption * 0.9), p.ink_muted);
            }
        } else {
            painter.circle_stroke(c, radius * RING_FRACTION, Stroke::new(st.thin, p.surface_alt));
        }

        for (az, text, align) in [(0.0, "Front", Align2::CENTER_BOTTOM), (90.0, "L", Align2::RIGHT_CENTER), (-90.0, "R", Align2::LEFT_CENTER), (180.0, "Back", Align2::CENTER_TOP)] {
            let dir = az_to_dir(az);
            painter.line_segment([c + dir * (radius - tokens.space(0.75)), c + dir * radius], Stroke::new(st.thin, p.ink_muted));
            painter.text(c + dir * (radius + 4.0), align, text, tokens.font(ts.caption * 0.9), p.ink_muted);
        }

        for echo in room.iter().flat_map(|r| &r.echoes) {
            let colour = tokens.source_color(echo.color_index);
            let r = 1.5 + 2.5 * echo.strength;
            let lit = echo.strength * echo.level;
            painter.circle(self.place(disc, echo.azimuth, echo.distance), r, colour.gamma_multiply(0.75 * lit), Stroke::new(st.hairline, colour.gamma_multiply(0.15 + 0.35 * echo.strength + 0.4 * lit)));
        }

        for o in self.others {
            let pos = self.place(disc, o.azimuth, o.distance);
            let col = tokens.source_color(o.color_index);
            let r = tokens.space(1.1);
            painter.line_segment([c, pos], Stroke::new(st.hairline, col.gamma_multiply(0.35)));
            level_arc(&painter, pos, r + tokens.space(0.4), o.level, Stroke::new(st.thin, col.gamma_multiply(0.8)));
            painter.circle(pos, r, col.gamma_multiply(0.55), Stroke::new(st.thin, if o.clipping { p.danger } else { p.bg }));
            painter.text(pos, Align2::CENTER_CENTER, &o.label, tokens.font(ts.caption * 0.9), p.bg);
        }

        let (az, el, dist) = (self.host.azimuth(), self.host.elevation(), self.host.distance());
        let pos = self.place(disc, az, dist);
        let col = tokens.source_color(self.color_index);
        let hover = response.hover_pos().filter(|_| !response.dragged()).map(|at| self.grab_at(tokens, disc, at));
        let held = response.dragged().then(|| ui.data(|d| d.get_temp::<DragState>(self.id)).unwrap_or_default().grab);
        let touched = held.or(hover);

        painter.line_segment([c, pos], Stroke::new(st.thin, p.accent_soft));
        if self.distance_enabled && self.distance_locked {
            // The rail it runs on.
            painter.circle_stroke(c, (pos - c).length(), Stroke::new(st.thin, p.accent_soft));
        }
        if let (Some(channels), Some(width)) = (self.channels(disc), self.host.width()) {
            // The spread between the channels, at the distance of the source.
            let r = (pos - c).length();
            let steps = (width / 4.0).ceil().max(1.0) as usize;
            let arc: Vec<Pos2> = (0..=steps).map(|n| c + az_to_dir(az + width * (n as f32 / steps as f32 - 0.5)) * r).collect();
            painter.add(Shape::line(arc, Stroke::new(st.regular, p.accent_soft)));
            for (n, (at, label)) in channels.into_iter().zip(["L", "R"]).enumerate() {
                let col = tokens.source_color(n + 1);
                let r = tokens.space(1.15);
                level_arc(&painter, at, r + tokens.space(0.45), self.channel_levels[n], Stroke::new(st.regular, col));
                if touched == Some(Grab::Channel(if n == 0 { 1.0 } else { -1.0 })) {
                    painter.circle_stroke(at, r + tokens.space(1.0), Stroke::new(st.thin, col.gamma_multiply(0.5)));
                }
                painter.circle(at, r, col, Stroke::new(st.thin, p.bg));
                painter.text(at, Align2::CENTER_CENTER, label, tokens.font(ts.caption), p.bg);
            }
        }

        head(&painter, tokens, c, self.head_yaw);

        let r_dot = tokens.space(1.4);
        if el.abs() > 0.5 {
            let len = tokens.space(2.5) * (el.abs() / 90.0);
            let dir = if el > 0.0 { vec2(0.0, -1.0) } else { vec2(0.0, 1.0) };
            let tip = pos + dir * (r_dot + len);
            painter.line_segment([pos + dir * r_dot, tip], Stroke::new(st.regular, col));
            painter.circle_filled(tip, st.regular, col);
        }
        level_arc(&painter, pos, r_dot + tokens.space(0.6), self.level, Stroke::new(st.bold, col));
        if touched == Some(Grab::Source) {
            painter.circle_stroke(pos, r_dot + tokens.space(1.3), Stroke::new(st.thin, p.accent_soft));
        }
        painter.circle(pos, r_dot, col, Stroke::new(if self.clipping { st.bold } else { st.thin }, if self.clipping { p.danger } else { p.bg }));
        painter.text(pos, Align2::CENTER_CENTER, self.label, tokens.font(ts.caption), p.bg);

        let mut readout = describe(az, el, self.distance_enabled.then_some(dist));
        if let Some(width) = self.host.width() {
            readout = format!("{readout} · {width:.0}° wide");
        }
        painter.text(full_rect.left_bottom() - vec2(0.0, 1.0), Align2::LEFT_BOTTOM, readout, tokens.font(ts.label), p.ink);
    }

    /// The walls in the pad's scale. Straight walls bend, because distances are compressed towards the rim.
    fn wall_line(&self, disc: Disc, [front, left, back, right]: [f32; 4]) -> Vec<Pos2> {
        const STEPS: usize = 24;
        let corners = [[front, left], [-back, left], [-back, -right], [front, -right]];
        (0..4 * STEPS)
            .map(|n| {
                let (a, b, t) = (corners[n / STEPS], corners[(n / STEPS + 1) % 4], (n % STEPS) as f32 / STEPS as f32);
                [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
            })
            .map(|[x, y]| self.place(disc, y.atan2(x).to_degrees(), x.hypot(y)))
            .collect()
    }
}

fn distance_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let along = b - a;
    let t = ((p - a).dot(along) / along.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + t * along)
}

/// Points the wheel has turned. With Shift, which means "fine" here, egui reports it as horizontal scrolling.
pub fn wheel(ui: &Ui) -> f32 {
    ui.input(|i| if i.modifiers.shift { i.smooth_scroll_delta.x + i.smooth_scroll_delta.y } else { i.smooth_scroll_delta.y })
}

/// The listener from above, nose first, turned by the tracked yaw when present.
fn head(painter: &Painter, tokens: &Tokens, c: Pos2, turned: Option<f32>) {
    let (p, st) = (tokens.palette, tokens.strokes);
    let yaw = turned.unwrap_or(0.0);
    let r = tokens.space(1.4);
    let outline = Stroke::new(st.thin, p.ink);
    let at = |az: f32, r: f32| c + az_to_dir(yaw + az) * r;
    painter.add(Shape::convex_polygon(vec![at(20.0, r), at(0.0, r + tokens.space(0.75)), at(-20.0, r)], p.surface_alt, outline));
    for ear in [90.0, -90.0] {
        painter.add(Shape::convex_polygon(vec![at(ear - 16.0, r), at(ear - 12.0, r + 3.0), at(ear + 12.0, r + 3.0), at(ear + 16.0, r)], p.surface_alt, outline));
    }
    painter.circle(c, r, p.surface_alt, outline);
    if turned.is_some() {
        painter.circle_stroke(c, r + tokens.space(0.9), Stroke::new(st.hairline, p.accent_soft));
    }
}

/// Vertical elevation control, −90° at the bottom, +90° at the top.
pub struct ElevationStrip<'a> {
    id: Id,
    host: &'a mut dyn PositionHost,
    others: &'a [SourceView],
    color_index: usize,
    height: Option<f32>,
}

impl<'a> ElevationStrip<'a> {
    pub fn new(id: impl std::hash::Hash + std::fmt::Debug, host: &'a mut dyn PositionHost) -> Self {
        Self { id: Id::new(id), host, others: &[], color_index: 0, height: None }
    }

    pub fn others(mut self, others: &'a [SourceView]) -> Self {
        self.others = others;
        self
    }

    pub fn color_index(mut self, index: usize) -> Self {
        self.color_index = index;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Width the strip will take, so callers can lay out around it.
    pub fn width(tokens: &Tokens) -> f32 {
        tokens.space(6.5)
    }

    /// Height of the readout row [`PositionPad`] adds under its disc, so a strip can be sized to
    /// match the pad's full height.
    pub fn pad_readout_height(tokens: &Tokens) -> f32 {
        tokens.space(2.2)
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let ElevationStrip { id, host, others, color_index, height } = self;
        let tokens = Tokens::get(ui.ctx());
        let p = tokens.palette;
        let st = tokens.strokes;
        let ts = tokens.type_scale;

        let h = height.unwrap_or_else(|| ui.available_size().y).max(tokens.space(10.0));
        let w = Self::width(&tokens);
        let (rect, response) = ui.allocate_exact_size(vec2(w, h), Sense::click_and_drag());
        let margin = tokens.space(1.5);
        let track = Rect::from_center_size(pos2(rect.right() - tokens.space(1.6), rect.center().y), vec2(tokens.space(1.5), h - 2.0 * margin));
        let y_of = move |el: f32| track.center().y - (el / 90.0) * track.height() * 0.5;
        let el_of = move |y: f32| ((track.center().y - y) / (track.height() * 0.5) * 90.0).clamp(-90.0, 90.0);

        let mods = ui.input(|i| i.modifiers);
        let fine = mods.shift;
        let snapping = mods.alt;

        // ---------------------------------------------------------------- interaction
        if response.double_clicked() || (response.clicked() && mods.command) {
            let v = host.default_value(PosParam::Elevation);
            host.begin_gesture(PosParam::Elevation);
            host.set(PosParam::Elevation, v);
            host.end_gesture(PosParam::Elevation);
        } else if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let mut el = el_of(pos.y);
                if snapping {
                    el = snap(el, SNAP_DEG).clamp(-90.0, 90.0);
                }
                host.begin_gesture(PosParam::Elevation);
                host.set(PosParam::Elevation, el);
                host.end_gesture(PosParam::Elevation);
            }
        }
        if response.drag_started() {
            host.begin_gesture(PosParam::Elevation);
            let y = response.interact_pointer_pos().map(|p| p.y).unwrap_or(track.center().y);
            ui.data_mut(|d| d.insert_temp(id, StripDrag { last_y: y, el: host.elevation() }));
        }
        if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let prev = ui.data(|d| d.get_temp::<StripDrag>(id)).unwrap_or(StripDrag { last_y: pos.y, el: host.elevation() });
                let el = if fine { prev.el + FINE_SCALE * (el_of(pos.y) - el_of(prev.last_y)) } else { el_of(pos.y) }.clamp(-90.0, 90.0);
                let el_out = if snapping { snap(el, SNAP_DEG).clamp(-90.0, 90.0) } else { el };
                if el_out != host.elevation() {
                    host.set(PosParam::Elevation, el_out);
                }
                ui.data_mut(|d| d.insert_temp(id, StripDrag { last_y: pos.y, el }));
            }
        }
        if response.drag_stopped() {
            host.end_gesture(PosParam::Elevation);
        }
        if response.hovered() && !response.dragged() {
            let dy = wheel(ui);
            let (up, down) = ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
            let mut delta = 0.0;
            if dy != 0.0 {
                delta -= dy * WHEEL_DEG_PER_POINT * if fine { FINE_SCALE } else { 1.0 };
            }
            if up {
                delta += if fine { 0.1 } else { 1.0 };
            }
            if down {
                delta -= if fine { 0.1 } else { 1.0 };
            }
            if delta != 0.0 {
                let el = (host.elevation() + delta).clamp(-90.0, 90.0);
                host.begin_gesture(PosParam::Elevation);
                host.set(PosParam::Elevation, el);
                host.end_gesture(PosParam::Elevation);
            }
        }

        // ---------------------------------------------------------------- drawing
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(track, CornerRadius::same(tokens.radii.sm), p.surface);
        painter.rect_stroke(track, CornerRadius::same(tokens.radii.sm), Stroke::new(st.hairline, p.surface_alt), StrokeKind::Inside);
        for el in [-90.0, -60.0, -30.0, 0.0, 30.0, 60.0, 90.0f32] {
            let y = y_of(el);
            let len = if el % 90.0 == 0.0 { tokens.space(0.8) } else { tokens.space(0.4) };
            painter.line_segment([pos2(track.left() - len, y), pos2(track.left(), y)], Stroke::new(st.hairline, p.ink_muted));
        }
        for (el, txt) in [(90.0, "+90°"), (0.0, "0°"), (-90.0, "−90°")] {
            painter.text(pos2(track.left() - tokens.space(1.1), y_of(el)), Align2::RIGHT_CENTER, txt, tokens.font(ts.caption * 0.9), p.ink_muted);
        }

        let el = host.elevation();
        let (y0, y1) = (y_of(0.0), y_of(el));
        let fill = Rect::from_min_max(pos2(track.left(), y0.min(y1)), pos2(track.right(), y0.max(y1)));
        painter.rect_filled(fill, CornerRadius::ZERO, p.accent_soft);
        for o in others {
            let y = y_of(o.elevation);
            painter.line_segment([pos2(track.left(), y), pos2(track.right(), y)], Stroke::new(st.thin, tokens.source_color(o.color_index).gamma_multiply(0.6)));
        }
        let m = pos2(track.center().x, y1);
        let col = tokens.source_color(color_index);
        if response.hovered() || response.dragged() {
            painter.circle_stroke(m, tokens.space(1.6), Stroke::new(st.thin, p.accent_soft));
        }
        painter.circle(m, tokens.space(1.0), col, Stroke::new(st.thin, p.bg));

        let dragging = response.dragged();
        response.on_hover_cursor(if dragging { CursorIcon::Grabbing } else { CursorIcon::Grab })
    }
}

fn level_arc(painter: &egui::Painter, center: Pos2, r: f32, level: f32, stroke: Stroke) {
    let level = level.clamp(0.0, 1.0);
    if level <= 0.01 {
        return;
    }
    let n = (level * 48.0).ceil().max(2.0) as usize;
    let pts: Vec<Pos2> = (0..=n)
        .map(|k| {
            let a = -PI / 2.0 + (k as f32 / n as f32) * level * TAU;
            center + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    painter.line(pts, stroke);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_is_canonical() {
        assert_eq!(wrap_deg(190.0), -170.0);
        assert_eq!(wrap_deg(-190.0), 170.0);
        assert_eq!(wrap_deg(180.0), 180.0);
        assert_eq!(wrap_deg(-180.0), 180.0);
        assert_eq!(wrap_deg(0.0), 0.0);
    }

    #[test]
    fn direction_round_trip() {
        for az in [-179.0f32, -90.0, -45.0, 0.0, 30.0, 90.0, 135.0, 180.0] {
            let back = dir_to_az(az_to_dir(az));
            assert!((wrap_deg(back - az)).abs() < 1e-3, "az {az} -> {back}");
        }
        // front is up on screen, left is left on screen
        assert!(az_to_dir(0.0).y < -0.99);
        assert!(az_to_dir(90.0).x < -0.99);
        assert!(az_to_dir(-90.0).x > 0.99);
    }

    #[test]
    fn snapping() {
        assert_eq!(snap(37.0, SNAP_DEG), 30.0);
        assert_eq!(snap(38.0, SNAP_DEG), 45.0);
        assert_eq!(snap(1.1, SNAP_DIST), 1.0);
    }

    #[test]
    fn distances_to_a_line_end_at_its_ends() {
        let far = |x: f32, y: f32| distance_to_segment(pos2(x, y), pos2(0.0, 0.0), pos2(10.0, 0.0));
        assert_eq!([far(5.0, 3.0), far(13.0, 4.0), far(-3.0, -4.0)], [3.0, 5.0, 5.0]);
        assert_eq!(distance_to_segment(pos2(3.0, 4.0), Pos2::ZERO, Pos2::ZERO), 5.0);
    }

    #[test]
    fn readout_hides_sign_convention() {
        assert_eq!(format_azimuth(30.0), "30° L");
        assert_eq!(format_azimuth(-30.0), "30° R");
        assert_eq!(format_azimuth(0.0), "0° F");
        assert_eq!(format_azimuth(180.0), "180° B");
        assert_eq!(format_elevation(10.0), "+10°");
        assert_eq!(format_elevation(-10.0), "−10°");
        assert_eq!(format_distance(1.0), "1.00 m");
    }
}
