//! What a stereo signal looks like: a scope with three views, the correlation of the two channels over time and a
//! level meter for each. [`StereoImage`] does the measuring and knows nothing about drawing; the widgets read it.

use std::collections::VecDeque;

use egui::{pos2, vec2, Align2, Color32, CornerRadius, Mesh, Pos2, Rangef, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

use crate::tokens::Tokens;

/// Seconds a dot stays visible.
const DOT_LIFE: f32 = 0.5;
/// Dots per second of sound. Of a faster signal only every second, third, ... sample is shown.
const DOT_RATE: f32 = 12_000.0;
/// Directions of the level view, 2° apart from -90° to 90°.
const RAYS: usize = 91;
/// Samples are sorted into rays in blocks of this many seconds, which then fade with `RAY_TIME`.
const RAY_BLOCK: f32 = 0.004;
const RAY_TIME: f32 = 0.15;
const CORRELATION_TIME: f32 = 0.3;
/// Below this mean power (-70 dBFS) there is nothing to correlate. Judged over a shorter time, so that the last
/// value does not linger when the sound stops.
const SILENCE: f32 = 1e-7;
const SILENCE_TIME: f32 = 0.03;
/// The first few samples after silence are always alike or opposite, which says nothing about the sound.
const WARM_UP: f32 = 0.1;
/// Quieter samples (-80 dBFS) do not keep the picture moving.
const AUDIBLE: f32 = 1e-4;
const TRACE_STEP: f32 = 0.025;
const TRACE_LEN: usize = 320;
/// Meters fall at this speed after a peak; the mark on top waits before it follows.
const FALL_DB: f32 = 24.0;
const HOLD: f32 = 1.5;
const METER_FLOOR: f32 = -60.0;
/// The limiter's bar has a scale of its own, on which a few dB are easy to see. With 15 dB its lines are level with
/// those of the ear meters.
const LIMITER_RANGE: f32 = 15.0;
/// Width of a meter's bar in spacing units.
const BAR: f32 = 1.25;
/// Most samples are far below the peaks. This exponent spreads them over the radius: -12 dB is drawn at 0.54.
const SPREAD: f32 = 0.45;
/// The sound may pause this long (large host buffers) before the display takes it for silence.
const PATIENCE: f32 = 0.12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeView {
    /// One dot per sample, on a half circle.
    #[default]
    Samples,
    /// How the energy is spread over the directions.
    Level,
    /// One dot per sample on two crossed axes, with polarity.
    Lissajous,
}

impl ScopeView {
    pub const ALL: [(Self, &'static str); 3] = [(Self::Samples, "Samples"), (Self::Level, "Level"), (Self::Lissajous, "Lissajous")];
}

/// Where a pair of samples lies in the image: the angle in degrees (-45 only left, 0 the same on both sides, 45 only
/// right, beyond that opposite polarity) and the amplitude of the louder side.
pub fn place(left: f32, right: f32) -> (f32, f32) {
    let (dir, amplitude) = direction(left, right);
    (dir.x.atan2(dir.y).to_degrees(), amplitude)
}

/// The same as a vector: x to the right, y up. Turning the polarity of both channels around changes nothing.
fn direction(left: f32, right: f32) -> (Vec2, f32) {
    let v = vec2(right - left, left + right);
    let v = if v.y < 0.0 { -v } else { v };
    (v / v.length().max(1e-12), left.abs().max(right.abs()))
}

/// Distance from the centre of the scope for an amplitude relative to the rim.
fn reach(size: f32) -> f32 {
    size.clamp(0.0, 1.0).powf(SPREAD)
}

fn db(amplitude: f32) -> f32 {
    20.0 * amplitude.max(1e-6).log10()
}

fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[derive(Clone, Copy)]
struct Dot {
    left: f32,
    right: f32,
    age: f32,
}

/// Peak of one channel, linear.
#[derive(Clone, Copy, Debug, Default)]
pub struct Peak {
    /// Falls slowly after a peak.
    pub level: f32,
    /// The last peak, kept for a moment.
    pub hold: f32,
    /// Reached full scale since the last [`StereoImage::reset_peaks`].
    pub clipped: bool,
    held_for: f32,
}

pub struct StereoImage {
    rate: f32,
    dots: VecDeque<Dot>,
    /// Samples to go until the next dot.
    until_dot: usize,
    rays: [f32; RAYS],
    block: [f32; RAYS],
    blocked: usize,
    /// Fading means of left², right² and left * right.
    power: [f32; 3],
    /// Mean power of both channels over `SILENCE_TIME`.
    recent: f32,
    /// Seconds since the last silence, and since the last audible sample.
    heard: f32,
    quiet: f32,
    trace: VecDeque<Option<f32>>,
    until_trace: usize,
    peaks: [Peak; 2],
    /// Loudest recent sample, which decides the scale of the scope.
    loudest: Peak,
    /// Level at the rim of the scope in dBFS: a multiple of 6, and the value on the way there.
    rim: (f32, f32),
    /// Time that has passed on the wall minus time that has passed in the signal.
    lag: f32,
}

impl Default for StereoImage {
    fn default() -> Self {
        Self {
            rate: 48_000.0,
            dots: VecDeque::new(),
            until_dot: 0,
            rays: [0.0; RAYS],
            block: [0.0; RAYS],
            blocked: 0,
            power: [0.0; 3],
            recent: 0.0,
            heard: 0.0,
            quiet: DOT_LIFE,
            trace: VecDeque::from(vec![None; TRACE_LEN]),
            until_trace: 0,
            peaks: Default::default(),
            loudest: Peak::default(),
            rim: (0.0, 0.0),
            lag: 0.0,
        }
    }
}

impl StereoImage {
    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate.max(1_000.0);
    }

    fn dot_stride(&self) -> usize {
        (self.rate / DOT_RATE).round().max(1.0) as usize
    }

    /// Add one sample of both channels.
    pub fn push(&mut self, sample: [f32; 2]) {
        let [left, right] = sample.map(|v| if v.is_finite() { v } else { 0.0 });
        self.lag -= 1.0 / self.rate;

        for (peak, v) in self.peaks.iter_mut().zip([left, right]).chain([(&mut self.loudest, left.abs().max(right.abs()))]) {
            let v = v.abs();
            peak.level = peak.level.max(v);
            peak.clipped |= v >= 1.0;
            if v >= peak.hold {
                (peak.hold, peak.held_for) = (v, 0.0);
            }
        }

        let k = 1.0 / (CORRELATION_TIME * self.rate);
        for (mean, now) in self.power.iter_mut().zip([left * left, right * right, left * right]) {
            *mean += k * (now - *mean);
        }
        self.recent += (0.5 * (left * left + right * right) - self.recent) / (SILENCE_TIME * self.rate);
        self.heard = if self.recent > SILENCE { self.heard + 1.0 / self.rate } else { 0.0 };
        if self.until_trace == 0 {
            self.until_trace = (TRACE_STEP * self.rate) as usize;
            self.trace.pop_front();
            self.trace.push_back(self.correlation());
        }
        self.until_trace -= 1;

        let (angle, size) = place(left, right);
        self.quiet = if size > AUDIBLE { 0.0 } else { self.quiet + 1.0 / self.rate };
        self.block[((angle + 90.0) / 2.0).round() as usize % RAYS] += size * size;
        self.blocked += 1;
        if self.blocked as f32 >= RAY_BLOCK * self.rate {
            let k = 1.0 - (-RAY_BLOCK / RAY_TIME).exp();
            for (ray, sum) in self.rays.iter_mut().zip(&mut self.block) {
                *ray += k * (std::mem::take(sum) / self.blocked as f32 - *ray);
            }
            self.blocked = 0;
        }

        if self.until_dot == 0 {
            self.until_dot = self.dot_stride();
            // Dots too close to the centre to be told apart are not worth drawing.
            if size > 1e-4 * amplitude(self.rim.1) {
                self.dots.push_back(Dot { left, right, age: 0.0 });
            }
        }
        self.until_dot -= 1;
    }

    /// Call once per picture, after the samples that have arrived: `dt` seconds have passed.
    pub fn advance(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        self.lag = (self.lag + dt).max(-PATIENCE);
        // Nothing has come for a while: the host has stopped, so carry on as if there was silence.
        while self.lag > PATIENCE {
            self.push([0.0; 2]);
        }

        // Samples that arrived together were played one after the other.
        let step = self.dot_stride() as f32 / self.rate;
        let fresh = self.dots.iter().rev().take_while(|d| d.age == 0.0).count();
        let first_fresh = self.dots.len() - fresh;
        for (n, dot) in self.dots.iter_mut().enumerate() {
            dot.age += if n < first_fresh { dt } else { ((fresh - (n - first_fresh)) as f32 * step).min(dt) };
        }
        while self.dots.front().is_some_and(|d| d.age >= DOT_LIFE) {
            self.dots.pop_front();
        }

        let fall = amplitude(-FALL_DB * dt);
        for peak in self.peaks.iter_mut().chain([&mut self.loudest]) {
            peak.level *= fall;
            peak.held_for += dt;
            if peak.held_for > HOLD {
                peak.hold = (peak.hold * fall).max(peak.level);
            }
        }

        // The scale changes in steps of 6 dB and glides there. Coming down waits for 1 dB of room, and for sound:
        // a pause is no reason to change it.
        let need = db(self.loudest.hold).clamp(-42.0, 0.0);
        let (target, shown) = &mut self.rim;
        if self.heard > 0.0 && (need > *target || need < *target - 7.0) {
            *target = (need / 6.0).ceil() * 6.0;
        }
        *shown += (*target - *shown) * (1.0 - (-dt / 0.1).exp());
        if (*target - *shown).abs() < 0.05 {
            *shown = *target;
        }
    }

    /// Whether the picture still changes when no more samples come.
    pub fn is_moving(&self) -> bool {
        self.quiet < DOT_LIFE
            || self.rim.0 != self.rim.1
            || self.loudest.hold > amplitude(METER_FLOOR)
            || self.trace.iter().any(Option::is_some)
    }

    /// 1: both channels are the same, 0: unrelated, -1: opposite. `None` in silence.
    pub fn correlation(&self) -> Option<f32> {
        let [ll, rr, lr] = self.power;
        (self.heard > WARM_UP).then(|| (lr / (ll * rr).sqrt().max(SILENCE)).clamp(-1.0, 1.0))
    }

    pub fn peaks(&self) -> [Peak; 2] {
        self.peaks
    }

    pub fn reset_peaks(&mut self) {
        for p in &mut self.peaks {
            *p = Peak { level: p.level, hold: p.level, ..Peak::default() };
        }
    }

    /// Level at the rim of the scope.
    fn rim_text(&self) -> String {
        match self.rim.0 as i32 {
            0 => "0 dB".to_owned(),
            db => format!("−{} dB", db.abs()),
        }
    }

    /// Outline of the level view: for each ray 0…1 of the radius.
    fn outline(&self) -> [f32; RAYS] {
        let at = |n: isize| usize::try_from(n).ok().and_then(|n| self.rays.get(n)).copied().unwrap_or(0.0);
        let smooth: [f32; RAYS] = std::array::from_fn(|n| {
            let n = n as isize;
            (at(n - 2) + 2.0 * at(n - 1) + 3.0 * at(n) + 2.0 * at(n + 1) + at(n + 2)) / 9.0
        });
        let most = smooth.iter().fold(1e-12f32, |a, b| a.max(*b));
        // The longest ray tells the level, the others how much of the energy comes from their direction.
        let length = reach(self.peaks[0].level.max(self.peaks[1].level) / amplitude(self.rim.1));
        smooth.map(|e| length * (e / most).powf(0.25))
    }
}

/// Draws a [`StereoImage`] as one of the three [`ScopeView`]s.
pub struct StereoScope<'a> {
    image: &'a StereoImage,
    view: ScopeView,
}

impl<'a> StereoScope<'a> {
    pub fn new(image: &'a StereoImage, view: ScopeView) -> Self {
        Self { image, view }
    }

    pub fn show(self, ui: &mut Ui, rect: Rect) -> Response {
        let response = ui.interact(rect, ui.id().with("scope"), Sense::hover());
        let tokens = Tokens::get(ui.ctx());
        match self.view {
            ScopeView::Lissajous => self.lissajous(ui, rect, &tokens),
            _ => self.half_circle(ui, rect, &tokens),
        }
        response
    }

    fn dots(&self, ui: &Ui, place: impl Fn(&Dot) -> Pos2, colour: Color32) {
        let mut mesh = Mesh::default();
        mesh.reserve_triangles(2 * self.image.dots.len());
        mesh.reserve_vertices(4 * self.image.dots.len());
        for dot in &self.image.dots {
            let fresh = 1.0 - dot.age / DOT_LIFE;
            mesh.add_colored_rect(Rect::from_center_size(place(dot), vec2(1.6, 1.6)), colour.gamma_multiply(0.9 * fresh * fresh));
        }
        ui.painter().add(Shape::mesh(mesh));
    }

    fn half_circle(&self, ui: &Ui, rect: Rect, tokens: &Tokens) {
        let (p, st) = (tokens.palette, tokens.strokes);
        let caption = tokens.font(tokens.type_scale.caption);
        let label_h = tokens.space(2.0);
        let radius = (0.5 * rect.width() - 1.0).min(rect.height() - label_h).max(1.0);
        let origin = pos2(rect.center().x, rect.top() + label_h + radius);
        let at = |angle: f32, r: f32| {
            let a = angle.to_radians();
            origin + vec2(a.sin(), -a.cos()) * (r * radius)
        };
        let arc = |r: f32| (-45..=45).map(|n| at(2.0 * n as f32, r)).collect::<Vec<_>>();

        let painter = ui.painter();
        painter.add(Shape::convex_polygon(arc(1.0), p.surface, Stroke::new(st.thin, p.surface_alt)));
        painter.add(Shape::line(arc(reach(0.25)), Stroke::new(st.hairline, p.surface_alt)));
        painter.line_segment([origin, at(0.0, 1.0)], Stroke::new(st.hairline, p.surface_alt));
        for side in [-45.0, 45.0] {
            painter.line_segment([origin, at(side, 1.0)], Stroke::new(st.thin, p.surface_alt));
        }
        for (angle, text, align) in [(-45.0, "L", Align2::RIGHT_BOTTOM), (45.0, "R", Align2::LEFT_BOTTOM)] {
            painter.text(at(angle, 1.0 + 0.4 * tokens.space / radius), align, text, caption.clone(), p.ink);
        }
        let quiet = tokens.font(tokens.type_scale.caption * 0.9);
        painter.text(at(0.0, 1.0) - vec2(0.0, 3.0), Align2::CENTER_BOTTOM, self.image.rim_text(), quiet.clone(), p.ink_muted);
        if radius > 90.0 {
            for (angle, align) in [(-90.0, Align2::LEFT_BOTTOM), (90.0, Align2::RIGHT_BOTTOM)] {
                let inset = if angle < 0.0 { 6.0 } else { -6.0 };
                painter.text(at(angle, 1.0) + vec2(inset, -3.0), align, "out of phase", quiet.clone(), p.ink_muted);
            }
        }

        if self.view == ScopeView::Samples {
            let rim = amplitude(self.image.rim.1);
            let place = |dot: &Dot| {
                let (dir, size) = direction(dot.left, dot.right);
                origin + vec2(dir.x, -dir.y) * (reach(size / rim) * radius)
            };
            self.dots(ui, place, p.signal);
            return;
        }

        let outline = self.image.outline();
        if outline.iter().all(|l| *l < 0.01) {
            return;
        }
        let tips: Vec<Pos2> = outline.iter().enumerate().map(|(n, l)| at(2.0 * n as f32 - 90.0, *l)).collect();
        let mut mesh = Mesh::default();
        mesh.colored_vertex(origin, p.signal.gamma_multiply(0.05));
        for (n, (tip, l)) in tips.iter().zip(&outline).enumerate() {
            mesh.colored_vertex(*tip, p.signal.gamma_multiply(0.1 + 0.45 * l));
            if n > 0 {
                mesh.add_triangle(0, n as u32, n as u32 + 1);
            }
        }
        painter.add(Shape::mesh(mesh));
        painter.add(Shape::line(tips, Stroke::new(st.thin, p.signal)));
    }

    fn lissajous(&self, ui: &Ui, rect: Rect, tokens: &Tokens) {
        let (p, st) = (tokens.palette, tokens.strokes);
        let half = (0.5 * rect.width().min(rect.height()) - 1.0).max(1.0);
        let c = rect.center();
        // Full scale on one channel is the middle of an edge, on both of them a corner.
        let at = |left: f32, right: f32| c + vec2(right - left, -left - right) * (0.5 * half);
        let painter = ui.painter();
        painter.add(Shape::convex_polygon(vec![at(1.0, 1.0), at(-1.0, 1.0), at(-1.0, -1.0), at(1.0, -1.0)], p.surface, Stroke::new(st.thin, p.surface_alt)));
        painter.line_segment([at(1.0, 0.0), at(-1.0, 0.0)], Stroke::new(st.thin, p.surface_alt));
        painter.line_segment([at(0.0, 1.0), at(0.0, -1.0)], Stroke::new(st.thin, p.surface_alt));
        painter.line_segment([at(1.0, 1.0), at(-1.0, -1.0)], Stroke::new(st.hairline, p.surface_alt));
        painter.line_segment([at(-1.0, 1.0), at(1.0, -1.0)], Stroke::new(st.hairline, p.surface_alt));
        let caption = tokens.font(tokens.type_scale.caption);
        painter.text(at(1.0, 0.0) - vec2(4.0, 2.0), Align2::RIGHT_BOTTOM, "L", caption.clone(), p.ink);
        painter.text(at(0.0, 1.0) + vec2(4.0, -2.0), Align2::LEFT_BOTTOM, "R", caption, p.ink);
        let quiet = tokens.font(tokens.type_scale.caption * 0.9);
        painter.text(at(1.0, 1.0) + vec2(tokens.space(1.0), 0.0), Align2::LEFT_TOP, self.image.rim_text(), quiet, p.ink_muted);
        let rim = amplitude(self.image.rim.1);
        let place = |dot: &Dot| {
            let size = dot.left.abs().max(dot.right.abs());
            let k = reach(size / rim) / size.max(1e-9);
            at(k * dot.left, k * dot.right)
        };
        self.dots(ui, place, p.signal);
    }
}

/// The correlation of the two channels over the last eight seconds, newest on the right.
pub fn correlation_trace(ui: &mut Ui, rect: Rect, image: &StereoImage) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let response = ui.interact(rect, ui.id().with("correlation"), Sense::hover());
    let painter = ui.painter_at(rect);
    let caption = tokens.font(tokens.type_scale.label);
    painter.text(rect.left_top(), Align2::LEFT_TOP, "Correlation", caption, p.ink_muted);
    let now = image.correlation();
    let value = now.map_or("–".to_owned(), |c| format!("{c:+.2}").replace('-', "−"));
    let negative = now.is_some_and(|c| c < 0.0);
    painter.text(rect.right_top(), Align2::RIGHT_TOP, value, tokens.mono(tokens.type_scale.label), if negative { p.danger } else { p.ink });

    let scale_w = tokens.space(2.5);
    let plot = Rect::from_min_max(pos2(rect.left() + scale_w, rect.top() + tokens.space(2.75)), rect.max - vec2(0.0, 1.0));
    if plot.height() < 8.0 {
        return response;
    }
    painter.rect_filled(plot, CornerRadius::same(tokens.radii.sm), p.surface);
    let y = |c: f32| plot.center().y - c * (0.5 * plot.height() - 2.0);
    let quiet = tokens.font(tokens.type_scale.caption * 0.9);
    for (c, text, align) in [(1.0, "+1", Align2::RIGHT_TOP), (0.0, "0", Align2::RIGHT_CENTER), (-1.0, "−1", Align2::RIGHT_BOTTOM)] {
        let corner = match c { 1.0 => plot.top() - 2.0, 0.0 => plot.center().y, _ => plot.bottom() + 2.0 };
        painter.text(pos2(plot.left() - 4.0, corner), align, text, quiet.clone(), p.ink_muted);
    }
    painter.line_segment([pos2(plot.left(), y(0.0)), pos2(plot.right(), y(0.0))], Stroke::new(st.hairline, p.surface_alt));

    let x = |n: usize| plot.left() + plot.width() * n as f32 / (TRACE_LEN - 1) as f32;
    let mut mesh = Mesh::default();
    let mut lines: Vec<(bool, Vec<Pos2>)> = vec![];
    let mut last: Option<(f32, f32)> = None;
    for (n, c) in image.trace.iter().enumerate() {
        let Some(c) = *c else {
            last = None;
            continue;
        };
        let below = c < 0.0;
        if let Some((x0, c0)) = last {
            let fill = if below { p.danger } else { p.signal }.gamma_multiply(0.2);
            let first = mesh.vertices.len() as u32;
            for q in [pos2(x0, y(0.0)), pos2(x0, y(c0)), pos2(x(n), y(c)), pos2(x(n), y(0.0))] {
                mesh.colored_vertex(q, fill);
            }
            mesh.add_triangle(first, first + 1, first + 2);
            mesh.add_triangle(first, first + 2, first + 3);
        }
        match (&mut lines[..], last) {
            ([.., (sign, line)], Some(_)) if *sign == below => line.push(pos2(x(n), y(c))),
            (_, Some((x0, c0))) => lines.push((below, vec![pos2(x0, y(c0)), pos2(x(n), y(c))])),
            _ => lines.push((below, vec![pos2(x(n), y(c))])),
        }
        last = Some((x(n), c));
    }
    painter.add(Shape::mesh(mesh));
    for (below, line) in lines {
        painter.add(Shape::line(line, Stroke::new(st.thin, if below { p.danger } else { p.signal })));
    }
    if let Some(c) = now {
        painter.circle(pos2(plot.right() - 3.0, y(c)), 3.0, if c < 0.0 { p.danger } else { p.signal }, Stroke::new(st.hairline, p.surface));
    }
    response
}

