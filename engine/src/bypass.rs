//! Lets the listener compare the processed sound with the untouched input.

use crate::delay::DelayLine;

/// Length of the fade from one to the other, in seconds: feels immediate, but does not click.
const FADE: f32 = 0.01;
/// Samples handled at a time.
const BLOCK: usize = 64;

/// Puts the input in the place of the processed sound. It is as late as that, so that switching does not jump in
/// time and the track stays in step with the others.
pub struct Bypass {
    lines: [DelayLine; 2],
    delay: usize,
    /// Share of the input in the output, 0 to 1, and its change per sample.
    share: f32,
    step: f32,
    /// Nothing has been played yet, so there is nothing to fade from.
    fresh: bool,
}

impl Bypass {
    /// `delay`: samples by which the processed sound is late.
    pub fn new(fs: f32, delay: usize) -> Self {
        Self { lines: std::array::from_fn(|_| DelayLine::new(delay + BLOCK)), delay, share: 0.0, step: 1.0 / (FADE * fs), fresh: true }
    }

    /// Forget all audio.
    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.fresh = true;
    }

    /// `left` and `right` hold the processed sound of `input` and are replaced by the input itself while `on`.
    /// Has to run all the time, so that the input is at hand. Never allocates.
    pub fn process(&mut self, on: bool, input: [&[f32]; 2], left: &mut [f32], right: &mut [f32]) {
        let target = if on { 1.0 } else { 0.0 };
        if std::mem::take(&mut self.fresh) {
            self.share = target;
        }
        let from = self.share;
        for ((line, input), out) in self.lines.iter_mut().zip(input).zip([left, right]) {
            self.share = from;
            for (input, out) in input.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
                let mut clean = [0.0; BLOCK];
                clean.iter_mut().zip(input).filter(|(_, x)| x.is_finite()).for_each(|(c, x)| *c = *x);
                line.write(&clean[..input.len()]);
                for (out, raw) in out.iter_mut().zip(line.window(self.delay, input.len())) {
                    self.share += (target - self.share).clamp(-self.step, self.step);
                    // Exact at both ends: neither side leaves a trace in the other.
                    *out = match self.share {
                        s if s <= 0.0 => *out,
                        s if s >= 1.0 => *raw,
                        s => *out + s * (raw - *out),
                    };
                }
            }
        }
    }
}
