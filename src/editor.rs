//! Plugin editor: hosts the `spatializer-ui` widgets inside the DAW through `nice-plug-egui`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use egui::{pos2, vec2, Align2, Id, Popup, PopupCloseBehavior, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, ViewportCommand};
use nice_plug::context::gui::GuiContext;
use nice_plug::editor::dpi::LogicalSize;
use nice_plug::prelude::*;
use nice_plug_egui::baseview::HandlerError;
use nice_plug_egui::{
    create_egui_editor, EguiEditor, EguiEditorState, EguiNiceSettings, KeyCapture, NiceEguiApp, RepaintNotifier,
};
use spatializer_engine::{RoomKind, RoomMap};
use spatializer_ui::controls::{drop_button, lock_button, segmented, switch};
use spatializer_ui::scope::{correlation_trace, ear_meters, limiter_meter, peak_text};
use spatializer_ui::{
    EchoView, ElevationStrip, PadPart, PosParam, PositionHost, PositionPad, Reduction, RoomView, ScopeView, StereoImage, StereoScope,
    Tokens,
};

use crate::controls::{choice, columns, set_once, toggle, Rows, Slider, SLIDER_HEIGHT};
use crate::help::{self, explain, explain_area, Help};
use crate::params::{EarChoice, RoomChoice};
use crate::tap::{Tap, TapReader};
use crate::{Spatializer, SpatializerParams};

/// Editor size in logical pixels. The layout is responsive, so this is only the default.
pub const WIDTH: u32 = 880;
pub const HEIGHT: u32 = 560;
/// The smallest size the host may choose.
const MIN_SIZE: LogicalSize<f32> = LogicalSize::new(700.0, 460.0);
/// The sound may pause this many seconds (large host buffers) before it counts as silence.
const PATIENCE: f32 = 0.12;

/// State shared between the audio thread and the editor.
pub struct EditorShared {
    window: Arc<EguiEditorState>,
    /// The plugin sits on a mono track, so there are no two channels to spread.
    mono_input: AtomicBool,
    repaint: RepaintNotifier,
    /// The signal on its way to the scope.
    pub tap: Arc<Tap>,
    /// Lowest gain of the limiter since the window last looked, as bits: for positive numbers they sort alike.
    limiter: AtomicU32,
}

/// Stands in [`EditorShared::limiter`] until there is something to say. Any gain is lower.
const NO_GAIN: u32 = f32::INFINITY.to_bits();

impl Default for EditorShared {
    fn default() -> Self {
        Self {
            window: EguiEditorState::from_size(LogicalSize::new(WIDTH as f64, HEIGHT as f64), 1.0),
            mono_input: AtomicBool::new(false),
            repaint: RepaintNotifier::new(),
            tap: Arc::default(),
            limiter: AtomicU32::new(NO_GAIN),
        }
    }
}

impl EditorShared {
    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    pub fn set_mono_input(&self, mono: bool) {
        self.mono_input.store(mono, Ordering::Release);
        self.request_repaint();
    }

    /// The limiter has just turned the signal down to `gain`. Realtime-safe.
    pub fn limited(&self, gain: f32) {
        self.limiter.fetch_min(gain.to_bits(), Ordering::Relaxed);
    }

    /// The lowest gain of the limiter since the last call, or nothing if no audio has come since then.
    fn take_limited(&self) -> Option<f32> {
        let gain = f32::from_bits(self.limiter.swap(NO_GAIN, Ordering::Relaxed));
        gain.is_finite().then_some(gain)
    }

    /// Realtime-safe: only sets a flag the window polls on its frame timer.
    pub fn request_repaint(&self) {
        self.repaint.request_repaint();
    }
}

pub fn create(params: Arc<SpatializerParams>, shared: Arc<EditorShared>) -> Option<EguiEditor<SpatializerApp>> {
    let (window, repaint) = (shared.window.clone(), shared.repaint.clone());
    let settings = EguiNiceSettings::new()
        .with_tile(Spatializer::NAME)
        .with_resize_hint(ResizeHint::resizable().with_min_logical_size(MIN_SIZE));
    create_egui_editor(window, repaint, settings, SpatializerApp::new(params, shared))
}

pub struct SpatializerApp {
    params: Arc<SpatializerParams>,
    shared: Arc<EditorShared>,
    context: Option<GuiContext>,
    frame_fix: FrameFix,
    signal: TapReader,
    image: StereoImage,
    view: ScopeView,
    /// Explain everything the mouse is on.
    help: bool,
    /// How loud each input channel was over the last half second.
    past: [Envelope; 2],
    limiting: Limiting,
    room: RoomMap,
    room_view: RoomView,
    /// When the last picture was drawn, in egui's time.
    drawn: f64,
}

/// Steps of [`SpatializerApp::fix_frame`].
#[derive(Clone, Copy)]
enum FrameFix {
    Grow,
    Restore(Vec2),
    Done,
}

impl SpatializerApp {
    pub fn new(params: Arc<SpatializerParams>, shared: Arc<EditorShared>) -> Self {
        Self {
            room: RoomMap::new(&params.settings().room),
            signal: TapReader::new(shared.tap.clone()),
            params,
            shared,
            context: None,
            frame_fix: FrameFix::Done,
            image: StereoImage::default(),
            view: ScopeView::default(),
            help: false,
            past: Default::default(),
            limiting: Limiting::default(),
            room_view: RoomView::default(),
            drawn: 0.0,
        }
    }

    /// Windows only: the host's frame starts at 100 % whatever the monitor's scale is, and nice-plug 0.4.2
    /// drops the window's request for the right size because it comes while the window is still opening
    /// (<https://codeberg.org/RustAudio/nice-plug/pulls/96>). On a scaled monitor part of the window would be
    /// cut off. Resizing makes the window ask again, and it has to be a real change of size to count.
    fn fix_frame(&mut self, ctx: &egui::Context) {
        let size = match self.frame_fix {
            FrameFix::Grow => {
                let size = ctx.content_rect().size();
                self.frame_fix = FrameFix::Restore(size);
                size + vec2(1.0, 1.0)
            }
            FrameFix::Restore(size) => {
                self.frame_fix = FrameFix::Done;
                size
            }
            FrameFix::Done => return,
        };
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        ctx.request_repaint();
    }
}

impl NiceEguiApp for SpatializerApp {
    fn build(
        &mut self,
        egui_ctx: egui::Context,
        context: GuiContext,
        frame: &mut nice_plug_egui::Frame,
    ) -> Result<(), HandlerError> {
        self.context = Some(context);
        self.frame_fix = if cfg!(windows) { FrameFix::Grow } else { FrameFix::Done };
        // Start from an empty display, not from what it showed when the window was last closed.
        (self.image, self.past, self.limiting, self.drawn) = Default::default();
        self.shared.take_limited();
        self.signal.catch_up();
        let tokens = Tokens::dark();
        tokens.install(&egui_ctx);
        frame.set_clear_color(tokens.palette.bg.into());
        // Leave the keyboard to the host so transport shortcuts (space bar) keep working while
        // the editor has focus. Nothing in this UI needs typed input.
        frame.set_key_capture(KeyCapture::IgnoreAll);
        Ok(())
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut nice_plug_egui::Frame) {
        self.fix_frame(ui.ctx());
        self.draw(ui);
    }
}