/// Top and bottom of the bars in a column of meters.
fn bar_rows(tokens: &Tokens, column: Rect) -> Rangef {
    Rangef::new(column.top() + tokens.space(1.25), column.bottom() - tokens.space(2.0))
}

/// The lines of the scales next to the bars, as fractions of the way down.
fn scale(rows: Rangef) -> impl Iterator<Item = f32> {
    (0..=5).step_by(if rows.span() < 150.0 { 2 } else { 1 }).map(|n| n as f32 / 5.0)
}

/// Two upright level meters. A click puts the clip marks out.
pub fn ear_meters(ui: &mut Ui, rect: Rect, image: &mut StereoImage) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let response = ui.interact(rect, ui.id().with("meters"), Sense::click());
    if response.clicked() {
        image.reset_peaks();
    }
    let peaks = image.peaks();
    let painter = ui.painter_at(rect);
    let label = tokens.font(tokens.type_scale.caption);
    let quiet = tokens.font(tokens.type_scale.caption * 0.9);
    let (bar_w, gap) = (tokens.space(BAR), tokens.space(0.5));
    let rows = bar_rows(&tokens, rect);
    let bars = Rect::from_x_y_ranges(rect.right() - 2.0 * bar_w - gap..=rect.right(), rows);
    let y = |level: f32| bars.top() + (level / METER_FLOOR).clamp(0.0, 1.0) * bars.height();
    for down in scale(rows) {
        let y = y(down * METER_FLOOR);
        painter.line_segment([pos2(bars.left() - tokens.space(0.75), y), pos2(bars.left() - 2.0, y)], Stroke::new(st.hairline, p.surface_alt));
        let text = if down == 0.0 { "0".to_owned() } else { format!("−{:.0}", down * -METER_FLOOR) };
        painter.text(pos2(bars.left() - tokens.space(1.0), y), Align2::RIGHT_CENTER, text, quiet.clone(), p.ink_muted);
    }
    for (n, (peak, name)) in peaks.iter().zip(["L", "R"]).enumerate() {
        let left = bars.left() + n as f32 * (bar_w + gap);
        let bar = |top: f32, bottom: f32| Rect::from_min_max(pos2(left, top), pos2(left + bar_w, bottom));
        let radius = CornerRadius::same(2);
        painter.rect_filled(bar(bars.top(), bars.bottom()), radius, p.surface_alt);
        let (level, hold) = (db(peak.level), db(peak.hold));
        if level > METER_FLOOR {
            painter.rect_filled(bar(y(level), bars.bottom()), radius, p.signal);
        }
        if hold > METER_FLOOR {
            painter.rect_filled(bar(y(hold), y(hold) + 1.5), CornerRadius::ZERO, p.ink);
        }
        painter.rect_filled(bar(rect.top(), rect.top() + tokens.space(0.75)), radius, if peak.clipped { p.danger } else { p.surface_alt });
        painter.text(pos2(left + 0.5 * bar_w, rect.bottom()), Align2::CENTER_BOTTOM, name, label.clone(), p.ink);
    }
    response
}

