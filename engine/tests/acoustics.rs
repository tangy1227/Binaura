//! The physics and the cues: does the output behave like sound arriving at a head in a room?
//!
//! Reference values come from measurements of the same dummy head; see `SPATIALIZER.md`.

mod common;

use std::f32::consts::{PI, TAU};

use common::*;
use spatializer_engine::{Engine, RoomKind, Settings};

const FS: f32 = 48_000.0;

fn plain() -> Engine {
    Engine::with_hrtf(FS, 1, hrtf(FS, PLAIN))
}

#[test]
fn latency_is_reported_correctly_at_every_rate() {
    for fs in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let mut e = Engine::with_hrtf(fs, 1, hrtf(fs, PLAIN));
        let ir = impulse(&mut e, &dry(90.0, 0.0, 2.0), 2048);
        let peak = ir[0].iter().fold(0.0f32, |p, v| p.max(v.abs()));
        let first = ir[0].iter().position(|v| v.abs() > 0.2 * peak).unwrap();
        // The near ear receives the first sound within a tenth of a millisecond of the reported latency.
        assert!(first as f32 / fs < 1.0e-4, "{fs}: {first}");
    }
}

#[test]
fn sources_on_the_left_are_louder_and_earlier_on_the_left() {
    for mut e in [engine(FS, 1), plain()] {
        let [l, r] = [90.0, -90.0].map(|az| impulse(&mut e, &dry(az, 0.0, 3.25), 1024));
        assert!((6.2e-4..8.8e-4).contains(&itd(&l, FS)), "{}", itd(&l, FS));
        assert!((6.2e-4..8.8e-4).contains(&-itd(&r, FS)), "{}", itd(&r, FS));
        assert!(level(&l[0], FS, 2e3, 8e3) > level(&l[1], FS, 2e3, 8e3) + 10.0);
        assert!(level(&r[1], FS, 2e3, 8e3) > level(&r[0], FS, 2e3, 8e3) + 10.0);
        let front = impulse(&mut e, &dry(0.0, 0.0, 3.25), 1024);
        assert!(itd(&front, FS).abs() < 3e-5);
    }
}

/// Directions half-way between the points stored in the asset, compared with the original measurement.
#[test]
fn interpolated_directions_match_the_measured_head() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../SOFA-data/HRIR_FULL2DEG.sofa");
    let sofa = sofar::reader::OpenOptions::new().sample_rate(FS).normalized(false).open(path).unwrap();
    let (positions, irs) = (&sofa.hrtf().source_position.values, &sofa.hrtf().data_ir.values);
    let taps = sofa.filter_len();
    let mut e = plain();
    let bands: Vec<(f32, f32)> = (0..18).map(|b| 200.0 * 2f32.powf(b as f32 / 3.0)).map(|f| (f, f * 1.26)).collect();
    let mut errors = Vec::new();
    let mut itds = Vec::new();
    for m in (0..positions.len() / 3).filter(|m| m % 131 == 7) {
        let p = &positions[3 * m..3 * m + 3];
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        let (az, el) = (p[1].atan2(p[0]).to_degrees(), (p[2] / r).asin().to_degrees());
        if el.abs() > 80.0 {
            continue;
        }
        let real: [Vec<f32>; 2] = std::array::from_fn(|c| irs[(2 * m + c) * taps..][..taps].to_vec());
        let ours = impulse(&mut e, &dry(az, el, 3.25), 512);
        itds.push(itd(&ours, FS) - itd(&real, FS));
        errors.push([0, 1].map(|c| bands.iter().map(|b| level(&ours[c], FS, b.0, b.1) - level(&real[c], FS, b.0, b.1)).collect::<Vec<f32>>()));
    }
    assert!(errors.len() > 80);
    // The asset is equalised for a neutral average, so a difference common to all directions is intended.
    let n = errors.len() as f32;
    let (mut sum, mut count) = (0.0, 0.0);
    for c in 0..2 {
        for b in 0..bands.len() {
            let mean = errors.iter().map(|e| e[c][b]).sum::<f32>() / n;
            sum += errors.iter().map(|e| (e[c][b] - mean).powi(2)).sum::<f32>();
            count += n;
        }
    }
    let rms = (sum / count).sqrt();
    let itd_rms = (itds.iter().map(|d| d * d).sum::<f32>() / n).sqrt();
    assert!(rms < 0.7, "spectral error {rms} dB");
    assert!(itd_rms < 1.5e-5, "ITD error {itd_rms} s");
}

