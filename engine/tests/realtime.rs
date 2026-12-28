//! What a host may do to the engine: any block size, bad samples, wild automation, no allocations.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f32::consts::{PI, TAU};

use common::*;
use spatializer_engine::{Bypass, HrtfOptions, Limiter, RoomConfig, RoomKind, Settings};

struct Counting;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn note() {
    let _ = COUNT.try_with(|c| c.set(c.get().map(|n| n + 1)));
}

// SAFETY: forwards everything to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note();
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note();
        System.dealloc(p, l)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations and deallocations made by `f` on this thread.
fn allocations(f: impl FnOnce()) -> usize {
    COUNT.set(Some(0));
    f();
    COUNT.take().unwrap()
}

#[test]
fn never_allocates_while_processing() {
    let mut e = engine(48_000.0, 2);
    let other = hrtf(48_000.0, PLAIN);
    let x = noise(480);
    let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
    assert!(allocations(|| drop(vec![0u8; 8])) == 2, "the counter itself must work");
    let mut old = None;
    let mut limiter = Limiter::new(48_000.0);
    let mut bypass = Bypass::new(48_000.0, e.latency() + limiter.latency());
    let n = allocations(|| {
        for i in 0..400 {
            let kind = [RoomKind::Studio, RoomKind::Hall, RoomKind::Off, RoomKind::Living][i / 100];
            let s = Settings {
                azimuth: i as f32 * 7.0,
                elevation: (i as f32 * 0.3).sin() * 80.0,
                distance: 0.2 + (i % 50) as f32,
                doppler: i % 60 > 30,
                mix: i % 40 > 20,
                room: RoomConfig { kind, size: 1.0 + (i / 50) as f32 * 0.1, decay: 1.0 },
                ..Default::default()
            };
            e.process(&s, &[&x, &x], &mut l, &mut r);
            // Falling and rising levels fill the limiter's memory in every way.
            let boost = 1.0 + (i % 23) as f32;
            l.iter_mut().zip(&mut r).enumerate().for_each(|(n, (l, r))| (*l, *r) = (*l * boost, *r * n as f32 * 0.01));
            limiter.process(i % 90 < 80, &mut l, &mut r);
            bypass.process(i % 30 > 20, [&x, &x], &mut l, &mut r);
            if i == 150 {
                old = Some(e.set_hrtf(other.clone()));
            }
            if i == 300 {
                e.reset();
                limiter.reset();
                bypass.reset();
            }
        }
    });
    assert_eq!(n, 0);
}

#[test]
fn block_size_does_not_matter() {
    let x = noise(9000);
    for mix in [false, true] {
        let s = Settings { azimuth: 35.0, elevation: 10.0, mix, ..Default::default() };
        let mut reference: Option<[Vec<f32>; 2]> = None;
        for block in [9000, 1, 17, 64, 480, 1024] {
            let mut e = engine(48_000.0, 1);
            let mut out = [vec![0.0; x.len()], vec![0.0; x.len()]];
            let [l, r] = &mut out;
            let mut limiter = Limiter::new(48_000.0);
            for ((x, l), r) in x.chunks(block).zip(l.chunks_mut(block)).zip(r.chunks_mut(block)) {
                e.process(&s, &[x], l, r);
                l.iter_mut().chain(&mut *r).for_each(|v| *v *= 2.0);
                limiter.process(true, l, r);
            }
            assert!(out[0].iter().any(|v| v.abs() > 0.1));
            assert!(*reference.get_or_insert_with(|| out.clone()) == out, "block size {block} changes the output, mix {mix}");
        }
    }
}

#[test]
fn bad_samples_do_no_lasting_harm() {
    let s = Settings::default();
    let mut x = noise(4800);
    let mut clean = x.clone();
    for (i, bad) in [(100, f32::NAN), (1000, f32::INFINITY), (2000, f32::NEG_INFINITY)] {
        x[i] = bad;
        clean[i] = 0.0;
    }
    let a = render(&mut engine(48_000.0, 1), &s, &[&x], 9600);
    let b = render(&mut engine(48_000.0, 1), &s, &[&clean], 9600);
    assert!(a == b);
    // The limiter sees what the gain has made of the engine's output, which can overflow.
    let limited = |x: &[f32]| {
        let (mut l, mut r) = (x.to_vec(), x.to_vec());
        Limiter::new(48_000.0).process(true, &mut l, &mut r);
        l
    };
    assert!(limited(&x) == limited(&clean));
}

