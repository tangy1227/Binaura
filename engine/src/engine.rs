//! The renderer: smooths the controls, places every path (direct sound, reflections, reverberation)
//! around the head and convolves them all in one shared overlap-save loop.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::delay::{DelayLine, Sinc, MIN_DELAY};
use crate::hrtf::{HrtfOptions, HrtfSet};
use crate::late::{directions, Late, LINES};
use crate::nearfield::NearField;
use crate::room::{norm, Room, RoomConfig, RoomKind, Shelf, IMAGES, SPEED_OF_SOUND};

const PATHS: usize = 1 + IMAGES;
/// Reflections are re-aimed in turn, one group per hop.
const GROUPS: usize = 4;
/// The loudness (as a power, relative to the input) that the direct sound approaches near the head, on average
/// over all directions. Far away it falls by 6 dB per doubling of the distance; without a limit it would be
/// 14 dB above the input at 0.2 m, and finished music has no headroom for that. With this value the loudest
/// direction, beside the head, ends just below the input. Everything else about a close source, and the
/// differences between directions, are left as they are.
const CLOSEST: f32 = 0.65;
/// The band in which music has most of its loudness (Hz).
const LOUD_BAND: (f32, f32) = (100.0, 5000.0);
/// Mix mode takes the bass out of the room below this frequency (Hz). Down there a few strong reflections
/// interfere with the direct sound and colour it.
const MIX_ROOM_CORNER: f32 = 300.0;

/// Everything a host can automate. Angles in degrees; azimuth is positive to the left (SOFA).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub azimuth: f32,
    pub elevation: f32,
    /// Metres.
    pub distance: f32,
    /// Angle between the two halves of a stereo input.
    pub width: f32,
    pub room: RoomConfig,
    /// Gain on reflections and reverberation; 1 is what the room would physically do.
    pub room_level: f32,
    /// Listener's head size relative to the data set (scales the interaural delay).
    pub head_size: f32,
    pub head_yaw: f32,
    pub head_pitch: f32,
    pub head_roll: f32,
    pub doppler: bool,
    /// Mix mode: the direct sound keeps its tone in every direction and survives a mono sum, at the price
    /// of height and front/back. Reflections and reverberation stay three-dimensional but lose their bass.
    pub mix: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            azimuth: 0.0,
            elevation: 0.0,
            distance: 1.5,
            width: 60.0,
            room: RoomConfig { kind: RoomKind::Studio, size: 1.0, decay: 1.0 },
            room_level: 1.0,
            head_size: 1.0,
            head_yaw: 0.0,
            head_pitch: 0.0,
            head_roll: 0.0,
            doppler: false,
            mix: false,
        }
    }
}

/// Continuous controls after smoothing: azimuth, elevation, ln(distance), width, head size, yaw, pitch, roll.
const CONTROLS: usize = 8;
const WRAPS: [bool; CONTROLS] = [true, false, false, false, false, true, false, true];
const SNAP: [f32; CONTROLS] = [0.02, 0.02, 5e-4, 0.02, 5e-4, 0.02, 0.02, 0.02];

struct Pose {
    value: [f32; CONTROLS],
    inner: [f32; CONTROLS],
}

impl Pose {
    fn targets(s: &Settings) -> [f32; CONTROLS] {
        [s.azimuth, s.elevation, s.distance.clamp(0.15, 100.0).ln(), s.width, s.head_size, s.head_yaw, s.head_pitch, s.head_roll]
    }

    /// Two cascaded one-pole filters: starts and stops without a jerk. Returns whether anything moved.
    fn advance(&mut self, s: &Settings, k: f32) -> bool {
        let wrap = |i: usize, d: f32| if WRAPS[i] { (d + 180.0).rem_euclid(360.0) - 180.0 } else { d };
        let mut moved = false;
        for (i, target) in Self::targets(s).into_iter().enumerate() {
            let (a, b) = (wrap(i, target - self.inner[i]), wrap(i, self.inner[i] - self.value[i]));
            if a == 0.0 && b == 0.0 {
                continue;
            }
            moved = true;
            if a.abs() < SNAP[i] && b.abs() < SNAP[i] {
                self.inner[i] = target;
                self.value[i] = target;
            } else {
                self.inner[i] += k * a;
                self.value[i] += k * wrap(i, self.inner[i] - self.value[i]);
            }
        }
        moved
    }
}