/// How far a limiter turns the sound down, in dB: 3 means a gain of -3 dB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reduction {
    pub now: f32,
    /// The most of the last moments.
    pub held: f32,
}

/// An upright bar that hangs from the top and reaches further down the more the limiter does, for a column to the
/// right of [`ear_meters`]. `None`: the limiter has no part in what is heard.
pub fn limiter_meter(ui: &mut Ui, rect: Rect, reduction: Option<Reduction>) -> Response {
    let tokens = Tokens::get(ui.ctx());
    let (p, st) = (tokens.palette, tokens.strokes);
    let response = ui.interact(rect, ui.id().with("limiter meter"), Sense::hover());
    let painter = ui.painter_at(rect);
    let (label, quiet) = (tokens.font(tokens.type_scale.caption), tokens.font(tokens.type_scale.caption * 0.9));
    let faint = if reduction.is_some() { 1.0 } else { 0.5 };
    let rows = bar_rows(&tokens, rect);
    let y = |db: f32| rows.min + (db / LIMITER_RANGE).clamp(0.0, 1.0) * rows.span();
    let left = rect.left() + tokens.space(1.0);
    let right = left + tokens.space(BAR);
    let bar = |top: f32, bottom: f32| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
    let radius = CornerRadius::same(2);
    painter.rect_filled(bar(rows.min, rows.max), radius, p.surface_alt.gamma_multiply(faint));
    for down in scale(rows) {
        let (db, y) = (down * LIMITER_RANGE, y(down * LIMITER_RANGE));
        painter.line_segment([pos2(right + 2.0, y), pos2(right + tokens.space(0.75), y)], Stroke::new(st.hairline, p.surface_alt));
        painter.text(pos2(right + tokens.space(1.0), y), Align2::LEFT_CENTER, format!("{db:.0}"), quiet.clone(), p.ink_muted.gamma_multiply(faint));
    }
    let Reduction { now, held } = reduction.unwrap_or_default();
    if now >= Reduction::LEAST {
        painter.rect_filled(bar(rows.min, y(now)), radius, p.accent);
    }
    if held >= Reduction::LEAST {
        painter.rect_filled(bar(y(held) - 1.5, y(held)), CornerRadius::ZERO, p.ink);
    }
    painter.text(pos2(0.5 * (left + right), rect.bottom()), Align2::CENTER_BOTTOM, "Lim", label, p.ink.gamma_multiply(faint));
    response
}