#[test]
fn near_sources_have_large_level_differences_even_in_the_bass() {
    // Measured on the KU100 at 90 degrees, 200 Hz.
    for (r, measured) in [(0.25, 11.0), (0.5, 5.2), (1.0, 2.7), (3.25, 0.7)] {
        let ir = impulse(&mut plain(), &dry(90.0, 0.0, r), 2048);
        let ild = level(&ir[0], FS, 170.0, 230.0) - level(&ir[1], FS, 170.0, 230.0);
        assert!((ild - measured).abs() < 1.5, "{r} m: {ild} dB, measured {measured} dB");
    }
}

/// Loudness of an impulse response relative to the input, dB: pink noise from 100 Hz to 5 kHz, mean of both ears.
fn loudness(ir: &[Vec<f32>; 2]) -> f32 {
    let third = |i: i32| 125.0 * 2f32.powf(i as f32 / 3.0);
    let power = |x: &[f32], i: i32| 10f32.powf(level(x, FS, third(i) * 0.891, third(i) * 1.122) / 10.0);
    10.0 * ((0..=15).map(|i| power(&ir[0], i) + power(&ir[1], i)).sum::<f32>() / 32.0).log10()
}

#[test]
fn sources_get_louder_as_they_come_closer_but_never_louder_than_the_input() {
    for mix in [false, true] {
        let mut e = engine(FS, 1);
        let mut at = |r: f32, az: f32, el: f32| loudness(&impulse(&mut e, &Settings { mix, ..dry(az, el, r) }, 1024));
        // Far away: 6 dB per doubling, as in the open air.
        for r in [5.0, 10.0] {
            let drop = at(r, 30.0, 0.0) - at(2.0 * r, 30.0, 0.0);
            assert!((drop - 6.0).abs() < 0.4, "{r} m: {drop} dB");
        }
        let mut loudest = f32::MIN;
        for (az, el) in [(0.0, 0.0), (45.0, 0.0), (90.0, 0.0), (180.0, 0.0), (-80.0, 0.0), (-90.0, 30.0), (0.0, 80.0)] {
            let levels = [6.0, 3.0, 1.5, 0.75, 0.4, 0.2, 0.15].map(|r| at(r, az, el));
            assert!(levels.windows(2).all(|w| w[1] > w[0] - 0.05), "{az}/{el}: {levels:?}");
            loudest = loudest.max(levels[6]);
        }
        // Finished music has no headroom: the loudest direction, beside the head, ends just below the input.
        assert!((-2.0..0.0).contains(&loudest), "mix {mix}: {loudest} dB");
        // Only the distance is levelled out. From behind a source is quieter by nature, however close it is.
        let [far, near] = [6.0, 0.3].map(|r| at(r, 180.0, 0.0) - at(r, 0.0, 0.0));
        assert!((near - far).abs() < 0.2 && (mix || far < -0.8), "mix {mix}: behind {far} dB far away, {near} dB close");
    }
}

