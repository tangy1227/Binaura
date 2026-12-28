//! The comparison with the raw input: exact, in step with the processed sound, and free of clicks.

mod common;

use common::*;
use spatializer_engine::{Bypass, Limiter};

const FS: f32 = 48_000.0;
const DELAY: usize = 179;

/// Run `input` and a processed version of it through the switch in blocks of varying length.
fn switched(on: impl Fn(usize) -> bool, input: &[Vec<f32>; 2], processed: &[Vec<f32>; 2]) -> [Vec<f32>; 2] {
    let mut bypass = Bypass::new(FS, DELAY);
    let mut out = processed.clone();
    let (mut at, mut sizes) = (0, [1, 64, 300, 7, 512].into_iter().cycle());
    while at < input[0].len() {
        let to = (at + sizes.next().unwrap()).min(input[0].len());
        let [l, r] = &mut out;
        bypass.process(on(at), [&input[0][at..to], &input[1][at..to]], &mut l[at..to], &mut r[at..to]);
        at = to;
    }
    out
}

#[test]
fn raw_is_the_input_itself_and_processed_stays_untouched() {
    let input = [noise(6000), noise(6000).into_iter().rev().collect()];
    let processed = [0.3, -0.7].map(|v| vec![v; 6000]);
    assert_eq!(switched(|_| false, &input, &processed), processed);
    // From the first sample on, also when a session opens with it switched on.
    let raw = switched(|_| true, &input, &processed);
    for (raw, input) in raw.iter().zip(&input) {
        assert!(raw[..DELAY].iter().all(|v| *v == 0.0));
        assert_eq!(raw[DELAY..], input[..6000 - DELAY]);
    }
}

#[test]
fn raw_and_processed_arrive_together() {
    // A click in front, on its way through engine and limiter, and the raw one next to it.
    let mut e = engine(FS, 1);
    let mut limiter = Limiter::new(FS);
    let delay = e.latency() + limiter.latency();
    let mut click = vec![0.0; 4096];
    click[1000] = 1.0;
    let mut out = render(&mut e, &dry(0.0, 0.0, 1.0), &[&click], 0);
    let [l, r] = &mut out;
    limiter.process(true, l, r);
    let mut raw = [vec![0.0; 4096], vec![0.0; 4096]];
    let [rl, rr] = &mut raw;
    Bypass::new(FS, delay).process(true, [&click, &click], rl, rr);
    let top = |x: &[f32]| (0..x.len()).max_by(|a, b| x[*a].abs().total_cmp(&x[*b].abs())).unwrap();
    assert_eq!(top(&raw[0]), 1000 + delay);
    // `render` has dropped the engine's delay. The ear's own response takes a few samples to reach its peak.
    let late = (top(&out[0]) + e.latency()) as i64 - top(&raw[0]) as i64;
    assert!((0..=24).contains(&late), "{late} samples apart");
}

#[test]
fn switching_does_not_click() {
    let input = [tone(300.0, 0.5, 48_000), tone(300.0, 0.5, 48_000)];
    let processed = [tone(300.0, -0.4, 48_000), tone(300.0, 0.2, 48_000)];
    let out = switched(|t| (t / 6000) % 2 == 1, &input, &processed);
    let steepest = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    for (out, own) in out.iter().zip(&input) {
        assert!(steepest(out) < 1.3 * steepest(own), "{} against {}", steepest(out), steepest(own));
    }
}

#[test]
fn bad_samples_reach_nobody() {
    let mut input = [noise(4000), noise(4000)];
    for (n, v) in [(500, f32::NAN), (1500, f32::INFINITY), (2500, f32::NEG_INFINITY)] {
        input[0][n] = v;
    }
    let processed = [vec![0.1; 4000], vec![0.1; 4000]];
    for on in [|_| true, |_| false, |t: usize| (t / 700) % 2 == 0] {
        assert!(switched(on, &input, &processed).iter().flatten().all(|v| v.is_finite()));
    }
}