impl Reduction {
    /// Less than this is not worth showing.
    pub const LEAST: f32 = 0.05;
}

/// The louder ear's last peak, for a readout: the text and whether the output has clipped.
pub fn peak_text(image: &StereoImage) -> (String, bool) {
    let peaks = image.peaks();
    let top = db(peaks[0].hold.max(peaks[1].hold));
    let text = match top {
        t if t <= METER_FLOOR => "−∞ dB".to_owned(),
        t if t.abs() < 0.05 => "0.0 dB".to_owned(),
        t => format!("{t:+.1} dB").replace('-', "−"),
    };
    (text, peaks.iter().any(|p| p.clipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f32 = 48_000.0;

    #[test]
    fn peaks_are_written_with_their_sign() {
        for (level, text, clipped) in [(0.0, "−∞ dB", false), (0.5, "−6.0 dB", false), (0.9999, "0.0 dB", false), (1.0, "0.0 dB", true), (1.46, "+3.3 dB", true)] {
            let mut image = StereoImage::default();
            image.push([0.0, level]);
            assert_eq!(peak_text(&image), (text.to_owned(), clipped));
        }
    }

    /// Feed `seconds` of a signal in pictures of 1/60 s, as a window does.
    fn play(image: &mut StereoImage, seconds: f32, signal: impl Fn(f32) -> [f32; 2]) {
        let total = (seconds * FS) as usize;
        for start in (0..total).step_by(800) {
            (start..(start + 800).min(total)).for_each(|n| image.push(signal(n as f32 / FS)));
            image.advance(800.0 / FS);
        }
    }

    fn sine(t: f32) -> f32 {
        0.5 * (std::f32::consts::TAU * 440.0 * t).sin()
    }

    /// Where the longest ray points, in degrees.
    fn heading(image: &StereoImage) -> f32 {
        let o = image.outline();
        2.0 * (0..RAYS).max_by(|a, b| o[*a].total_cmp(&o[*b])).unwrap() as f32 - 90.0
    }

    #[test]
    fn known_signals_land_where_they_should() {
        for (left, right, angle) in [(1.0, 1.0, 0.0), (1.0, 0.0, -45.0), (0.0, 1.0, 45.0), (1.0, -1.0, -90.0), (-1.0, 1.0, 90.0)] {
            let (a, size) = place(left, right);
            assert!((a - angle).abs() < 1e-3 && size == 1.0, "{left} {right}: {a}");
            if angle.abs() < 90.0 {
                assert!((place(-left, -right).0 - angle).abs() < 1e-3, "polarity moved the dot");
            }
        }
        let gains = [(1.0, 1.0, Some(1.0), 0.0), (1.0, 0.5, Some(1.0), -18.4), (1.0, 0.0, Some(0.0), -45.0), (1.0, -1.0, Some(-1.0), 90.0)];
        for (l, r, correlation, angle) in gains {
            let mut image = StereoImage::default();
            play(&mut image, 1.0, |t| [l * sine(t), r * sine(t)]);
            let c = image.correlation();
            assert!((c.unwrap() - correlation.unwrap()).abs() < 0.02, "{l} {r}: correlation {c:?}");
            let h = heading(&image);
            assert!((h.abs() - f32::abs(angle)).abs() <= 2.0 && (angle.abs() == 90.0 || h * angle >= 0.0), "{l} {r}: points at {h}");
        }
    }

    #[test]
    fn a_quarter_wave_apart_is_uncorrelated_and_wide() {
        let mut image = StereoImage::default();
        play(&mut image, 1.0, |t| [sine(t), 0.5 * (std::f32::consts::TAU * 440.0 * t).cos()]);
        assert!(image.correlation().unwrap().abs() < 0.02);
        let o = image.outline();
        assert!(o.iter().all(|l| *l > 0.5 * o[45]), "energy in every direction: {o:?}");
    }

    #[test]
    fn everything_comes_to_rest_after_the_sound() {
        let mut image = StereoImage::default();
        assert!(!image.is_moving() && image.correlation().is_none());
        // A peak of -8 dBFS belongs on the -6 dB scale.
        play(&mut image, 2.0, |t| [0.8 * sine(t); 2]);
        assert!(image.is_moving() && image.rim == (-6.0, -6.0));
        let shown = image.dots.len() as f32;
        assert!((shown / (DOT_LIFE * DOT_RATE) - 1.0).abs() < 0.05, "{shown} dots");
        // A noise floor nobody hears must not keep the window busy.
        play(&mut image, 10.0, |t| [1e-5 * sine(50.0 * t); 2]);
        assert!(!image.is_moving());
        play(&mut image, 2.0, |t| [0.8 * sine(t); 2]);
        // The host stops calling the plugin altogether.
        for n in 0..60 * 10 {
            image.advance(1.0 / 60.0);
            assert!(n < 60 || image.correlation().is_none(), "the last value lingers");
        }
        assert!(!image.is_moving() && image.correlation().is_none());
    }

    #[test]
    fn large_blocks_do_not_look_like_silence() {
        // 4096 samples at a time (85 ms), pictures every 1/60 s.
        let mut image = StereoImage::default();
        let (mut played, mut time) = (0usize, 0.0f32);
        for _ in 0..180 {
            time += 1.0 / 60.0;
            while (played as f32) < time * FS {
                (0..4096).for_each(|n| image.push([sine((played + n) as f32 / FS); 2]));
                played += 4096;
            }
            image.advance(1.0 / 60.0);
            assert!(time < 0.5 || image.correlation().unwrap() > 0.99);
        }
        assert!(image.trace.iter().rev().take(80).all(|c| c.is_some_and(|c| c > 0.99)), "gaps in the trace");
    }

    #[test]
    fn meters_hold_fall_and_remember_clipping() {
        let mut image = StereoImage::default();
        play(&mut image, 0.1, |t| [2.0 * sine(t), f32::NAN]);
        let [l, r] = image.peaks();
        assert!(l.clipped && l.level > 0.7 && l.hold >= 0.999 && !r.clipped && r.level == 0.0);
        play(&mut image, 1.0, |_| [0.0; 2]);
        let [l, _] = image.peaks();
        assert!((db(l.level) + FALL_DB).abs() < 3.0 && l.hold > 0.999, "{l:?}");
        play(&mut image, 3.0, |_| [0.0; 2]);
        assert!(image.peaks()[0].hold < 0.05 && image.peaks()[0].clipped);
        image.reset_peaks();
        assert!(!image.peaks()[0].clipped);
    }
}