type Ears = [Vec<Complex32>; 2];

/// One arrival at the head.
struct Path {
    history: Vec<f32>,
    current: Ears,
    next: Ears,
    /// Hops left (of `span`) in the fade from `current` to `next`; 0 when at rest.
    fade: usize,
    span: usize,
    /// Geometry changed since the filter was computed.
    pending: bool,
    delay: f32,
    step: f32,
    /// Hops left on the current delay ramp.
    ramp: usize,
    /// Set when the delay changed too much to glide: fade from this old delay instead.
    jump_from: Option<f32>,
    /// Colour and level of a reflection, gliding to `shelf_to` in step with the filter fade.
    shelf: Shelf,
    shelf_to: Shelf,
    shelf_state: f32,
}

pub struct Engine {
    fs: f32,
    hop: usize,
    hrtf: Arc<HrtfSet>,
    near: NearField,
    room: Room,
    late: Late,
    sinc: Sinc,
    pose: Pose,
    smoothing: f32,

    sources: Vec<DelayLine>,
    /// What reflections and reverberation are made from: the same as `sources`, with less bass in mix mode.
    room_feed: Vec<DelayLine>,
    /// Two one-pole low-passes per source, subtracted from the room feed.
    room_bass: Vec<[f32; 2]>,
    /// 0 = full bass in the room, 1 = mix mode; glides.
    lean: f32,
    paths: Vec<Path>,
    late_out: Vec<Vec<f32>>,
    late_history: Vec<Vec<f32>>,
    late_filters: Vec<Ears>,
    /// Filters of a new HRTF set, faded in during the next hop when `late_fade` is set.
    late_next: Vec<Ears>,
    late_fade: bool,
    /// Extra decay of the tail before the direct sound arrives (depends on distance).
    late_gain: f32,
    late_shelf_state: [f32; LINES],
    /// Share of each bin in the loudness of music, adding up to 1.
    loudness: Vec<f32>,
    /// Loudness (as a power) that distance and head give each source's direct sound now, before `level`.
    direct: [f32; 2],
    /// Gain on everything, held back for close sources (see [`CLOSEST`]).
    level: f32,

    active_room: RoomConfig,
    wet: f32,
    turn: usize,
    primed: bool,
    mix: bool,

    input: Vec<Vec<f32>>,
    output: [Vec<f32>; 2],
    fill: usize,

    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    fwd_scratch: Vec<Complex32>,
    inv_scratch: Vec<Complex32>,
    time: Vec<f32>,
    spec: Vec<Complex32>,
    steady: Ears,
    before: Ears,
    after: Ears,
    shape: [Vec<Complex32>; 2],
    flat: Vec<Complex32>,
}

fn ears(bins: usize) -> Ears {
    [vec![Complex32::default(); bins], vec![Complex32::default(); bins]]
}

/// Share of each bin in the loudness of music: that of pink noise within [`LOUD_BAND`].
fn loudness(step: f32, bins: usize) -> Vec<f32> {
    let clamp = |f: f32| f.clamp(LOUD_BAND.0, LOUD_BAND.1);
    let share: Vec<f32> = (0..bins).map(|k| (clamp((k as f32 + 0.5) * step) / clamp((k as f32 - 0.5) * step)).ln()).collect();
    let sum: f32 = share.iter().sum();
    share.iter().map(|s| s / sum).collect()
}

/// Add `x` through a filter moving from `h` towards `next`: `from` and `to` are the positions of the
/// fade (0..1) at the start and end of the hop.
#[inline]
fn accumulate_fade(before: &mut Ears, after: &mut Ears, x: &[Complex32], h: &Ears, next: &Ears, from: f32, to: f32) {
    for e in 0..2 {
        let filters = h[e].iter().zip(&next[e]);
        for (((b, a), x), (h, g)) in before[e].iter_mut().zip(after[e].iter_mut()).zip(x).zip(filters) {
            let (dr, di) = (g.re - h.re, g.im - h.im);
            let (pr, pi) = (h.re + from * dr, h.im + from * di);
            let (qr, qi) = (h.re + to * dr, h.im + to * di);
            b.re += x.re * pr - x.im * pi;
            b.im += x.re * pi + x.im * pr;
            a.re += x.re * qr - x.im * qi;
            a.im += x.re * qi + x.im * qr;
        }
    }
}