/// Decay time from the backward-integrated energy between -5 and -25 dB, in an octave around `f`.
fn decay_time(x: &[f32], f: f32) -> f32 {
    // Two resonators in series are enough of a band-pass here.
    let w = TAU * f / FS;
    let (alpha, c) = (w.sin() * 0.35, w.cos());
    let mut y = x.to_vec();
    for _ in 0..2 {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for v in &mut y {
            let out = (alpha * (*v - x2) + 2.0 * c * y1 - (1.0 - alpha) * y2) / (1.0 + alpha);
            (x2, x1, y2, y1) = (x1, *v, y1, out);
            *v = out;
        }
    }
    let mut edc: Vec<f64> = y.iter().rev().scan(0.0f64, |s, v| { *s += (*v as f64).powi(2); Some(*s) }).collect();
    edc.reverse();
    let at = |db: f64| edc.iter().position(|e| *e < edc[0] * 10f64.powf(db / 10.0)).unwrap() as f32 / FS;
    3.0 * (at(-25.0) - at(-5.0))
}

#[test]
fn rooms_decay_as_specified() {
    let mut e = engine(FS, 1);
    for (kind, distance, low, mid) in [(RoomKind::Studio, 2.0, 0.30, 0.24), (RoomKind::Living, 2.0, 0.52, 0.45), (RoomKind::Chamber, 2.2, 0.98, 0.98), (RoomKind::Hall, 4.0, 2.20, 1.95)] {
        let ir = impulse(&mut e, &Settings { distance, room: room(kind), ..Default::default() }, (FS * 2.5 * low) as usize);
        for (f, rt) in [(250.0, low), (1000.0, mid)] {
            let t = 0.5 * (decay_time(&ir[0], f) + decay_time(&ir[1], f));
            assert!((t / rt - 1.0).abs() < 0.2, "{kind:?} at {f} Hz: {t} s instead of {rt} s");
        }
    }
}

#[test]
fn reverberation_is_dense_early_and_different_at_the_two_ears() {
    let mut e = engine(FS, 1);
    for (kind, distance) in [(RoomKind::Studio, 2.0), (RoomKind::Living, 2.0), (RoomKind::Chamber, 2.2)] {
        let ir = impulse(&mut e, &Settings { distance, room: room(kind), ..Default::default() }, 24_000);
        // Abel & Huang's echo density: share of samples outside one standard deviation, 1 = like noise.
        let window = &ir[0][(0.015 * FS) as usize..(0.035 * FS) as usize];
        let sd = (window.iter().map(|v| v * v).sum::<f32>() / window.len() as f32).sqrt();
        let density = window.iter().filter(|v| v.abs() > sd).count() as f32 / window.len() as f32 / 0.3173;
        assert!(density > 0.65, "{kind:?}: {density}");
        // Ear signals of a diffuse field are unrelated above ~1 kHz.
        let high: Vec<Vec<f32>> = ir.iter().map(|x| x.windows(2).map(|w| w[1] - 0.9 * w[0]).skip((0.06 * FS) as usize).take(8000).collect()).collect();
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let power = (dot(&high[0], &high[0]) * dot(&high[1], &high[1])).sqrt();
        let coherence = (0..48).map(|lag| dot(&high[0][lag..], &high[1]).abs().max(dot(&high[1][lag..], &high[0]).abs())).fold(0.0, f32::max) / power;
        assert!(coherence < 0.35, "{kind:?}: interaural coherence {coherence}");
    }
}

/// Energy far away from a 1 kHz tone, relative to the tone, dB. Clicks and zipper noise end up there.
fn clicks(tone: &[f32]) -> f32 {
    let n = tone.len() as f32;
    let hann: Vec<f32> = tone.iter().enumerate().map(|(i, v)| v * (PI * i as f32 / n).sin().powi(4)).collect();
    level(&hann, FS, 2500.0, 14_000.0) - level(&hann, FS, 960.0, 1040.0)
}

