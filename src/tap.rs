//! Carries the signal from the audio thread to the window. Neither side ever waits for the other: the audio
//! thread overwrites the oldest samples, and a window that falls behind misses some.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Samples kept: 340 ms at 48 kHz, 85 ms at 192 kHz.
const LEN: usize = 1 << 14;

/// What went into the plugin and what came out of it at one moment. On a mono track both inputs are the same.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub input: [f32; 2],
    pub output: [f32; 2],
}

pub struct Tap {
    input: Box<[AtomicU64]>,
    output: Box<[AtomicU64]>,
    written: AtomicUsize,
    rate: AtomicU32,
}

impl Default for Tap {
    fn default() -> Self {
        let ring = || (0..LEN).map(|_| AtomicU64::new(0)).collect();
        Self { input: ring(), output: ring(), written: AtomicUsize::new(0), rate: AtomicU32::new(48_000f32.to_bits()) }
    }
}

fn pack([a, b]: [f32; 2]) -> u64 {
    (a.to_bits() as u64) << 32 | b.to_bits() as u64
}

fn unpack(v: u64) -> [f32; 2] {
    [f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32)]
}

impl Tap {
    pub fn set_rate(&self, rate: f32) {
        self.rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    pub fn rate(&self) -> f32 {
        f32::from_bits(self.rate.load(Ordering::Relaxed))
    }

    /// For the audio thread only, which is the single writer. All slices have the same length.
    pub fn write(&self, input: [&[f32]; 2], output: [&[f32]; 2]) {
        let start = self.written.load(Ordering::Relaxed);
        let count = output[0].len();
        for n in 0..count {
            let slot = start.wrapping_add(n) % LEN;
            self.input[slot].store(pack([input[0][n], input[1][n]]), Ordering::Relaxed);
            self.output[slot].store(pack([output[0][n], output[1][n]]), Ordering::Relaxed);
        }
        self.written.store(start.wrapping_add(count), Ordering::Release);
    }
}

/// The window's end of a [`Tap`].
pub struct TapReader {
    tap: Arc<Tap>,
    read: usize,
}

impl TapReader {
    pub fn new(tap: Arc<Tap>) -> Self {
        let read = tap.written.load(Ordering::Acquire);
        Self { tap, read }
    }

    pub fn rate(&self) -> f32 {
        self.tap.rate()
    }

    /// Skip everything up to now.
    pub fn catch_up(&mut self) {
        self.read = self.tap.written.load(Ordering::Acquire);
    }

    /// Hand every new sample to `f`, oldest first. Only the newest half of the ring is used, so that the audio
    /// thread is never about to overwrite what is being read.
    pub fn drain(&mut self, mut f: impl FnMut(Sample)) {
        let end = self.tap.written.load(Ordering::Acquire);
        if end.wrapping_sub(self.read) > LEN / 2 {
            self.read = end.wrapping_sub(LEN / 2);
        }
        while self.read != end {
            let slot = self.read % LEN;
            f(Sample {
                input: unpack(self.tap.input[slot].load(Ordering::Relaxed)),
                output: unpack(self.tap.output[slot].load(Ordering::Relaxed)),
            });
            self.read = self.read.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(tap: &Tap, from: usize, count: usize) {
        let at = |k: f32| (from..from + count).map(|n| n as f32 * k).collect::<Vec<_>>();
        tap.write([&at(1.0), &at(-1.0)], [&at(2.0), &at(-2.0)]);
    }

    #[test]
    fn samples_arrive_complete_and_in_order() {
        let tap = Arc::new(Tap::default());
        write(&tap, 0, 100);
        let mut reader = TapReader::new(tap.clone());
        // Uneven blocks, several times round the ring.
        let (mut sent, mut seen) = (100, 100);
        for k in 0..400 {
            let count = 1 + (k * 37) % 480;
            write(&tap, sent, count);
            sent += count;
            reader.drain(|s| {
                let n = seen as f32;
                assert_eq!(s, Sample { input: [n, -n], output: [2.0 * n, -2.0 * n] });
                seen += 1;
            });
            assert_eq!(seen, sent);
        }
        assert!(sent > 3 * LEN);
    }

    #[test]
    fn a_slow_window_gets_the_newest_samples() {
        let tap = Arc::new(Tap::default());
        let mut reader = TapReader::new(tap.clone());
        write(&tap, 0, 2 * LEN + 5);
        let mut got = vec![];
        reader.drain(|s| got.push(s.input[0]));
        assert_eq!((got.len(), got[got.len() - 1]), (LEN / 2, (2 * LEN + 4) as f32));
        reader.drain(|_| panic!("nothing new was written"));
        write(&tap, 0, 10);
        reader.catch_up();
        reader.drain(|_| panic!("already skipped"));
    }
}