impl SpatializerApp {
    /// Take in what the audio thread has sent since the last picture.
    fn listen(&mut self, ui: &Ui) {
        let now = ui.input(|i| i.time);
        let dt = (now - self.drawn).clamp(0.0, 0.25) as f32;
        self.drawn = now;
        let rate = self.signal.rate();
        self.image.set_rate(rate);
        let (image, past) = (&mut self.image, &mut self.past);
        self.signal.drain(|s| {
            image.push(s.output);
            past.iter_mut().zip(s.input).for_each(|(p, v)| p.push(v, rate));
        });
        image.advance(dt);
        past.iter_mut().for_each(|p| p.advance(dt));
        self.limiting.update(self.shared.take_limited(), dt);
        if image.is_moving() || self.limiting.shown.held > 0.0 {
            ui.ctx().request_repaint();
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        let Some(context) = self.context.clone() else { return };
        self.listen(ui);
        let setter = context.param_setter();
        let mono = self.shared.mono_input.load(Ordering::Acquire);
        let tokens = Tokens::get(ui.ctx());
        let parts = Layout::new(ui.ctx().content_rect(), &tokens);
        ui.painter().rect_filled(ui.ctx().content_rect(), 0, tokens.palette.bg);
        ui.painter().rect_filled(parts.panel, 0, tokens.palette.surface);
        ui.painter().hline(parts.panel.x_range(), parts.panel.top(), Stroke::new(tokens.strokes.hairline, tokens.palette.surface_alt));
        if help::is_on(ui.ctx()) != self.help {
            help::set(ui.ctx(), self.help);
        }
        let raw = self.params.bypass.value();
        let limiting = (self.params.limiter.value() && !raw).then_some(self.limiting.shown);
        let popup = Popup::is_any_open(ui.ctx());
        self.header(ui, &tokens, &setter, &parts, mono);
        self.position(ui, &setter, &parts, mono, raw);
        self.signal_view(ui, &tokens, &parts, limiting, raw);
        controls(ui, &tokens, &self.params, &setter, &parts, mono, limiting.unwrap_or_default().held);
        if raw {
            // These settings are not heard right now, so they step back. They can still be changed.
            for area in [parts.pad.union(parts.strip), parts.panel] {
                ui.painter().rect_filled(area, 0, tokens.palette.bg.gamma_multiply(0.6));
            }
        }
        if popup {
            // On top of everything but the pop-up: a press out here closes it and must not move the source as well.
            let behind = ui.interact(ui.ctx().content_rect(), Id::new("behind pop-up"), Sense::click_and_drag());
            if behind.is_pointer_button_down_on() {
                Popup::close_all(ui.ctx());
            }
        }
    }

    /// The line at the top: what goes in, A/B, help, and the listener behind a button.
    fn header(&mut self, ui: &mut Ui, tokens: &Tokens, setter: &ParamSetter, parts: &Layout, mono: bool) {
        let (p, rect) = (tokens.palette, parts.header);
        let s = |n: f32| tokens.space(n);
        let raw = self.params.bypass.value();
        let title = ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, Spatializer::NAME, tokens.font(tokens.type_scale.title), p.ink);
        let (text, ink, about) = match (raw, mono) {
            (true, _) => ("Raw input", p.accent, help::LISTENING_TO_RAW),
            (false, true) => ("Mono to binaural", p.ink_muted, help::MONO),
            (false, false) => ("Stereo to binaural", p.ink_muted, help::STEREO),
        };
        let line = pos2(title.right() + s(1.5), rect.center().y + 1.0);
        let line = ui.painter().text(line, Align2::LEFT_CENTER, text, tokens.font(tokens.type_scale.caption), ink);
        explain(&ui.interact(title.union(line), Id::new("title"), Sense::hover()), &about);

        let ears = self.params.ears.value();
        let name = EARS.iter().find(|e| e.0 == ears).map_or("", |e| e.1);
        let listener = drop_button(ui, rect.right_top(), rect.height(), Id::new("listener"), "Listener", name);
        explain(&listener, &help::LISTENER);
        Popup::menu(&listener)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .show(|ui| listener_panel(ui, tokens, &self.params, setter));

        let part = |left: f32, width: f32| Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        let toggle = switch(ui, part(listener.rect.left() - s(10.5), s(8.0)), Id::new("help switch"), "Help", self.help);
        self.help ^= toggle.clicked();
        explain(&toggle, &help::HELP);

        // Above the pad as far to the right as that reaches, away from the similar buttons of the scope.
        let at = part((parts.strip.right() - s(23.0)).max(line.right() + s(2.0)), s(23.0));
        let buttons = segmented(ui, at, Id::new("a/b"), &["A  Raw", "B  Processed"], usize::from(!raw), raw);
        for (button, about) in buttons.iter().zip([help::RAW, help::PROCESSED]) {
            if button.clicked() {
                // Either half switches, so that the mouse can stay where it is while comparing.
                set_once(setter, &self.params.bypass, !raw);
            }
            explain(button, &about);
        }
    }

    /// The pad and the elevation next to it.
    fn position(&mut self, ui: &mut Ui, setter: &ParamSetter, parts: &Layout, mono: bool, raw: bool) {
        self.look_around(mono, raw);
        let level = |n: usize| meter_level(self.past[n].at(0.0));
        let yaw = self.params.head_yaw.value();
        let locked = self.params.distance_lock.load(Ordering::Relaxed);
        let mut host = ParamHost { params: &self.params, setter, mono };
        let pad = ui.scope_builder(UiBuilder::new().max_rect(parts.pad), |ui| {
            PositionPad::new("position", &mut host)
                .label("")
                .level(if mono { level(0) } else { 0.0 })
                .channel_levels([level(0), level(1)])
                .room((!self.room_view.echoes.is_empty()).then_some(&self.room_view))
                .head_yaw((yaw != 0.0).then_some(yaw))
                .distance_enabled(true)
                .distance_locked(locked)
                .size(parts.pad.width())
                .show(ui)
        });
        match &pad.inner.pointed {
            Some((PadPart::Floor, response)) => explain_area(response, &help::pad(PadPart::Floor, mono, locked)),
            Some((part, response)) => explain(response, &help::pad(*part, mono, locked)),
            None => {}
        }
        let strip = ui.scope_builder(UiBuilder::new().max_rect(parts.strip), |ui| {
            ElevationStrip::new("elevation", &mut host).height(parts.strip.height()).show(ui)
        });
        explain(&strip.inner, &help::ELEVATION);
    }

    /// Walls and reflections as the engine places them, lit by the sound that has just travelled that way. The raw
    /// input travels nowhere.
    fn look_around(&mut self, mono: bool, raw: bool) {
        let settings = self.params.settings();
        self.room_view.echoes.clear();
        if settings.room.kind == RoomKind::Off {
            return;
        }
        self.room.configure(&settings.room);
        self.room_view.walls = self.room.walls();
        let sources = if mono { vec![(settings.azimuth, 0)] } else { self.params.channel_azimuths().into_iter().zip([1, 2]).collect() };
        for (n, (azimuth, color_index)) in sources.into_iter().enumerate() {
            for r in self.room.reflections(azimuth, settings.elevation, settings.distance) {
                // Relative to the direct sound: nothing below -36 dB, full strength from -6 dB.
                let gain = util::gain_to_db(r.gain * settings.room_level * settings.distance);
                let strength = ((gain + 36.0) / 30.0).clamp(0.0, 1.0);
                if strength > 0.0 {
                    let level = if raw { 0.0 } else { meter_level(self.past[n].at(r.delay)) };
                    self.room_view.echoes.push(EchoView { azimuth: r.azimuth, distance: r.distance, strength, level, color_index });
                }
            }
        }
    }

    /// The sound as it is heard. `limiting`: what the limiter does to it, if it has a part in it.
    fn signal_view(&mut self, ui: &mut Ui, tokens: &Tokens, parts: &Layout, limiting: Option<Reduction>, raw: bool) {
        let views = ScopeView::ALL.map(|v| v.1);
        let selected = ScopeView::ALL.iter().position(|v| v.0 == self.view).unwrap_or(0);
        let buttons = segmented(ui, parts.views, Id::new("scope view"), &views, selected, false);
        for (button, (view, _)) in buttons.iter().zip(ScopeView::ALL) {
            if button.clicked() {
                self.view = view;
            }
            explain(button, &help::view_button(view));
        }
        explain(&StereoScope::new(&self.image, self.view).show(ui, parts.scope), help::view(self.view));
        explain(&correlation_trace(ui, parts.trace, &self.image), &help::CORRELATION);
        explain(&ear_meters(ui, parts.meters, &mut self.image), &help::METERS);
        explain(&limiter_meter(ui, parts.limiter, limiting), &help::limiting(limiting.is_some(), raw));
        let (peak, clipped) = peak_text(&self.image);
        let ink = if clipped { tokens.palette.danger } else { tokens.palette.ink };
        let at = pos2(parts.meters.right(), parts.views.center().y);
        let at = ui.painter().text(at, Align2::RIGHT_CENTER, peak, tokens.font(tokens.type_scale.label), ink);
        explain(&ui.interact(at, Id::new("peak"), Sense::hover()), &help::PEAK);
    }
}

/// Where everything goes.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub header: Rect,
    pub pad: Rect,
    pub strip: Rect,
    pub views: Rect,
    pub scope: Rect,
    pub trace: Rect,
    pub meters: Rect,
    /// What the limiter does, right beside the meters.
    pub limiter: Rect,
    /// Background of the controls.
    pub panel: Rect,
    pub source: Rect,
    pub room: Rect,
    pub output: Rect,
}