#[test]
fn reset_forgets_everything() {
    let mut e = engine(48_000.0, 1);
    let s = Settings { azimuth: -70.0, room: room(RoomKind::Hall), ..Default::default() };
    let fresh = impulse(&mut e, &s, 24_000);
    render(&mut e, &Settings { azimuth: 120.0, distance: 9.0, ..Default::default() }, &[&noise(20_000)], 0);
    assert!(difference(&impulse(&mut e, &s, 24_000), &fresh) < -100.0);
    // Silence in, exact silence out.
    e.reset();
    assert!(render(&mut e, &s, &[&[0.0; 5000]], 0).iter().flatten().all(|v| *v == 0.0));
}

#[test]
fn wild_automation_stays_bounded() {
    let x = noise(256);
    let mut e = engine(48_000.0, 2);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    let random = noise(20_000);
    let mut it = random.iter().cycle();
    let mut next = |lo: f32, hi: f32| lo + (hi - lo) * (it.next().unwrap() * 0.5 + 0.5);
    let kinds = [RoomKind::Off, RoomKind::Studio, RoomKind::Living, RoomKind::Chamber, RoomKind::Hall];
    let mut peak = 0.0f32;
    for i in 0..1500 {
        let s = Settings {
            azimuth: next(-180.0, 180.0),
            elevation: next(-90.0, 90.0),
            distance: next(0.0, 40.0),
            width: next(0.0, 180.0),
            room: RoomConfig { kind: kinds[(i / 40) % 5], size: next(0.5, 2.0).round(), decay: 1.0 },
            room_level: next(0.0, 2.0),
            head_size: next(0.8, 1.2),
            head_yaw: next(-180.0, 180.0),
            head_pitch: next(-90.0, 90.0),
            head_roll: next(-180.0, 180.0),
            doppler: i % 7 == 0,
            mix: i % 11 > 5,
        };
        e.process(&s, &[&x, &x], &mut l, &mut r);
        peak = l.iter().chain(&r).fold(peak, |p, v| if v.is_finite() { p.max(v.abs()) } else { f32::INFINITY });
    }
    assert!(peak < 6.0, "peak {peak}");
}

#[test]
fn swapping_hrtfs_and_rooms_is_smooth() {
    // A click would show up as energy far away from a steady tone.
    let fs = 48_000.0;
    let x: Vec<f32> = (0..96_000).map(|i| 0.5 * (TAU * 500.0 * i as f32 / fs).sin()).collect();
    let mut e = engine(fs, 1);
    let mut old = Vec::new();
    let mut out = vec![0.0; x.len()];
    let mut right = vec![0.0; 480];
    for (i, (x, l)) in x.chunks(480).zip(out.chunks_mut(480)).enumerate() {
        let kind = if i < 130 { RoomKind::Studio } else { RoomKind::Chamber };
        e.process(&Settings { azimuth: 30.0, room: room(kind), ..Default::default() }, &[x], l, &mut right);
        if i == 80 {
            old.push(e.set_hrtf(hrtf(fs, HrtfOptions { consensus: 0.0, contrast: 1.0, ear_size: 1.1 })));
        }
    }
    let part = |a: usize, b: usize| {
        let hann: Vec<f32> = out[a..b].iter().enumerate().map(|(i, v)| v * (PI * i as f32 / (b - a) as f32).sin().powi(4)).collect();
        level(&hann, fs, 3000.0, 12_000.0) - level(&hann, fs, 450.0, 550.0)
    };
    let (steady, swap, change) = (part(24_000, 34_000), part(33_500, 43_500), part(58_000, 74_000));
    assert!(swap < -75.0 && change < -75.0, "steady {steady}, HRTF swap {swap}, room change {change}");
}
