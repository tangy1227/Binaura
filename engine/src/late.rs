//! Diffuse field: scattered early sound that turns into late reverberation.
//!
//! A 16-line feedback delay network provides the tail. Each line is fed by a sparse random pulse train
//! exactly as long as the line itself, as if the network had already been running, so the field is dense
//! from the first milliseconds and carries on without a seam when the feedback takes over. The engine
//! renders the lines from 16 directions around the head, which gives the tail the interaural coherence
//! of a real room.

use crate::delay::DelayLine;
use crate::room::Room;

pub const LINES: usize = 16;
/// Pulses per line in the first pass.
const PULSES: usize = 16;
type Frame = [f32; LINES];

/// Orthogonal mixing (fast Walsh-Hadamard transform).
#[inline]
fn hadamard(x: &mut Frame) {
    let mut h = 1;
    while h < LINES {
        let mut i = 0;
        while i < LINES {
            for j in i..i + h {
                let (a, b) = (x[j], x[j + h]);
                x[j] = a + b;
                x[j + h] = a - b;
            }
            i += 2 * h;
        }
        h *= 2;
    }
    x.iter_mut().for_each(|v| *v *= 0.25);
}

fn next_prime(mut n: usize) -> usize {
    let prime = |n: usize| n > 1 && (2..).take_while(|d| d * d <= n).all(|d| !n.is_multiple_of(d));
    while !prime(n) {
        n += 1;
    }
    n
}

pub struct Late {
    fs: f32,
    ring: Vec<Frame>,
    pos: usize,
    len: [usize; LINES],
    /// Delay (samples) and gain of every pulse.
    pulses: [[(usize, f32); PULSES]; LINES],
    /// Share of the first pass that is heard directly; the network always receives all of it.
    early: f32,
    /// Per-line decay: mid gain, extra gain below ~300 Hz, extra gain above ~4 kHz.
    mid: Frame,
    low: Frame,
    high: Frame,
    low_state: Frame,
    high_state: Frame,
    low_pole: f32,
    high_pole: f32,
    fresh: Vec<Frame>,
    /// How far the input is faded in, 0..1.
    open: f32,
}

impl Late {
    /// `longest` is the largest mean free time (s) that will be configured.
    pub fn new(fs: f32, hop: usize, longest: f32) -> Self {
        let pole = |f: f32| 1.0 - (-2.0 * std::f32::consts::PI * f / fs).exp();
        Self {
            fs,
            ring: vec![[0.0; LINES]; ((longest * 2.8 * fs) as usize + 1024).next_power_of_two()],
            pos: 0,
            len: [1; LINES],
            pulses: [[(4, 0.0); PULSES]; LINES],
            early: 0.0,
            mid: [0.0; LINES],
            low: [0.0; LINES],
            high: [0.0; LINES],
            low_state: [0.0; LINES],
            high_state: [0.0; LINES],
            low_pole: pole(300.0),
            high_pole: pole(4000.0),
            fresh: vec![[0.0; LINES]; hop],
            open: 1.0,
        }
    }

    pub fn clear(&mut self) {
        self.ring.fill([0.0; LINES]);
        self.low_state = [0.0; LINES];
        self.high_state = [0.0; LINES];
    }

    /// Allocation-free. Clears the network. With sound already `running` the input is faded in, because
    /// a hard edge would come back as a click after every trip around the loop.
    pub fn configure(&mut self, room: &Room, sources: usize, running: bool) {
        self.open = if running { 0.0 } else { 1.0 };
        let unit = room.mean_free_time * self.fs;
        // The field a room of this size builds up, per sample and line. Each source reaches only its own
        // share of the lines, which therefore have to carry more.
        let density = room.energy_rate / (self.fs * LINES as f32) * sources as f32;
        let mut seed = 0x2545_f491u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32
        };
        self.early = room.scatter.sqrt();
        for k in 0..LINES {
            // Lengths spread geometrically and visited out of order, so that neighbouring lines (which
            // share a source and a side of the head) are dissimilar.
            let t = ((k * 7) % LINES) as f32 / (LINES - 1) as f32;
            self.len[k] = next_prime((unit * 0.75 * 3.4f32.powf(t)) as usize).min(self.ring.len() - 1);
            let gain = |rt: f32, n: usize| 10f32.powf(-3.0 * n as f32 / (self.fs * rt));
            let g = room.rt.map(|rt| gain(rt, self.len[k]));
            self.mid[k] = g[1];
            self.low[k] = g[0] - g[1];
            self.high[k] = g[2] - g[1];
            let slot = self.len[k] as f32 / PULSES as f32;
            for (j, p) in self.pulses[k].iter_mut().enumerate() {
                let at = (0.3 * unit + (j as f32 + random()) * slot) as usize;
                let sign = if random() < 0.5 { -1.0 } else { 1.0 };
                *p = (at + 4, sign * (density * slot).sqrt() * gain(room.rt[1], at));
            }
        }
        self.clear();
    }

    /// Render one hop. `out[k]` receives line `k`; line `k` listens to source `k % sources.len()`.
    pub fn process(&mut self, sources: &[DelayLine], out: &mut [Vec<f32>]) {
        let hop = self.fresh.len();
        let (open, rise) = (self.open, 1.0 / (0.01 * self.fs));
        self.open = (open + rise * hop as f32).min(1.0);
        for (k, out) in out.iter_mut().enumerate() {
            out.fill(0.0);
            for &(delay, gain) in &self.pulses[k] {
                let tap = sources[k % sources.len()].window(delay, hop);
                out.iter_mut().zip(tap).for_each(|(o, x)| *o += gain * x);
            }
            if open < 1.0 {
                out.iter_mut().enumerate().for_each(|(i, o)| *o *= (open + rise * i as f32).min(1.0));
            }
            self.fresh.iter_mut().zip(out.iter()).for_each(|(f, o)| f[k] = *o);
        }
        let mask = self.ring.len() - 1;
        for (i, fresh) in self.fresh.iter().enumerate() {
            let at = self.pos.wrapping_add(i);
            let y: Frame = std::array::from_fn(|k| self.ring[at.wrapping_sub(self.len[k]) & mask][k]);
            let mut f = [0.0; LINES];
            for k in 0..LINES {
                self.low_state[k] += self.low_pole * (y[k] - self.low_state[k]);
                self.high_state[k] += self.high_pole * (y[k] - self.high_state[k]);
                f[k] = self.mid[k] * y[k] + self.low[k] * self.low_state[k] + self.high[k] * (y[k] - self.high_state[k]);
            }
            for k in 0..LINES {
                out[k][i] = self.early * fresh[k] + f[k];
                f[k] += fresh[k];
            }
            hadamard(&mut f);
            self.ring[at & mask] = f;
        }
        self.pos = self.pos.wrapping_add(hop);
    }
}

/// Directions from which the lines are heard: even coverage of the sphere, eight per side.
pub fn directions() -> [[f32; 3]; LINES] {
    const GOLDEN: f32 = 2.399_963;
    std::array::from_fn(|k| {
        let (i, side) = ((k / 4) * 2 + k % 2, if (k / 2) % 2 == 0 { 1.0 } else { -1.0 });
        let y = (i as f32 + 0.5) / 8.0;
        let phi = i as f32 * GOLDEN + if side > 0.0 { 0.0 } else { 1.2 };
        let r = (1.0 - y * y).sqrt();
        [r * phi.cos(), side * y, r * phi.sin()]
    })
}