impl Layout {
    pub fn new(window: Rect, tokens: &Tokens) -> Self {
        let s = |n: f32| tokens.space(n);
        let size = window.size().max(vec2(MIN_SIZE.width, MIN_SIZE.height));
        let window = Rect::from_min_size(window.min, size);
        let inner = window.shrink(s(2.0));

        let header = Rect::from_min_size(inner.min - vec2(0.0, s(0.5)), vec2(inner.width(), s(3.25)));
        let panel = Rect::from_min_max(pos2(window.left(), window.bottom() - s(15.25)), window.max);
        let display = Rect::from_min_max(pos2(inner.left(), header.bottom() + s(1.0)), pos2(inner.right(), panel.top() - s(1.25)));

        // The pad is as tall as fits, but leaves the scope at least two fifths of the width besides the limiter's bar.
        let readout = ElevationStrip::pad_readout_height(tokens);
        let limiter_w = s(4.75);
        let side = (display.height() - readout).min(0.6 * display.width() - ElevationStrip::width(tokens) - limiter_w);
        let pad = Rect::from_min_size(display.min, vec2(side, side + readout));
        let strip = Rect::from_min_size(pad.right_top(), vec2(ElevationStrip::width(tokens), side));

        let right = Rect::from_min_max(pos2(strip.right() + s(3.0), display.top()), display.max);
        let limiter = Rect::from_min_max(pos2(right.right() - limiter_w, right.top() + s(4.25)), right.max);
        let meters = Rect::from_min_max(pos2(limiter.left() - s(6.25), limiter.top()), limiter.left_bottom());
        let left = Rect::from_min_max(right.min, pos2(meters.left() - s(1.5), right.bottom()));
        let views = Rect::from_min_size(left.min, vec2(left.width().min(s(32.0)), s(3.25)));
        // The half circle takes the height its width allows; what is left goes to the trace, within reason.
        let below = left.bottom() - views.bottom() - s(1.0);
        let scope_h = (0.5 * left.width() + s(2.0)).min(below - s(9.0));
        let trace_h = (below - scope_h - s(1.5)).min(s(12.0).max(0.28 * right.height()));
        let slack = 0.5 * (below - scope_h - s(1.5) - trace_h);
        let scope = Rect::from_min_size(pos2(left.left(), views.bottom() + s(1.0) + slack), vec2(left.width(), scope_h));
        let trace = Rect::from_min_size(pos2(left.left(), left.bottom() - trace_h), vec2(left.width(), trace_h));

        let groups = panel.shrink2(vec2(s(2.0), s(1.625)));
        let gap = s(4.0);
        let unit = (groups.width() - 2.0 * gap) / 4.0;
        let group = |from: f32, width: f32| Rect::from_min_size(groups.min + vec2(from, 0.0), vec2(width, groups.height()));
        Self {
            header,
            pad,
            strip,
            views,
            scope,
            trace,
            meters,
            limiter,
            panel,
            source: group(0.0, unit),
            room: group(unit + gap, 2.0 * unit),
            output: group(3.0 * unit + 2.0 * gap, unit),
        }
    }
}

/// Peak level of a signal over the last half second, in steps of 4 ms.
struct Envelope {
    steps: [f32; Self::LEN],
    newest: usize,
    peak: f32,
    /// Samples in `peak`.
    count: usize,
    lag: f32,
}

impl Default for Envelope {
    fn default() -> Self {
        Self { steps: [0.0; Self::LEN], newest: 0, peak: 0.0, count: 0, lag: 0.0 }
    }
}

impl Envelope {
    const LEN: usize = 128;
    const STEP: f32 = 0.004;

    fn push(&mut self, v: f32, rate: f32) {
        if v.is_finite() {
            self.peak = self.peak.max(v.abs());
        }
        self.count += 1;
        if self.count as f32 >= Self::STEP * rate {
            self.lag -= self.count as f32 / rate;
            self.step();
        }
    }

    /// Falls by 40 dB per second, so that the picture glows rather than flickers.
    fn step(&mut self) {
        let last = self.steps[self.newest];
        self.newest = (self.newest + 1) % Self::LEN;
        self.steps[self.newest] = std::mem::take(&mut self.peak).max(last * 0.982);
        self.count = 0;
    }

    /// `dt` seconds have passed: treat a signal that has stopped coming as silence.
    fn advance(&mut self, dt: f32) {
        self.lag = (self.lag + dt).max(-PATIENCE);
        while self.lag > PATIENCE {
            self.lag -= Self::STEP;
            self.step();
        }
    }

    /// The level `ago` seconds ago.
    fn at(&self, ago: f32) -> f32 {
        let back = ((ago / Self::STEP) as usize).min(Self::LEN - 1);
        self.steps[(self.newest + Self::LEN - back) % Self::LEN]
    }
}

/// How far the limiter turns the signal down.
#[derive(Default)]
struct Limiting {
    /// The most is kept in view long enough to be read.
    shown: Reduction,
    held_for: f32,
    /// Seconds without any audio.
    quiet_for: f32,
}

impl Limiting {
    /// `gain`: the lowest since the last picture, or nothing if no audio has come since then.
    fn update(&mut self, gain: Option<f32>, dt: f32) {
        let Reduction { now, held } = &mut self.shown;
        self.quiet_for += dt;
        self.held_for += dt;
        if let Some(gain) = gain {
            (*now, self.quiet_for) = ((-util::gain_to_db(gain)).max(0.0), 0.0);
        } else if self.quiet_for > PATIENCE {
            *now = (*now - 24.0 * dt).max(0.0);
        }
        if *now >= *held {
            (*held, self.held_for) = (*now, 0.0);
        } else if self.held_for > 1.0 {
            *held = now.max(*held - 12.0 * dt);
        }
    }
}

/// Routes the position widgets to the plugin parameters.
struct ParamHost<'a> {
    params: &'a SpatializerParams,
    setter: &'a ParamSetter<'a>,
    mono: bool,
}

impl ParamHost<'_> {
    fn param(&self, param: PosParam) -> &FloatParam {
        match param {
            PosParam::Azimuth => &self.params.azimuth,
            PosParam::Elevation => &self.params.elevation,
            PosParam::Distance => &self.params.distance,
            PosParam::Width => &self.params.width,
        }
    }
}

impl PositionHost for ParamHost<'_> {
    fn azimuth(&self) -> f32 {
        self.params.azimuth.value()
    }

    fn elevation(&self) -> f32 {
        self.params.elevation.value()
    }

    fn distance(&self) -> f32 {
        self.params.distance.value()
    }

    fn width(&self) -> Option<f32> {
        (!self.mono).then(|| self.params.width.value())
    }

    fn set(&mut self, param: PosParam, value: f32) {
        self.setter.set_parameter(self.param(param), value);
    }

    fn begin_gesture(&mut self, param: PosParam) {
        self.setter.begin_set_parameter(self.param(param));
    }

    fn end_gesture(&mut self, param: PosParam) {
        self.setter.end_set_parameter(self.param(param));
    }

    fn default_value(&self, param: PosParam) -> f32 {
        self.param(param).default_plain_value()
    }

    fn distance_range(&self) -> (f32, f32) {
        (self.params.distance.preview_plain(0.0), self.params.distance.preview_plain(1.0))
    }

    /// The pad's radius follows the parameter's own scale, so that a drag feels the same as in the host.
    fn distance_to_fraction(&self, metres: f32) -> f32 {
        self.params.distance.preview_normalized(metres)
    }

    fn fraction_to_distance(&self, fraction: f32) -> f32 {
        self.params.distance.preview_plain(fraction)
    }
}