/// Multiply `x` with both filters and add to the accumulators.
#[inline]
fn accumulate(acc: &mut Ears, x: &[Complex32], h: &Ears) {
    for (acc, h) in acc.iter_mut().zip(h) {
        for ((a, x), h) in acc.iter_mut().zip(x).zip(h) {
            a.re += x.re * h.re - x.im * h.im;
            a.im += x.re * h.im + x.im * h.re;
        }
    }
}

impl Engine {
    /// Sample rates (Hz) the engine can work at.
    pub const RATES: std::ops::RangeInclusive<f32> = 1_000.0..=768_000.0;

    /// Hop size for a sample rate: 1.3 ms, i.e. 64 samples at 44.1/48 kHz.
    pub fn hop_len(fs: f32) -> usize {
        ((fs / 50_000.0).ceil() as usize).next_power_of_two() * 64
    }

    /// The filter length [`HrtfSet::build`] needs for this sample rate.
    pub fn fft_len(fs: f32) -> usize {
        4 * Self::hop_len(fs)
    }

    /// `channels` is 1 for a single point source, 2 for a stereo input. Allocates and computes filters.
    pub fn new(fs: f32, channels: usize) -> Self {
        let set = HrtfSet::build(fs, Self::fft_len(fs), &HrtfOptions::default());
        Self::with_hrtf(fs, channels, Arc::new(set))
    }