/// Play a 1 kHz tone (2 s) with settings that depend on the time in samples.
fn tone_with(settings: impl Fn(usize) -> Settings) -> [Vec<f32>; 2] {
    let x: Vec<f32> = (0..96_000).map(|i| 0.5 * (TAU * 1000.0 * i as f32 / FS).sin()).collect();
    let mut e = engine(FS, 1);
    let mut out = [vec![0.0; x.len()], vec![0.0; x.len()]];
    let [l, r] = &mut out;
    for (i, ((x, l), r)) in x.chunks(256).zip(l.chunks_mut(256)).zip(r.chunks_mut(256)).enumerate() {
        e.process(&settings(i * 256), &[x], l, r);
    }
    out
}

#[test]
fn moving_sources_do_not_click() {
    // One turn per second.
    let azimuth = |t: usize| (t as f32 / FS * 360.0 + 180.0).rem_euclid(360.0) - 180.0;
    for kind in [RoomKind::Off, RoomKind::Studio] {
        for mix in [false, true] {
            let out = tone_with(|t| Settings { azimuth: azimuth(t), mix, room: room(kind), ..Default::default() });
            let noise = clicks(&out[0][24_000..89_536]);
            assert!(noise < -80.0, "{kind:?}, mix {mix}: {noise} dB");
        }
        // To the ear and away again within a second.
        let distance = |t: usize| 0.2 + 3.0 * (PI * t as f32 / FS).cos().powi(2);
        let out = tone_with(|t| Settings { azimuth: 90.0, distance: distance(t), room: room(kind), ..Default::default() });
        let noise = clicks(&out[0][24_000..89_536]);
        assert!(noise < -80.0, "{kind:?}, coming closer: {noise} dB");
    }
}

#[test]
fn a_sudden_jump_does_not_click() {
    const JUMP: usize = 48_128;
    for kind in [RoomKind::Off, RoomKind::Studio] {
        let azimuth = |t: usize| if t < JUMP { 0.0 } else { 90.0 };
        let out = tone_with(|t| Settings { azimuth: azimuth(t), room: room(kind), ..Default::default() });
        for ear in &out {
            // A hard switch between the two positions reads -55 to -62 dB.
            let noise = clicks(&ear[JUMP - 3072..JUMP + 5120]);
            assert!(noise < -75.0, "{kind:?}: {noise} dB");
        }
        if kind == RoomKind::Off {
            // Nor may the signal rise faster than the tone does at either end. (Not in a room: there the
            // tone is louder at some of the positions in between.)
            let step = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            for ear in &out {
                let steady = step(&ear[JUMP - 9600..JUMP]).max(step(&ear[JUMP + 9600..]));
                let excess = 20.0 * (step(&ear[JUMP..JUMP + 9600]) / steady).log10();
                assert!(excess < 0.5, "{excess} dB above the steady tone");
            }
        }
    }
}