/// −60…0 dBFS mapped to 0…1.
fn meter_level(peak: f32) -> f32 {
    ((util::gain_to_db(peak) + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// The heading of a group.
fn section(ui: &Ui, tokens: &Tokens, at: Rect, text: &str, about: &Help) {
    let at = ui.painter().text(at.left_center(), Align2::LEFT_CENTER, text, tokens.font(tokens.type_scale.caption), tokens.palette.ink_muted);
    explain(&ui.interact(at, ui.id().with(text), Sense::hover()), about);
}

const EARS: [(EarChoice, &str, Help); 2] = [(EarChoice::Average, "Average human", help::AVERAGE), (EarChoice::Ku100, "KU100 head", help::KU100)];
const ROOMS: [(RoomChoice, &str, Help); 5] = [
    (RoomChoice::Off, "Off", help::NO_ROOM),
    (RoomChoice::Studio, "Studio", help::STUDIO),
    (RoomChoice::Living, "Living", help::LIVING),
    (RoomChoice::Chamber, "Chamber", help::CHAMBER),
    (RoomChoice::Hall, "Hall", help::HALL),
];

/// Everything about whose ears the sound is made for and how the head is turned.
fn listener_panel(ui: &mut Ui, tokens: &Tokens, params: &SpatializerParams, setter: &ParamSetter) {
    let s = |n: f32| tokens.space(n);
    let area = Rect::from_min_size(ui.max_rect().min + Vec2::splat(s(0.75)), vec2(s(33.0), 0.0));
    let mut rows = Rows::new(area, s(1.25));
    section(ui, tokens, rows.row(s(1.25)), "EARS", &help::EARS_GROUP);
    choice(ui, setter, rows.row(s(3.25)), &params.ears, &EARS);
    Slider::new(&params.contrast, "Cue Contrast", &help::CONTRAST).from_default().show(ui, setter, rows.row(s(SLIDER_HEIGHT)));
    let mut pair = columns(rows.row(s(SLIDER_HEIGHT)), 2, s(2.0));
    Slider::new(&params.head_size, "Head Size", &help::HEAD_SIZE).from_default().show(ui, setter, pair.next().unwrap());
    Slider::new(&params.ear_size, "Ear Size", &help::EAR_SIZE).from_default().show(ui, setter, pair.next().unwrap());
    rows.row(0.0);
    section(ui, tokens, rows.row(s(1.25)), "HEAD POSITION", &help::HEAD_GROUP);
    for (param, label, about) in [
        (&params.head_yaw, "Yaw", &help::YAW),
        (&params.head_pitch, "Pitch", &help::PITCH),
        (&params.head_roll, "Roll", &help::ROLL),
    ] {
        Slider::new(param, label, about).from_default().show(ui, setter, rows.row(s(SLIDER_HEIGHT)));
    }
    // Tells the pop-up how large it has to be.
    ui.allocate_rect(area.with_max_y(rows.end()).expand(s(0.75)), Sense::hover());
}

fn controls(ui: &mut Ui, tokens: &Tokens, params: &SpatializerParams, setter: &ParamSetter, parts: &Layout, mono: bool, limiting: f32) {
    let s = |n: f32| tokens.space(n);
    let slider_h = s(SLIDER_HEIGHT);

    let mut rows = Rows::new(parts.source, s(1.0));
    let title = rows.row(s(2.0));
    section(ui, tokens, title, "SOURCE", &help::SOURCE_GROUP);
    let doppler = title.with_min_x(title.right() - s(11.0));
    toggle(ui, setter, doppler, &params.doppler, "Doppler", &help::DOPPLER);
    let label = Slider::new(&params.distance, "Distance", &help::DISTANCE).show(ui, setter, rows.row(slider_h));
    let at = Rect::from_center_size(pos2(label.right() + s(1.5), label.center().y), Vec2::splat(s(2.5)));
    let locked = params.distance_lock.load(Ordering::Relaxed);
    let lock = lock_button(ui, at, ui.id().with("distance lock"), locked);
    if lock.clicked() {
        params.distance_lock.store(!locked, Ordering::Relaxed);
    }
    explain(&lock, &help::DISTANCE_LOCK);
    let row = rows.row(slider_h);
    ui.add_enabled_ui(!mono, |ui| {
        let about = if mono { &help::WIDTH_OF_MONO } else { &help::WIDTH };
        Slider::new(&params.width, "Width", about).show(ui, setter, row);
    });

    let mut rows = Rows::new(parts.room, s(1.0));
    section(ui, tokens, rows.row(s(2.0)), "ROOM", &help::ROOM_GROUP);
    choice(ui, setter, rows.row(slider_h).with_max_y(parts.room.top() + s(6.25)), &params.room, &ROOMS);
    let row = rows.row(slider_h);
    let off = params.room.value() == RoomChoice::Off;
    ui.add_enabled_ui(!off, |ui| {
        let sliders = [
            (&params.room_level, "Level", help::ROOM_LEVEL),
            (&params.room_size, "Size", help::ROOM_SIZE),
            (&params.room_decay, "Decay", help::ROOM_DECAY),
        ];
        for ((param, label, about), at) in sliders.into_iter().zip(columns(row, 3, s(2.0))) {
            let about = if off { help::without_room(about) } else { about };
            Slider::new(param, label, &about).from_default().show(ui, setter, at);
        }
    });

    let mut rows = Rows::new(parts.output, s(1.0));
    let title = rows.row(s(2.0));
    section(ui, tokens, title, "OUTPUT", &help::OUTPUT_GROUP);
    toggle(ui, setter, title.with_min_x(title.right() - s(12.5)), &params.mix_mode, "Mix Mode", &help::MIX_MODE);
    Slider::new(&params.gain, "Gain", &help::GAIN).from_default().show(ui, setter, rows.row(slider_h));
    let row = rows.row(slider_h).with_min_y(parts.output.bottom() - s(2.5));
    toggle(ui, setter, row, &params.limiter, "Limiter", &help::LIMITER);
    if limiting >= Reduction::LEAST {
        let at = row.right_center() - vec2(s(4.5), 0.0);
        ui.painter().text(at, Align2::RIGHT_CENTER, format!("−{limiting:.1} dB"), tokens.font(tokens.type_scale.label), tokens.palette.accent);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use egui::epaint::{ClippedShape, Shape};
    use egui::{AreaState, Event, LayerId, Modifiers, MouseWheelUnit, Order, PointerButton, Pos2, RawInput, TouchPhase};
    use nice_plug::context::gui::GuiContextInner;
    use nice_plug::context::PluginApi;
    use nice_plug::params::internals::ParamPtr;
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    /// Stands in for the host: records what the window asks for and carries it out.
    #[derive(Default)]
    pub struct MockContext {
        pub events: Mutex<Vec<String>>,
    }

    impl MockContext {
        fn push(&self, event: String) {
            self.events.lock().unwrap().push(event);
        }
    }

    impl GuiContextInner for MockContext {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Vst3
        }

        unsafe fn raw_begin_set_parameter(&self, param: ParamPtr) {
            self.push(format!("begin {}", param.name()));
        }

        unsafe fn raw_set_parameter_normalized(&self, param: ParamPtr, normalized: f32) {
            self.push(format!("set {} {normalized:.4}", param.name()));
            param._internal_set_normalized_value(normalized);
        }

        unsafe fn raw_end_set_parameter(&self, param: ParamPtr) {
            self.push(format!("end {}", param.name()));
        }

        fn get_state(&self) -> PluginState {
            unimplemented!("the editor never reads plugin state")
        }

        fn set_state(&self, _state: PluginState) {
            unimplemented!("the editor never writes plugin state")
        }

        fn request_restart(&self) {
            unimplemented!("the editor never restarts the plugin")
        }
    }

    /// The window without a window: egui runs, nothing is shown.
    struct Rig {
        ctx: egui::Context,
        app: SpatializerApp,
        host: Arc<MockContext>,
        time: f64,
        size: Vec2,
        modifiers: Modifiers,
        /// Names of the parameters touched so far.
        touched: BTreeSet<String>,
        /// The last picture.
        shapes: Vec<ClippedShape>,
    }

    impl Rig {
        fn new(size: Vec2, mono: bool) -> Self {
            let (params, shared) = (Arc::new(SpatializerParams::default()), Arc::new(EditorShared::default()));
            shared.set_mono_input(mono);
            let host = Arc::new(MockContext::default());
            let mut app = SpatializerApp::new(params, shared);
            app.context = Some(GuiContext::new(host.clone()));
            let ctx = egui::Context::default();
            Tokens::dark().install(&ctx);
            let mut rig = Self { ctx, app, host, time: 0.0, size, modifiers: Modifiers::NONE, touched: BTreeSet::new(), shapes: vec![] };
            rig.frame(vec![]);
            rig.frame(vec![]);
            rig
        }

        fn frame(&mut self, mut events: Vec<Event>) {
            self.time += 1.0 / 60.0;
            events.insert(0, Event::ModifiersChanged(self.modifiers));
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.app.draw(ui));
            self.shapes = std::mem::take(&mut output.shapes);
            output.drop_without_applying_deltas();
        }

        /// All text in the last picture, from the shape number `first` on.
        fn texts(&self, first: usize) -> Vec<String> {
            fn collect(shape: &Shape, found: &mut Vec<String>) {
                match shape {
                    Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, found)),
                    Shape::Text(t) => found.push(t.galley.text().to_owned()),
                    _ => {}
                }
            }
            let mut found = vec![];
            self.shapes[first..].iter().for_each(|s| collect(&s.shape, &mut found));
            found
        }

        fn window(&self) -> Rect {
            Rect::from_min_size(Pos2::ZERO, self.size)
        }

        fn layer(&self, order: Order) -> Option<LayerId> {
            self.ctx.memory(|m| m.areas().visible_layer_ids().iter().find(|l| l.order == order).copied())
        }

        /// The explanation in view, line by line, and where it is.
        fn tooltip(&self) -> Option<(Vec<String>, Rect)> {
            let area = AreaState::load(&self.ctx, self.layer(Order::Tooltip)?.id)?.rect();
            // It is drawn last, beginning with its frame.
            let frame = |s: &ClippedShape| s.shape.visual_bounding_rect().contains_rect(area.shrink(2.0)) && s.clip_rect.contains_rect(area);
            let first = self.shapes.iter().rposition(frame)?;
            let lines = self.texts(first).into_iter().map(|t| t.replace('\u{a0}', " "));
            Some((lines.collect(), area))
        }

        /// Move the mouse to `at` and let it rest for as long as an explanation takes to appear.
        fn hover(&mut self, at: Pos2) -> Option<(Vec<String>, Rect)> {
            self.time += 1.0;
            self.frame(vec![Event::PointerMoved(at)]);
            (0..if self.app.help { 3 } else { 40 }).for_each(|_| self.frame(vec![]));
            self.tooltip()
        }

        /// Everything in a layer that reacts to a click or a drag.
        fn controls(&self, layer: LayerId) -> Vec<Rect> {
            self.ctx.viewport(|v| v.prev_pass.widgets.get_layer(layer).filter(|w| w.sense.interactive()).map(|w| w.rect).collect())
        }

        /// The halves of the A/B button.
        fn compare(&self) -> [Pos2; 2] {
            let button = |label: &str| {
                let found = self.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect().center()),
                    _ => None,
                });
                found.expect(label)
            };
            ["A  Raw", "B  Processed"].map(button)
        }

        fn layout(&self) -> Layout {
            Layout::new(Rect::from_min_size(Pos2::ZERO, self.size), &Tokens::get(&self.ctx))
        }

        fn button(&self, pos: Pos2, pressed: bool) -> Event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: self.modifiers }
        }

        /// Press at the first point, visit the others, release. Returns the parameters that changed, after checking
        /// that each was announced and finished exactly once and that nothing else was touched.
        fn drag(&mut self, points: &[Pos2]) -> Vec<String> {
            self.time += 1.0; // never a double click with what came before
            self.frame(vec![Event::PointerMoved(points[0])]);
            self.frame(vec![self.button(points[0], true)]);
            for p in &points[1..] {
                self.frame(vec![Event::PointerMoved(*p)]);
            }
            self.frame(vec![self.button(points[points.len() - 1], false)]);
            self.frame(vec![]);
            self.gestures()
        }

        fn click(&mut self, at: Pos2) -> Vec<String> {
            self.drag(&[at])
        }

        fn gestures(&mut self) -> Vec<String> {
            let events = std::mem::take(&mut *self.host.events.lock().unwrap());
            let names = |kind: &str| -> Vec<String> { events.iter().filter_map(|e| e.strip_prefix(kind)).map(str::to_owned).collect() };
            let (begun, ended) = (names("begin "), names("end "));
            assert_eq!(BTreeSet::from_iter(&begun), BTreeSet::from_iter(&ended), "unbalanced: {events:?}");
            assert_eq!(begun.len(), ended.len(), "unbalanced: {events:?}");
            for set in names("set ") {
                assert!(begun.iter().any(|b| set.starts_with(b.as_str())), "change without a gesture: {events:?}");
            }
            self.touched.extend(begun.iter().cloned());
            begun
        }

        fn value(&self, name: &str) -> f32 {
            let map = self.app.params.param_map();
            let found = map.iter().find(|(_, p, _)| unsafe { p.name() } == name).expect(name);
            unsafe { found.1.unmodulated_plain_value() }
        }

        /// Point on the disc: degrees to the left of the front, fraction of the radius.
        fn on_pad(&self, azimuth: f32, fraction: f32) -> Pos2 {
            let pad = self.layout().pad;
            let (c, r) = PositionPad::disc(&Tokens::get(&self.ctx), pad.min, pad.width());
            let a = azimuth.to_radians();
            c - vec2(a.sin(), a.cos()) * (fraction * r)
        }
    }

    const DEFAULT: Vec2 = vec2(WIDTH as f32, HEIGHT as f32);

    #[test]
    fn everything_fits_at_every_size() {
        let tokens = Tokens::dark();
        for size in [[700.0, 460.0], [WIDTH as f32, HEIGHT as f32], [700.0, 1200.0], [1800.0, 460.0], [1240.0, 800.0], [2400.0, 1400.0]] {
            let window = Rect::from_min_size(Pos2::ZERO, size.into());
            let l = Layout::new(window, &tokens);
            let displays = [l.header, l.pad, l.strip, l.views, l.scope, l.trace, l.meters, l.limiter, l.panel];
            let groups = [l.source, l.room, l.output];
            for (parts, outer) in [(&displays[..], window), (&groups[..], l.panel)] {
                for (n, a) in parts.iter().enumerate() {
                    assert!(outer.contains_rect(*a) && a.width() > 35.0 && a.height() >= 20.0, "{size:?}: part {n} is {a:?}");
                    for (m, b) in parts.iter().enumerate().skip(n + 1) {
                        let overlap = a.intersect(*b);
                        assert!(overlap.width() <= 0.01 || overlap.height() <= 0.01, "{size:?}: parts {n} and {m} overlap by {overlap:?}");
                    }
                }
            }
        }
        // A host that ignores the limits must not bring the plugin down.
        for size in [[1.0, 1.0], [300.0, 200.0]] {
            Rig::new(size.into(), false).frame(vec![]);
        }
    }

    #[test]
    fn the_pad_sets_direction_and_distance() {
        let mut rig = Rig::new(DEFAULT, false);
        assert_eq!(rig.click(rig.on_pad(90.0, 0.8)), ["Azimuth", "Distance"]);
        assert!((rig.value("Azimuth") - 90.0).abs() < 0.5);
        let near = rig.value("Distance");
        rig.click(rig.on_pad(-135.0, 0.95));
        assert!((rig.value("Azimuth") + 135.0).abs() < 0.5 && rig.value("Distance") > near);
        // Released where it was pressed: whatever is under the pointer is where the source is drawn.
        for fraction in [0.3, 0.5, 0.7, 0.9, 1.0] {
            rig.click(rig.on_pad(20.0, fraction));
            let shown = rig.app.params.distance.preview_normalized(rig.value("Distance"));
            let pad = rig.layout().pad;
            let (_, r) = PositionPad::disc(&Tokens::get(&rig.ctx), pad.min, pad.width());
            let inner = Tokens::dark().space(3.6);
            assert!(((inner + (r - inner) * shown) / r - fraction).abs() < 0.01, "clicked {fraction}, drawn elsewhere");
        }
        // The wheel turns the source around the head and leaves the distance alone.
        let distance = rig.value("Distance");
        let turned = [Modifiers::NONE, Modifiers::SHIFT].map(|modifiers| {
            rig.modifiers = modifiers;
            let before = rig.value("Azimuth");
            for _ in 0..5 {
                let delta = vec2(0.0, 30.0);
                rig.frame(vec![Event::MouseWheel { unit: MouseWheelUnit::Point, delta, phase: TouchPhase::Move, modifiers }]);
            }
            (0..60).for_each(|_| rig.frame(vec![])); // egui spreads a turn of the wheel over several pictures
            assert!(rig.gestures().iter().all(|n| n == "Azimuth"));
            rig.value("Azimuth") - before
        });
        assert!((turned[0] - 7.5).abs() < 0.1 && (turned[1] - 0.75).abs() < 0.05, "{turned:?}");
        assert_eq!(rig.value("Distance"), distance);
    }

    #[test]
    fn the_channel_markers_set_the_width() {
        let mut rig = Rig::new(DEFAULT, false);
        rig.click(rig.on_pad(40.0, 0.7));
        let (azimuth, distance) = (rig.value("Azimuth"), rig.value("Distance"));
        // L sits 30° further left, R 30° further right; both open and close the pair evenly.
        for (from, to, width) in [(70.0, 85.0, 90.0), (-5.0, -50.0, 180.0), (-50.0, 30.0, 20.0)] {
            let path = [0.0, 0.3, 0.6, 1.0].map(|t| rig.on_pad(from + t * (to - from), 0.7));
            assert_eq!(rig.drag(&path), ["Stereo Width"]);
            assert!((rig.value("Stereo Width") - width).abs() < 1.0, "{} instead of {width}", rig.value("Stereo Width"));
        }
        // Past the centre the pair closes, past the opposite side it stays open.
        let path = [30.0, 60.0, 90.0].map(|a| rig.on_pad(a, 0.7));
        rig.drag(&path);
        assert_eq!(rig.value("Stereo Width"), 0.0);
        assert_eq!((rig.value("Azimuth"), rig.value("Distance")), (azimuth, distance));

        // On a mono track there is nothing to spread: the same places move the source.
        let mut rig = Rig::new(DEFAULT, true);
        let path = [30.0, 60.0].map(|a| rig.on_pad(a, 0.5));
        assert_eq!(rig.drag(&path), ["Azimuth", "Distance"]);
    }

    #[test]
    fn shift_moves_slowly_and_alt_snaps() {
        let mut rig = Rig::new(DEFAULT, true);
        rig.click(rig.on_pad(0.0, 0.7));
        rig.modifiers = Modifiers::SHIFT;
        let path: Vec<Pos2> = (0..=9).map(|n| rig.on_pad(-90.0 + 10.0 * n as f32, 0.7)).collect();
        rig.drag(&path);
        // 90° around the head become a tenth of that, less the bit egui needs to tell a drag from a click.
        let azimuth = rig.value("Azimuth");
        assert!((7.0..=9.1).contains(&azimuth), "jumped to {azimuth}");
        rig.modifiers = Modifiers::ALT;
        let path = [10.0, 30.0, 52.0].map(|a| rig.on_pad(a, 0.7));
        rig.drag(&path);
        assert!((rig.value("Azimuth") - 45.0).abs() < 1e-3);
        assert!((rig.value("Distance") / 0.25).fract() < 1e-4, "{}", rig.value("Distance"));
    }

    #[test]
    fn every_parameter_can_be_reached() {
        let mut rig = Rig::new(DEFAULT, false);
        let l = rig.layout();
        let unit = Tokens::dark().space;
        rig.click(rig.on_pad(30.0, 0.8));
        rig.click(l.strip.center() + vec2(1.0, -60.0));
        assert!(rig.value("Elevation") > 20.0);

        // The second and third row of each group; sliders react at any point of their row.
        let rows = |group: Rect| [group.top() + 5.5 * unit, group.top() + 10.5 * unit];
        for (group, names) in [(l.source, ["Distance", "Stereo Width"]), (l.output, ["Gain", "Limiter"])] {
            for (y, name) in rows(group).into_iter().zip(names) {
                let before = rig.value(name);
                assert_eq!(rig.click(pos2(group.right() - 1.5 * unit, y)), [name]);
                assert_ne!(rig.value(name), before);
            }
        }
        let [y1, y2] = rows(l.room);
        let across = |n: f32| l.room.left() + n * l.room.width();
        for (x, name) in [(0.2, "Room Level"), (0.5, "Room Size"), (0.95, "Room Decay")] {
            assert_eq!(rig.click(pos2(across(x), y2)), [name]);
        }
        assert_eq!(rig.click(pos2(across(0.9), y1 - 0.5 * unit)), ["Room"]);
        assert_eq!(rig.app.params.room.value(), RoomChoice::Hall);
        assert_eq!(rig.click(pos2(across(0.05), y1 - 0.5 * unit)), ["Room"]);
        assert_eq!(rig.app.params.room.value(), RoomChoice::Off);
        assert!(rig.click(pos2(across(0.2), y2)).is_empty(), "the level of no room");
        for (group, name) in [(l.source, "Doppler"), (l.output, "Mix Mode")] {
            assert_eq!(rig.click(group.right_top() + vec2(-10.0, unit)), [name]);
        }

        // The raw input and back, whichever half is clicked.
        let [a, b] = rig.compare();
        for (at, raw) in [(a, 1.0), (b, 0.0), (b, 1.0), (b, 0.0), (a, 1.0), (a, 0.0)] {
            assert_eq!(rig.click(at), ["Bypass"]);
            assert_eq!(rig.value("Bypass"), raw);
        }

        // The rest is behind the button at the top right.
        assert!(rig.click(l.header.right_center() - vec2(20.0, 0.0)).is_empty());
        let mut seen = BTreeSet::new();
        for y in 0..34 {
            for x in [0.15, 0.85] {
                let at = pos2(l.header.right() - 34.0 * unit * (1.0 - x), l.header.bottom() + (1.0 + y as f32 * 1.1) * unit);
                seen.extend(rig.click(at));
            }
        }
        let expected = ["Cue Contrast", "Ear Size", "Ears", "Head Pitch", "Head Roll", "Head Size", "Head Yaw"];
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), expected);

        // Whatever happens beside the pop-up only closes it, on its own button too.
        let button = l.header.right_center() - vec2(20.0, 0.0);
        let path = [-60.0, -80.0].map(|a| rig.on_pad(a, 0.6));
        for outside in [&path[..1], &path[..], &[button]] {
            assert!(Popup::is_any_open(&rig.ctx));
            assert!(rig.drag(outside).is_empty());
            assert!(!Popup::is_any_open(&rig.ctx));
            assert_eq!(rig.drag(&path), ["Azimuth", "Distance"]);
            rig.click(button);
        }
        rig.click(button);

        // A tooltip is no pop-up: the control under it still works.
        let at = pos2(l.source.center().x, y1);
        rig.frame(vec![Event::PointerMoved(at)]);
        (0..90).for_each(|_| rig.frame(vec![]));
        assert!(rig.ctx.memory(|m| m.areas().visible_layer_ids().iter().any(|l| l.order == egui::Order::Tooltip)));
        assert_eq!(rig.click(at), ["Distance"]);

        let all: BTreeSet<String> = rig.app.params.param_map().iter().map(|(_, p, _)| unsafe { p.name() }.to_owned()).collect();
        assert_eq!(rig.touched, all);
    }

    #[test]
    fn the_scope_shows_what_the_audio_thread_sends() {
        let mut rig = Rig::new(DEFAULT, false);
        assert!(!rig.app.image.is_moving() && rig.app.past[0].at(0.0) == 0.0);
        let tap = rig.app.shared.tap.clone();
        let tone = |n: usize, k: f32| k * (n as f32 * 0.05).sin();
        for frame in 0..60 {
            let block = |k: f32| (0..800).map(|n| tone(frame * 800 + n, k)).collect::<Vec<_>>();
            tap.write([&block(0.5), &block(0.1)], [&block(0.4), &block(-0.4)]);
            rig.frame(vec![]);
        }
        let image = &rig.app.image;
        assert!(image.is_moving() && image.correlation().unwrap() < -0.99);
        assert!((image.peaks()[1].hold - 0.4).abs() < 0.01);
        let [l, r] = [0, 1].map(|n| rig.app.past[n].at(0.0));
        assert!((l - 0.5).abs() < 0.02 && (r - 0.1).abs() < 0.01, "{l} {r}");
        // The room is lit by what has just been played, and goes dark after it.
        assert_eq!(rig.app.room_view.echoes.len() % 2, 0);
        assert!(rig.app.room_view.echoes.iter().any(|e| e.level > 0.5));
        for _ in 0..180 {
            rig.frame(vec![]);
        }
        assert!(rig.app.room_view.echoes.iter().all(|e| e.level == 0.0) && rig.app.image.correlation().is_none());
    }

    /// dB from the top to the end of the limiter's bar, and to the line that marks the most of the last second, read
    /// from the picture itself.
    fn drawn_limiting(rig: &Rig) -> [f32; 2] {
        let column = rig.layout().limiter;
        let palette = Tokens::dark().palette;
        let rects = || rig.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Rect(r) if column.contains_rect(r.rect) => Some((r.rect, r.fill)),
            _ => None,
        });
        let track = rects().map(|r| r.0).max_by(|a, b| a.height().total_cmp(&b.height())).unwrap();
        let end = |fill| rects().find(|r| r.1 == fill).map_or(0.0, |r| (r.0.bottom() - track.top()) / track.height() * 15.0);
        [end(palette.accent), end(palette.ink)]
    }

    #[test]
    fn the_limiter_bar_follows_the_limiter() {
        let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.06);
        for size in [DEFAULT, SMALLEST] {
            let mut rig = Rig::new(size, false);
            assert_eq!(drawn_limiting(&rig), [0.0, 0.0]);
            // Two blocks of audio between two pictures: the lower gain counts.
            rig.app.shared.limited(0.7);
            rig.app.shared.limited(0.9);
            rig.frame(vec![]);
            assert!(near(drawn_limiting(&rig), [3.1, 3.1]), "{:?}", drawn_limiting(&rig));
            // With large host buffers there are pictures without news in between. The bar waits and does not flicker.
            for _ in 0..10 {
                rig.app.shared.limited(0.794);
                for _ in 0..5 {
                    rig.frame(vec![]);
                    assert!(near(drawn_limiting(&rig), [2.0, 3.1]), "{:?}", drawn_limiting(&rig));
                }
            }
            // The line and the number stay for a second; everything is gone soon after the audio has stopped.
            assert!(rig.texts(0).iter().any(|t| t == "−3.1 dB"));
            (0..45).for_each(|_| rig.frame(vec![]));
            assert_eq!(drawn_limiting(&rig), [0.0, 0.0]);
            assert!(!rig.texts(0).iter().any(|t| t.starts_with('−') && t.ends_with(" dB") && t != "−∞ dB" && t != "−6 dB"));
            // More than the scale has room for fills it.
            rig.app.shared.limited(0.01);
            rig.frame(vec![]);
            assert!(near(drawn_limiting(&rig), [15.0, 15.0]));
            // Switched off it has nothing to show.
            set_once(&rig.app.context.clone().unwrap().param_setter(), &rig.app.params.limiter, false);
            rig.app.shared.limited(0.5);
            rig.frame(vec![]);
            assert_eq!(drawn_limiting(&rig), [0.0, 0.0]);
        }
    }

    /// The middle of the padlock.
    fn lock(rig: &Rig) -> Pos2 {
        let source = rig.layout().source;
        let small = |r: &Rect| source.contains_rect(*r) && (r.width() - 20.0).abs() < 0.1 && (r.height() - 20.0).abs() < 0.1;
        rig.controls(LayerId::background()).into_iter().find(small).expect("no lock").center()
    }

    #[test]
    fn the_lock_keeps_the_distance() {
        for (size, mono) in [(DEFAULT, false), (SMALLEST, true)] {
            let mut rig = Rig::new(size, mono);
            rig.click(rig.on_pad(20.0, 0.6));
            let distance = rig.value("Distance");
            let at = lock(&rig);
            // It is a setting of the window and no parameter, and dragging on it does not reach the slider below.
            assert!(rig.click(at).is_empty() && rig.app.params.distance_lock.load(Ordering::Relaxed));
            assert!(rig.drag(&[at, at + vec2(40.0, 0.0), at + vec2(80.0, 0.0)]).is_empty());
            assert!(rig.app.params.distance_lock.load(Ordering::Relaxed));

            // Whatever is done on the pad changes the direction only: click, drag, Shift, Alt, double click.
            assert_eq!(rig.click(rig.on_pad(-60.0, 0.95)), ["Azimuth"]);
            assert!((rig.value("Azimuth") + 60.0).abs() < 0.5);
            let path = [(-60.0, 0.6), (0.0, 0.3), (90.0, 1.0), (135.0, 0.8)].map(|(a, r)| rig.on_pad(a, r));
            for modifiers in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT] {
                rig.modifiers = modifiers;
                assert_eq!(rig.drag(&path), ["Azimuth"], "{modifiers:?}");
            }
            assert_eq!(rig.value("Azimuth"), 135.0);
            rig.modifiers = Modifiers::COMMAND;
            assert_eq!(rig.click(rig.on_pad(170.0, 0.4)), ["Azimuth"]);
            rig.modifiers = Modifiers::NONE;
            assert_eq!((rig.value("Azimuth"), rig.value("Distance")), (0.0, distance));

            // The slider is still there to set it on purpose, and the source is drawn where it says.
            let row = rig.layout().source;
            assert_eq!(rig.click(pos2(row.right() - 20.0, at.y + 18.0)), ["Distance"]);
            let distance = rig.value("Distance");
            assert_eq!(rig.click(rig.on_pad(45.0, 0.3)), ["Azimuth"]);
            assert_eq!(rig.value("Distance"), distance);

            // Open again, both change.
            assert!(rig.click(at).is_empty());
            assert_eq!(rig.click(rig.on_pad(10.0, 0.5)), ["Azimuth", "Distance"]);
            assert_ne!(rig.value("Distance"), distance);
        }
    }

    #[test]
    fn a_lock_in_the_middle_of_a_drag_waits_for_the_next() {
        for locked in [false, true] {
            let mut rig = Rig::new(DEFAULT, false);
            let lock = |rig: &Rig, on| rig.app.params.distance_lock.store(on, Ordering::Relaxed);
            lock(&rig, locked);
            let path = [0.0, 20.0, 40.0, 60.0].map(|a| rig.on_pad(a, 0.5 + 0.005 * a));
            rig.frame(vec![Event::PointerMoved(path[0])]);
            rig.frame(vec![rig.button(path[0], true)]);
            rig.frame(vec![Event::PointerMoved(path[1])]);
            // The host loads a session.
            lock(&rig, !locked);
            rig.frame(vec![Event::PointerMoved(path[2])]);
            rig.frame(vec![Event::PointerMoved(path[3])]);
            rig.frame(vec![rig.button(path[3], false)]);
            let expected: &[&str] = if locked { &["Azimuth"] } else { &["Azimuth", "Distance"] };
            assert_eq!(rig.gestures(), expected);
        }
    }

    #[test]
    fn the_lock_is_saved_with_the_session() {
        let locked = |p: &SpatializerParams| p.distance_lock.load(Ordering::Relaxed);
        let (saved, loaded) = (SpatializerParams::default(), SpatializerParams::default());
        assert!(!locked(&saved));
        saved.distance_lock.store(true, Ordering::Relaxed);
        let fields = saved.serialize_fields();
        assert_eq!(fields.keys().collect::<Vec<_>>(), ["distance_lock"]);
        loaded.deserialize_fields(&fields);
        assert!(locked(&loaded));
        // Sessions from before there was a lock.
        let old = SpatializerParams::default();
        old.deserialize_fields(&Default::default());
        assert!(!locked(&old));
    }

    #[test]
    fn it_is_plain_to_see_that_the_raw_input_plays() {
        let mut rig = Rig::new(DEFAULT, false);
        let [a, b] = rig.compare();
        let play = |rig: &mut Rig| {
            let block = [0.5; 800];
            rig.app.shared.tap.write([&block, &block], [&block, &block]);
            rig.app.shared.limited(0.7);
            rig.frame(vec![]);
        };
        let lit = |rig: &Rig| rig.app.room_view.echoes.iter().any(|e| e.level > 0.0);
        let says = |rig: &Rig, what: &str| rig.texts(0).iter().any(|t| t == what);
        (0..60).for_each(|_| play(&mut rig));
        assert!(drawn_limiting(&rig)[0] > 3.0);
        assert!(lit(&rig) && says(&rig, "−3.1 dB") && says(&rig, "Stereo to binaural") && !says(&rig, "Raw input"));
        rig.click(a);
        play(&mut rig);
        assert_eq!(drawn_limiting(&rig), [0.0, 0.0]);
        assert!(!lit(&rig) && !says(&rig, "−3.1 dB") && !says(&rig, "Stereo to binaural") && says(&rig, "Raw input"));
        // The settings can still be changed.
        assert_eq!(rig.click(rig.on_pad(40.0, 0.6)), ["Azimuth", "Distance"]);
        rig.click(b);
        play(&mut rig);
        assert!(lit(&rig) && says(&rig, "−3.1 dB") && !says(&rig, "Raw input"));
    }

    const SMALLEST: Vec2 = vec2(MIN_SIZE.width, MIN_SIZE.height);

    #[test]
    fn every_control_is_explained() {
        for (size, mono, full) in [(DEFAULT, false, true), (DEFAULT, true, false), (SMALLEST, false, false), (SMALLEST, true, true)] {
            let mut rig = Rig::new(size, mono);
            rig.app.help = full;
            let l = rig.layout();
            let mut titles = BTreeSet::new();
            for panel in [false, true] {
                if panel {
                    rig.click(l.header.right_center() - vec2(20.0, 0.0));
                }
                let layer = if panel { rig.layer(Order::Foreground).unwrap() } else { LayerId::background() };
                let group = AreaState::load(&rig.ctx, layer.id).map(|a| a.rect()).filter(|_| panel);
                let mut controls = rig.controls(layer);
                // The pop-up itself also reacts to clicks: they do not close it.
                controls.retain(|c| !group.is_some_and(|g| c.contains_rect(g.shrink(1.0))));
                assert!(controls.len() >= if panel { 8 } else { 20 }, "{} controls", controls.len());
                for at in controls {
                    let Some((lines, area)) = rig.hover(at.center()) else { panic!("nothing is said about {at:?}, panel {panel}, mono {mono}") };
                    assert!(rig.window().contains_rect(area), "{lines:?} at {area:?} does not fit");
                    assert_eq!(lines.len() > 1, full, "{lines:?}");
                    if !full {
                        continue;
                    }
                    // Beside the group: what you may want to use next stays in view.
                    let groups = [l.panel, l.pad.union(l.strip), l.scope.union(l.trace).union(l.limiter)];
                    let own = group.or(groups.into_iter().find(|g| g.contains(at.center()))).unwrap_or(at);
                    assert!(!own.shrink(1.0).intersects(area), "{lines:?} at {area:?} covers {own:?}");
                    // It is about what a click really changes.
                    let touched = rig.click(at.center());
                    match &touched[..] {
                        [name] if !["Room", "Ears", "Bypass"].contains(&name.as_str()) => assert_eq!(*name, lines[0]),
                        _ => {}
                    }
                    titles.insert(lines[0].clone());
                    // Undo what changes the window for the next one.
                    if Popup::is_any_open(&rig.ctx) != panel {
                        rig.click(l.header.right_center() - vec2(20.0, 0.0));
                    }
                    rig.app.help = full;
                    let context = rig.app.context.clone().unwrap();
                    set_once(&context.param_setter(), &rig.app.params.room, RoomChoice::Studio);
                    set_once(&context.param_setter(), &rig.app.params.bypass, false);
                    rig.app.params.distance_lock.store(false, Ordering::Relaxed);
                    rig.frame(vec![]);
                    rig.gestures();
                }
            }
            if full {
                let all = rig.app.params.param_map();
                let shown_as = |name: &str| match name {
                    "Azimuth" => "You",
                    "Room" => "Studio",
                    "Ears" => "Average human",
                    "Bypass" => "A: raw input",
                    _ => "",
                };
                for (_, param, _) in &all {
                    let name = unsafe { param.name() };
                    assert!(titles.contains(name) || titles.contains(shown_as(name)), "{name} is missing from {titles:?}");
                }
            }
        }
    }

    #[test]
    fn everything_on_the_pad_is_explained() {
        for full in [false, true] {
            for (mono, locked) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut rig = Rig::new(DEFAULT, mono);
                rig.app.help = full;
                rig.app.params.distance_lock.store(locked, Ordering::Relaxed);
                let set = |rig: &Rig, param: &FloatParam, value: f32| set_once(&rig.app.context.clone().unwrap().param_setter(), param, value);
                // A place where nothing overlaps.
                set(&rig, &rig.app.params.azimuth, 25.0);
                set(&rig, &rig.app.params.width, 90.0);
                rig.frame(vec![]);
                let pad = rig.layout().pad;
                let (c, radius) = PositionPad::disc(&Tokens::get(&rig.ctx), pad.min, pad.width());
                let place = |azimuth: f32, metres: f32| {
                    let inner = Tokens::dark().space(3.6);
                    let a = azimuth.to_radians();
                    c - vec2(a.sin(), a.cos()) * (inner + (radius - inner) * rig.app.params.distance.preview_normalized(metres))
                };
                let echo = rig.app.room_view.echoes.iter().max_by(|a, b| a.distance.total_cmp(&b.distance)).unwrap();
                let front_wall = rig.app.room_view.walls[0];
                let mut parts = vec![
                    (PadPart::Source, place(25.0, 1.5)),
                    (PadPart::Head, c),
                    (PadPart::Echo, place(echo.azimuth, echo.distance)),
                    (PadPart::Walls, place(0.0, front_wall)),
                    (PadPart::Readout, pad.left_bottom() + vec2(20.0, -6.0)),
                    (PadPart::Floor, place(160.0, 0.6)),
                    (PadPart::Floor, pad.min + vec2(4.0, 4.0)),
                ];
                if !mono {
                    parts.extend([(PadPart::Left, place(70.0, 1.5)), (PadPart::Right, place(-20.0, 1.5)), (PadPart::Spread, place(47.0, 1.5))]);
                }
                for (part, at) in parts {
                    let about = help::pad(part, mono, locked);
                    let Some((lines, area)) = rig.hover(at) else { panic!("nothing is said about {part:?}, help {full}, mono {mono}") };
                    let expected: Vec<&str> = [about.name, about.what, about.effect, about.mouse].into_iter().filter(|t| !t.is_empty()).collect();
                    assert_eq!(lines, if full { expected } else { vec![about.what] }, "{part:?}, mono {mono}");
                    assert!(rig.window().contains_rect(area) && !area.contains(at), "{part:?} is covered");
                }
            }
        }
    }

    #[test]
    fn displays_and_headings_are_explained() {
        let mut rig = Rig::new(SMALLEST, false);
        rig.app.help = true;
        let l = rig.layout();
        let unit = Tokens::dark().space;
        let heading = |group: Rect| group.left_top() + vec2(10.0, unit);
        for (at, title) in [
            (l.header.left_center() + vec2(20.0, 0.0), "Stereo to binaural"),
            (l.scope.center(), "Samples"),
            (l.trace.center(), "Correlation"),
            (l.meters.center(), "Meters"),
            (l.limiter.center(), "Limiter meter"),
            (pos2(l.meters.right() - 10.0, l.views.center().y), "Peak"),
            (heading(l.source), "Source"),
            (heading(l.room), "Room"),
            (heading(l.output), "Output"),
        ] {
            assert_eq!(rig.hover(at).expect(title).0[0], title);
        }
        for (n, (view, title)) in ScopeView::ALL.into_iter().enumerate() {
            rig.click(l.views.left_center() + vec2((n as f32 + 0.5) * l.views.width() / 3.0, 0.0));
            assert_eq!(rig.hover(l.scope.center()).unwrap().0[..2], [title, help::view(view).what]);
        }
        // Without a room its sliders say why they do nothing.
        let level = l.room.left_bottom() + vec2(20.0, -10.0);
        assert_eq!(rig.hover(level).unwrap().0[1], help::ROOM_LEVEL.what);
        rig.click(l.room.left_top() + vec2(20.0, 4.0 * unit));
        assert_eq!(rig.app.params.room.value(), RoomChoice::Off);
        assert_eq!(rig.hover(level).unwrap().0[1], help::without_room(help::ROOM_LEVEL).what);
        // So does the limiter's bar without a limiter.
        let says = |rig: &mut Rig| rig.hover(l.limiter.center()).unwrap().0[1].clone();
        assert_eq!(says(&mut rig), help::limiting(true, false).what);
        rig.click(l.output.right_bottom() - vec2(10.0, 10.0));
        assert_eq!(says(&mut rig), help::limiting(false, false).what);
        rig.click(rig.compare()[0]);
        assert_eq!(says(&mut rig), help::limiting(false, true).what);
        assert_eq!(rig.hover(l.header.left_center() + vec2(20.0, 0.0)).unwrap().0[0], "Raw input");
    }

    #[test]
    fn explanations_come_at_the_right_time() {
        let mut rig = Rig::new(DEFAULT, false);
        let (dot, floor) = (rig.on_pad(0.0, 0.0), rig.on_pad(150.0, 0.6));
        let rest = |rig: &mut Rig, frames: usize| {
            (0..frames).for_each(|_| rig.frame(vec![]));
            rig.tooltip().is_some()
        };
        // Without help only after a moment of rest, and gone as soon as the mouse moves on over the pad.
        rig.frame(vec![Event::PointerMoved(floor)]);
        assert!(!rest(&mut rig, 20) && rest(&mut rig, 20));
        rig.frame(vec![Event::PointerMoved(floor + vec2(3.0, 0.0))]);
        assert!(!rest(&mut rig, 1) && !rest(&mut rig, 20) && rest(&mut rig, 20));
        // The switch is next to the listener button; with it everything comes at once.
        let help_switch = rig.controls(LayerId::background()).into_iter().find(|r| (r.width() - 64.0).abs() < 0.1 && r.top() < 30.0).unwrap();
        assert!(rig.click(help_switch.center()).is_empty() && rig.app.help);
        rest(&mut rig, 10);
        rig.frame(vec![Event::PointerMoved(dot)]);
        assert!(rest(&mut rig, 2));
        // Nothing gets in the way of a drag, neither with help nor without.
        for full in [true, false] {
            let mut rig = Rig::new(DEFAULT, false);
            rig.app.help = full;
            let at = rig.on_pad(0.0, 0.5);
            assert!(rig.hover(at).is_some());
            rig.frame(vec![rig.button(at, true)]);
            for n in 0..60 {
                rig.frame(vec![Event::PointerMoved(rig.on_pad(0.5 * n as f32, 0.5))]);
                assert!(rig.tooltip().is_none() || n < 1, "in the way after {n} pictures, help {full}");
            }
            rig.frame(vec![rig.button(rig.on_pad(30.0, 0.5), false)]);
            assert_eq!(rig.gestures(), ["Azimuth", "Distance"]);
        }
    }

    #[test]
    fn all_views_draw() {
        for mono in [false, true] {
            let mut rig = Rig::new(vec2(700.0, 460.0), mono);
            let views = rig.layout().views;
            for (n, (view, _)) in ScopeView::ALL.into_iter().enumerate().rev() {
                assert!(rig.click(views.left_center() + vec2((n as f32 + 0.5) * views.width() / 3.0, 0.0)).is_empty());
                assert_eq!(rig.app.view, view);
                let noise = |seed: u32| (0..800u32).map(|n| ((n ^ seed).wrapping_mul(2_654_435_761) >> 8) as f32 / (1 << 24) as f32 - 0.5).collect::<Vec<_>>();
                rig.app.shared.tap.write([&noise(1), &noise(1)], [&noise(2), &noise(77)]);
                rig.frame(vec![]);
            }
        }
    }
}