    /// Like [`Engine::new`] with a set built for this rate and [`Engine::fft_len`].
    pub fn with_hrtf(fs: f32, channels: usize, hrtf: Arc<HrtfSet>) -> Self {
        assert!((1..=2).contains(&channels) && Self::RATES.contains(&fs));
        let (hop, n) = (Self::hop_len(fs), Self::fft_len(fs));
        let bins = n / 2 + 1;
        assert_eq!(hrtf.bins(), bins);
        let mut planner = RealFftPlanner::new();
        let (fwd, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
        let path = || Path {
            history: vec![0.0; n],
            current: ears(bins),
            next: ears(bins),
            fade: 0,
            span: 1,
            pending: true,
            delay: MIN_DELAY,
            step: 0.0,
            ramp: 0,
            jump_from: None,
            shelf: Shelf::default(),
            shelf_to: Shelf::default(),
            shelf_state: 0.0,
        };
        let settings = Settings::default();
        let targets = Pose::targets(&settings);
        let mut engine = Self {
            fs,
            hop,
            hrtf,
            near: NearField::new(fs, bins),
            room: Room::new(fs, bins),
            late: Late::new(fs, hop, 0.085),
            sinc: Sinc::new(),
            pose: Pose { value: targets, inner: targets },
            smoothing: 1.0 - (-(hop as f32) / (0.010 * fs)).exp(),
            sources: (0..channels).map(|_| DelayLine::new((0.45 * fs) as usize)).collect(),
            room_feed: (0..channels).map(|_| DelayLine::new((0.45 * fs) as usize)).collect(),
            room_bass: vec![[0.0; 2]; channels],
            lean: 0.0,
            paths: (0..channels * PATHS).map(|_| path()).collect(),
            late_out: vec![vec![0.0; hop]; LINES],
            late_history: vec![vec![0.0; n]; LINES],
            late_filters: (0..LINES).map(|_| ears(bins)).collect(),
            late_next: (0..LINES).map(|_| ears(bins)).collect(),
            late_fade: false,
            late_gain: 1.0,
            late_shelf_state: [0.0; LINES],
            loudness: loudness(fs / n as f32, bins),
            direct: [0.0; 2],
            level: 1.0,
            active_room: settings.room,
            wet: 0.0,
            turn: 0,
            primed: false,
            mix: settings.mix,
            input: vec![vec![0.0; hop]; channels],
            output: [vec![0.0; hop], vec![0.0; hop]],
            fill: 0,
            fwd_scratch: fwd.make_scratch_vec(),
            inv_scratch: inv.make_scratch_vec(),
            fwd,
            inv,
            time: vec![0.0; n],
            spec: vec![Complex32::default(); bins],
            steady: ears(bins),
            before: ears(bins),
            after: ears(bins),
            shape: [vec![Complex32::default(); bins], vec![Complex32::default(); bins]],
            flat: vec![Complex32::new(1.0, 0.0); bins],
        };
        engine.configure_room(settings.room);
        engine.aim_late();
        std::mem::swap(&mut engine.late_filters, &mut engine.late_next);
        engine
    }

    /// Number of input channels.
    pub fn channels(&self) -> usize {
        self.sources.len()
    }

    /// Delay from input to the first arrival at the nearer ear, in samples.
    pub fn latency(&self) -> usize {
        Self::latency_at(self.fs)
    }

    /// [`Engine::latency`] at any sample rate. Nothing else changes it.
    pub fn latency_at(fs: f32) -> usize {
        Self::hop_len(fs) + (MIN_DELAY + HrtfSet::pre_delay(fs)).round() as usize
    }

    /// Longest time the output keeps sounding after the input stops, in samples.
    pub fn tail(&self) -> usize {
        let rt = if self.active_room.kind == RoomKind::Off { 0.0 } else { self.room.rt.iter().fold(0.0f32, |a, b| a.max(*b)) };
        self.latency() + self.paths[0].history.len() + (rt * self.fs) as usize
    }

    /// Swap in another HRTF set (click-free). The old one is handed back so that the caller can drop it
    /// outside the audio thread.
    pub fn set_hrtf(&mut self, set: Arc<HrtfSet>) -> Arc<HrtfSet> {
        assert_eq!(set.bins(), self.hrtf.bins());
        let old = std::mem::replace(&mut self.hrtf, set);
        self.paths.iter_mut().for_each(|p| p.pending = true);
        self.aim_late();
        self.late_fade = true;
        old
    }

    /// Forget all audio. The next block starts at the current settings without gliding there.
    pub fn reset(&mut self) {
        self.sources.iter_mut().for_each(DelayLine::clear);
        self.room_feed.iter_mut().for_each(DelayLine::clear);
        self.room_bass.fill([0.0; 2]);
        for p in &mut self.paths {
            p.history.fill(0.0);
            p.shelf_state = 0.0;
        }
        self.late_shelf_state = [0.0; LINES];
        self.late_history.iter_mut().for_each(|h| h.fill(0.0));
        self.late.clear();
        self.input.iter_mut().for_each(|b| b.fill(0.0));
        self.output.iter_mut().for_each(|b| b.fill(0.0));
        self.fill = 0;
        self.primed = false;
    }

    /// Render any number of samples. `input` has one slice per channel given to [`Engine::new`].
    /// Non-finite input samples are treated as silence. Never allocates.
    pub fn process(&mut self, s: &Settings, input: &[&[f32]], left: &mut [f32], right: &mut [f32]) {
        assert_eq!(input.len(), self.sources.len());
        let total = left.len();
        let mut done = 0;
        while done < total {
            let n = (self.hop - self.fill).min(total - done);
            for (fifo, x) in self.input.iter_mut().zip(input) {
                for (f, x) in fifo[self.fill..self.fill + n].iter_mut().zip(&x[done..done + n]) {
                    *f = if x.is_finite() { *x } else { 0.0 };
                }
            }
            left[done..done + n].copy_from_slice(&self.output[0][self.fill..self.fill + n]);
            right[done..done + n].copy_from_slice(&self.output[1][self.fill..self.fill + n]);
            self.fill += n;
            done += n;
            if self.fill == self.hop {
                self.fill = 0;
                self.render_hop(s);
            }
        }
    }

    fn configure_room(&mut self, cfg: RoomConfig) {
        self.active_room = cfg;
        self.room.configure(&cfg);
        self.late.configure(&self.room, self.sources.len(), self.primed);
        self.late_history.iter_mut().for_each(|h| h.fill(0.0));
        for p in &mut self.paths {
            p.pending = true;
            p.ramp = 0;
        }
    }

    fn aim_late(&mut self) {
        for (dir, filter) in directions().into_iter().zip(&mut self.late_next) {
            self.hrtf.filter(dir, 1.0, [&self.flat, &self.flat], filter);
        }
    }

    /// Rotate a direction from room to head coordinates.
    fn to_head(&self, v: [f32; 3]) -> [f32; 3] {
        let [yaw, pitch, roll] = [5, 6, 7].map(|i| self.pose.value[i].to_radians());
        let (s, c) = yaw.sin_cos();
        let v = [c * v[0] + s * v[1], c * v[1] - s * v[0], v[2]];
        let (s, c) = pitch.sin_cos(); // positive looks up
        let v = [c * v[0] + s * v[2], v[1], c * v[2] - s * v[0]];
        let (s, c) = roll.sin_cos(); // positive tilts towards the right shoulder
        [v[0], c * v[1] + s * v[2], c * v[2] - s * v[1]]
    }

    /// Recompute filter and delay of path `i` from the current pose.
    fn aim(&mut self, i: usize, doppler: bool) {
        let (source, kind) = (i / PATHS, i % PATHS);
        let [az, el, ln_r, width, head, ..] = self.pose.value;
        let stereo = self.sources.len() == 2;
        let offset = if !stereo { 0.0 } else if source == 0 { 0.5 * width } else { -0.5 * width };
        // Two coherent channels add up; -3 dB each keeps typical stereo material at the level of mono.
        let gain = if stereo { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
        let (a, e, r) = ((az + offset).to_radians(), el.clamp(-90.0, 90.0).to_radians(), ln_r.exp());
        let unit = [a.cos() * e.cos(), a.sin() * e.cos(), e.sin()];
        let travel = if doppler { r / SPEED_OF_SOUND * self.fs } else { 0.0 };

        let (dir, itd, delay);
        if kind == 0 {
            dir = self.to_head(unit);
            self.room.direct_shape(r, gain / r, &mut self.shape[0]);
            let (l, rt) = self.shape.split_at_mut(1);
            rt[0].copy_from_slice(&l[0]);
            self.near.apply(r, dir, 1.0, &mut l[0]);
            self.near.apply(r, dir, -1.0, &mut rt[0]);
            itd = head * NearField::itd_scale(r);
            delay = MIN_DELAY + travel;
        } else {
            let p = self.room.contain(unit.map(|u| u * r));
            let img = self.room.image(kind - 1, p);
            dir = self.to_head(img.pos.map(|v| v / img.distance));
            self.paths[i].shelf_to = img.shelf.scaled(gain / img.distance);
            itd = head;
            delay = MIN_DELAY + travel + ((img.distance - norm(p)) / SPEED_OF_SOUND * self.fs).max(0.0);
        }
        let delay = delay.min(self.sources[source].max_delay(self.hop));
        let path = &mut self.paths[i];
        let shape: [&[Complex32]; 2] = if kind == 0 { [&self.shape[0], &self.shape[1]] } else { [&self.flat, &self.flat] };
        if kind == 0 && self.mix {
            self.hrtf.filter_mix(dir, itd, shape, &mut path.next);
        } else {
            self.hrtf.filter(dir, itd, shape, &mut path.next);
        }
        if kind == 0 {
            // Only what distance and head do counts, not how loud this direction is by itself: sound from
            // behind is quieter by nature and has to stay so.
            let (mut here, mut own) = (0.0, 0.0);
            for (ear, shape) in path.next.iter().zip(shape) {
                for ((h, s), w) in ear.iter().zip(shape).zip(&self.loudness).filter(|(_, w)| **w > 0.0) {
                    let power = w * h.norm_sqr();
                    here += power;
                    own += power / s.norm_sqr();
                }
            }
            self.direct[source] = here / own;
        }
        let hops = if kind == 0 { 1 } else { GROUPS };
        path.fade = hops;
        path.span = hops;
        path.pending = false;

        let step = (delay - path.delay) / (hops * self.hop) as f32;
        if step == 0.0 {
            path.ramp = 0;
        } else if step.abs() < 0.06 {
            path.step = step;
            path.ramp = hops;
        } else {
            path.jump_from = Some(path.delay);
            path.delay = delay;
            path.ramp = 0;
        }
    }

    fn render_hop(&mut self, s: &Settings) {
        let hop = self.hop;
        if !self.primed {
            let t = Pose::targets(s);
            self.pose = Pose { value: t, inner: t };
            self.configure_room(s.room);
        }
        if self.pose.advance(s, self.smoothing) {
            self.paths.iter_mut().for_each(|p| p.pending = true);
        }
        if s.mix != self.mix {
            self.mix = s.mix;
            self.paths.iter_mut().step_by(PATHS).for_each(|p| p.pending = true);
        }

        // Room changes happen while the room is silent: fade out, reconfigure, fade in.
        let change = s.room != self.active_room;
        if change && self.wet == 0.0 {
            self.configure_room(s.room);
        }
        let open = s.room == self.active_room && s.room.kind != RoomKind::Off;
        let target = if open { s.room_level } else { 0.0 };
        let limit = hop as f32 / (0.015 * self.fs) * self.wet.max(target).max(0.25);
        let wet_from = self.wet;
        self.wet = if self.primed { wet_from + (target - wet_from).clamp(-limit, limit) } else { target };
        let wet_step = (self.wet - wet_from) / hop as f32;
        let wet = self.wet > 0.0 || wet_from > 0.0;

        for (line, x) in self.sources.iter_mut().zip(&self.input) {
            line.write(x);
        }
        let target = if s.mix { 1.0 } else { 0.0 };
        let lean = if self.primed { self.lean } else { target };
        self.lean = lean + (target - lean).clamp(-0.05, 0.05);
        let step = (self.lean - lean) / hop as f32;
        let pole = 1.0 - (-std::f32::consts::TAU * MIX_ROOM_CORNER / self.fs).exp();
        for ((line, x), low) in self.room_feed.iter_mut().zip(&mut self.input).zip(&mut self.room_bass) {
            for (n, v) in x.iter_mut().enumerate() {
                let amount = lean + step * (n + 1) as f32;
                for l in low.iter_mut() {
                    *l += pole * (*v - *l);
                    *v -= amount * *l;
                }
            }
            line.write(x);
        }
        self.turn = (self.turn + 1) % GROUPS;
        for i in 0..self.paths.len() {
            let direct = i % PATHS == 0;
            let due = direct || !self.primed || (wet && i % GROUPS == self.turn);
            if self.paths[i].pending && due {
                self.aim(i, s.doppler);
                if !self.primed {
                    let p = &mut self.paths[i];
                    if p.jump_from.take().is_none() {
                        p.delay += p.step * (p.ramp * hop) as f32;
                    }
                    p.ramp = 0;
                    std::mem::swap(&mut p.current, &mut p.next);
                    p.fade = 0;
                    p.shelf = p.shelf_to;
                }
            }
        }
        let to = (1.0 + self.direct.iter().sum::<f32>() / CLOSEST).sqrt().recip();
        let from = if self.primed { self.level } else { to };
        self.level = to;
        let level = |n: usize| from + (to - from) * (n + 1) as f32 / hop as f32;
        self.primed = true;

        for acc in [&mut self.steady, &mut self.before, &mut self.after] {
            acc.iter_mut().for_each(|a| a.fill(Complex32::default()));
        }
        let mut any_fading = false;
        for i in 0..self.paths.len() {
            let direct = i % PATHS == 0;
            let path = &mut self.paths[i];
            if !direct && !wet {
                if path.fade > 0 {
                    std::mem::swap(&mut path.current, &mut path.next);
                    path.fade = 0;
                }
                continue;
            }
            path.history.copy_within(hop.., 0);
            let block = &mut path.history[3 * hop..];
            let line = &if direct { &self.sources } else { &self.room_feed }[i / PATHS];
            if let Some(old) = path.jump_from.take() {
                line.read(&self.sinc, old, 0.0, block);
                line.read(&self.sinc, path.delay, 0.0, &mut self.time[..hop]);
                for (n, (b, t)) in block.iter_mut().zip(&self.time).enumerate() {
                    *b += (t - *b) * (n + 1) as f32 / hop as f32;
                }
            } else if path.ramp > 0 {
                line.read(&self.sinc, path.delay, path.step, block);
                path.delay += path.step * hop as f32;
                path.ramp -= 1;
            } else {
                line.read(&self.sinc, path.delay, 0.0, block);
            }
            if !direct {
                let next = path.shelf.towards(path.shelf_to, 1.0 / path.fade.max(1) as f32);
                path.shelf.run(next, &mut path.shelf_state, block);
                path.shelf = next;
                for (n, b) in block.iter_mut().enumerate() {
                    *b *= wet_from + wet_step * (n + 1) as f32;
                }
            }
            self.time.copy_from_slice(&path.history);
            self.fwd.process_with_scratch(&mut self.time, &mut self.spec, &mut self.fwd_scratch).unwrap();
            if path.fade > 0 {
                let span = path.span as f32;
                let (from, to) = (1.0 - path.fade as f32 / span, 1.0 - (path.fade - 1) as f32 / span);
                accumulate_fade(&mut self.before, &mut self.after, &self.spec, &path.current, &path.next, from, to);
                path.fade -= 1;
                if path.fade == 0 {
                    std::mem::swap(&mut path.current, &mut path.next);
                }
                any_fading = true;
            } else {
                accumulate(&mut self.steady, &self.spec, &path.current);
            }
        }

        if wet {
            self.late.process(&self.room_feed, &mut self.late_out);
            // The tail is timed from the moment of emission; the direct sound took r/c to get here.
            let r = norm(self.room.contain([self.pose.value[2].exp(), 0.0, 0.0]));
            let stereo = if self.sources.len() == 2 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            let gain = stereo * (-6.9 * r / (SPEED_OF_SOUND * self.room.rt[1])).exp();
            let from = self.late_gain;
            self.late_gain = gain;
            for k in 0..LINES {
                let h = &mut self.late_history[k];
                h.copy_within(hop.., 0);
                let block = &mut h[3 * hop..];
                block.copy_from_slice(&self.late_out[k]);
                let colour = self.room.diffuse;
                colour.scaled(wet_from * from).run(colour.scaled(self.wet * gain), &mut self.late_shelf_state[k], block);
                self.time.copy_from_slice(h);
                self.fwd.process_with_scratch(&mut self.time, &mut self.spec, &mut self.fwd_scratch).unwrap();
                if self.late_fade {
                    accumulate(&mut self.before, &self.spec, &self.late_filters[k]);
                    accumulate(&mut self.after, &self.spec, &self.late_next[k]);
                } else {
                    accumulate(&mut self.steady, &self.spec, &self.late_filters[k]);
                }
            }
        }
        if std::mem::take(&mut self.late_fade) {
            std::mem::swap(&mut self.late_filters, &mut self.late_next);
            any_fading = true;
        }

        let scale = 1.0 / (4 * hop) as f32;
        for e in 0..2 {
            for (acc, s) in self.before[e].iter_mut().zip(&self.steady[e]) {
                *acc += s;
            }
            self.inv.process_with_scratch(&mut self.before[e], &mut self.time, &mut self.inv_scratch).unwrap();
            for (o, t) in self.output[e].iter_mut().zip(&self.time[3 * hop..]) {
                *o = t * scale;
            }
            if any_fading {
                for (acc, s) in self.after[e].iter_mut().zip(&self.steady[e]) {
                    *acc += s;
                }
                self.inv.process_with_scratch(&mut self.after[e], &mut self.time, &mut self.inv_scratch).unwrap();
                for (n, (o, t)) in self.output[e].iter_mut().zip(&self.time[3 * hop..]).enumerate() {
                    *o += (t * scale - *o) * (n + 1) as f32 / hop as f32;
                }
            }
            self.output[e].iter_mut().enumerate().for_each(|(n, o)| *o *= level(n));
        }
    }
}