#[test]
fn mix_mode_keeps_the_tone_and_survives_mono() {
    let mut e = engine(FS, 1);
    let mut ir = |az: f32| impulse(&mut e, &Settings { mix: true, ..dry(az, 0.0, 1.0) }, 1024);
    let bands = |x: &[f32]| -> Vec<f32> {
        let third = |i: i32| 1000.0 * 2f32.powf(i as f32 / 3.0);
        (-10..=10).map(|i| 10f32.powf(level(x, FS, third(i) * 0.891, third(i) * 1.122) / 10.0)).collect()
    };
    for az in [0.0, 20.0, 45.0, 90.0, 130.0, -60.0] {
        let [l, r] = ir(az);
        let both: Vec<f32> = bands(&l).iter().zip(bands(&r)).map(|(l, r)| l + r).collect();
        let mono: Vec<f32> = l.iter().zip(&r).map(|(l, r)| l + r).collect();
        let (lo, hi) = both.iter().fold((f32::MAX, 0.0f32), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(10.0 * (hi / lo).log10() < 1.0, "{az} degrees: the tone varies by {} dB", 10.0 * (hi / lo).log10());
        // A hard-panned signal reads 0 dB here, one in the middle +3 dB, the full set down to -9 dB.
        let worst = bands(&mono).iter().zip(&both).map(|(m, b)| 10.0 * (m / b).log10()).fold(f32::MAX, f32::min);
        assert!(worst > -1.5, "{az} degrees: {worst} dB is lost in mono");
    }
    // It still sounds from the side: above the bass the near ear is clearly louder, and in the bass it leads by
    // most of the 0.9 ms of a real head. (Higher up it leads by less, or the two ears would cancel in mono.)
    let side = ir(90.0);
    assert!(level(&side[0], FS, 1500.0, 8000.0) - level(&side[1], FS, 1500.0, 8000.0) > 14.0);
    let (l, r) = (spectrum(&side[0], 8192), spectrum(&side[1], 8192));
    let k = (200.0 * 8192.0 / FS) as usize;
    let lead = (l[k] * r[k].conj()).arg() / (TAU * k as f32 * FS / 8192.0);
    assert!(lead > 700e-6, "{} us", lead * 1e6);
    // But front and back are the same.
    assert!(difference(&ir(45.0), &ir(135.0)) < -60.0);
}

#[test]
fn switching_mix_mode_does_not_click() {
    const SWITCH: usize = 48_128;
    for kind in [RoomKind::Off, RoomKind::Studio] {
        for azimuth in [0.0, 90.0] {
            for first in [false, true] {
                let mix = |t: usize| (t < SWITCH) == first;
                let out = tone_with(|t| Settings { azimuth, mix: mix(t), room: room(kind), ..Default::default() });
                for ear in &out {
                    let noise = clicks(&ear[SWITCH - 3072..SWITCH + 5120]);
                    assert!(noise < -75.0, "{kind:?}, {azimuth} degrees, from {first}: {noise} dB");
                }
            }
        }
    }
}

#[test]
fn filters_fit_into_the_fft() {
    // What does not fit wraps around, and then the output depends on where in a hop the sound falls.
    let mut e = engine(FS, 1);
    for mix in [false, true] {
        for azimuth in [20.0, 90.0, -110.0] {
            for distance in [0.15, 0.3, 1.0, 5.0] {
                let s = Settings { mix, ..dry(azimuth, 0.0, distance) };
                let first = impulse(&mut e, &s, 512);
                for at in (1..64).step_by(6) {
                    let mut x = vec![0.0; at + 1];
                    x[at] = 1.0;
                    e.reset();
                    let later = render(&mut e, &s, &[&x], 511).map(|c| c[at..].to_vec());
                    let d = difference(&later, &first);
                    assert!(d < -52.0, "mix {mix}, {azimuth} degrees, {distance} m, {at} samples later: {d} dB");
                }
            }
        }
    }
}

#[test]
fn steady_tones_stay_pure() {
    // A bass note right at the ear, the hardest case: whatever is not the tone is distortion.
    for (f, limit) in [(60.0, -58.0), (1000.0, -58.0)] {
        for distance in [0.2, 1.5] {
            let x: Vec<f32> = (0..48_000).map(|i| 0.5 * (TAU * f * i as f32 / FS).sin()).collect();
            let out = render(&mut engine(FS, 1), &dry(90.0, 0.0, distance), &[&x], 0);
            let part = &out[0][12_000..44_768];
            let hann: Vec<f32> = part.iter().enumerate().map(|(i, v)| v * (PI * i as f32 / part.len() as f32).sin().powi(4)).collect();
            let power: Vec<f32> = spectrum(&hann, 32_768).iter().map(|c| c.norm_sqr()).collect();
            let near = |k: usize| (k as f32 * FS / 32_768.0 - f).abs() < 12.0;
            let sum = |tone: bool| (4..power.len()).filter(|k| near(*k) == tone).map(|k| power[k]).sum::<f32>();
            let d = 10.0 * (sum(false) / sum(true)).log10();
            assert!(d < limit, "{f} Hz at {distance} m: {d} dB");
        }
    }
}

#[test]
fn turning_the_head_equals_moving_the_source() {
    let base = Settings { head_yaw: 0.0, ..dry(0.0, 0.0, 2.0) };
    let mut e = engine(FS, 1);
    let mut same = |a: Settings, b: Settings| difference(&impulse(&mut e, &a, 1024), &impulse(&mut e, &b, 1024));
    // Positive yaw turns left, positive pitch looks up, positive roll leans right.
    assert!(same(Settings { azimuth: 50.0, head_yaw: 30.0, ..base }, Settings { azimuth: 20.0, ..base }) < -50.0);
    assert!(same(Settings { elevation: 30.0, head_pitch: 30.0, ..base }, base) < -50.0);
    assert!(same(Settings { azimuth: 90.0, head_roll: 40.0, ..base }, Settings { azimuth: 90.0, elevation: -40.0, ..base }) < -50.0);
}

#[test]
fn stereo_channels_sit_left_and_right_of_the_centre() {
    let (one, none) = ([1.0f32], [0.0f32]);
    for kind in [RoomKind::Off, RoomKind::Studio] {
        let s = Settings { azimuth: 10.0, width: 80.0, room: room(kind), ..Default::default() };
        let mut stereo = engine(FS, 2);
        for (input, azimuth) in [([&one[..], &none[..]], 50.0), ([&none[..], &one[..]], -30.0)] {
            stereo.reset();
            let ir = render(&mut stereo, &s, &input, 511);
            let mut mono = impulse(&mut engine(FS, 1), &Settings { azimuth, ..s }, 512);
            // Both channels share the level that suits their mean, so that the pair keeps its balance.
            let energy = |h: &[Vec<f32>; 2]| h.iter().flatten().map(|v| v * v).sum::<f32>();
            let gain = (energy(&ir) / energy(&mono)).sqrt();
            assert!((20.0 * gain.log10() + 3.0).abs() < 0.5, "{kind:?} {azimuth}: {gain}");
            mono.iter_mut().flatten().for_each(|v| *v *= gain);
            // The late field differs on purpose: each channel gets its own.
            let limit = if kind == RoomKind::Off { -80.0 } else { -8.0 };
            assert!(difference(&ir, &mono) < limit, "{kind:?} {azimuth}: {}", difference(&ir, &mono));
        }
    }
}

#[test]
fn sample_rates_sound_alike() {
    let measure = |fs: f32| {
        let mut e = engine(fs, 1);
        let ir = impulse(&mut e, &dry(60.0, 20.0, 2.0), 4096);
        let bands = [200.0, 500.0, 1200.0, 3000.0, 7000.0, 12_000.0];
        let audible = bands.into_iter().filter(|f| f * 1.3 < 0.45 * fs);
        (itd(&ir, fs), audible.map(|f| [0, 1].map(|ear| level(&ir[ear], fs, f, f * 1.3))).collect::<Vec<_>>())
    };
    let (itd_48, levels_48) = measure(FS);
    // Rates that only a test host would use must at least work.
    for fs in [1_000.0, 1234.57, 8_000.0, 768_000.0] {
        let ir = impulse(&mut engine(fs, 1), &Settings { azimuth: 90.0, room: room(RoomKind::Hall), ..Default::default() }, 2048);
        assert!(ir.iter().flatten().all(|v| v.is_finite() && v.abs() < 2.0));
        assert!(level(&ir[0], fs, 0.1 * fs, 0.4 * fs) > -60.0, "{fs}");
    }
    for fs in [22_050.0, 44_100.0, 88_200.0, 96_000.0, 192_000.0, 384_000.0] {
        let (itd, levels) = measure(fs);
        assert!((itd - itd_48).abs() < 1.2e-5, "{fs}: ITD {itd} instead of {itd_48}");
        assert!(levels.len() >= 5);
        for (a, b) in levels.iter().flatten().zip(levels_48.iter().flatten()) {
            assert!((a - b).abs() < 1.0, "{fs}: {levels:?} instead of {levels_48:?}");
        }
    }
}
