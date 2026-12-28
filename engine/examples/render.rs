//! Offline renderer for listening tests and measurements.
//!
//!   cargo run --release -p spatializer-engine --example render -- IN.wav OUT.wav [key=value ...]
//!
//! IN may be `impulse` to capture the binaural impulse response (add fs=48000 to choose the rate).
//! Continuous keys take a constant or a sweep over the length of the input: `az=30` or `az=0..360`.
//!   az el dist width level head yaw pitch roll      position, width (deg), room level, head size
//!   room=off|studio|living|chamber|hall  size=1 decay=1  doppler=1  mix=1 (mix mode)
//!   consensus=1 contrast=1.3 ear=1                   HRTF options
//!   gain=0 (dB)  limit=1 (limiter)  tail=1.5 (s)  mono=1 (downmix)  block=512 (processing block size)
//! OUT is 32-bit float stereo, latency-compensated and never normalised. Unlike in the plugin the limiter is off
//! unless asked for, so that measurements see the engine alone.

use std::{collections::HashMap, sync::Arc, time::Instant};

use spatializer_engine::{Engine, HrtfOptions, HrtfSet, Limiter, RoomConfig, RoomKind, Settings};

fn read(path: &str, fs: f32) -> (Vec<Vec<f32>>, f32) {
    if path == "impulse" {
        let mut x = vec![0.0; 256];
        x[0] = 1.0;
        return (vec![x], fs);
    }
    let mut wav = hound::WavReader::open(path).expect("cannot open input");
    let spec = wav.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => wav.samples::<f32>().map(Result::unwrap).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            wav.samples::<i32>().map(|s| s.unwrap() as f32 * scale).collect()
        }
    };
    let n = spec.channels as usize;
    let channels = (0..n.min(2)).map(|c| samples.iter().skip(c).step_by(n).copied().collect()).collect();
    (channels, spec.sample_rate as f32)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args.len() >= 2, "usage: render IN.wav|impulse OUT.wav [key=value ...]");
    let opts: HashMap<&str, &str> = args[2..].iter().map(|a| a.split_once('=').expect("options look like key=value")).collect();
    let known = "az el dist width level head yaw pitch roll room size decay doppler consensus contrast ear gain limit tail mono block fs mix";
    for key in opts.keys() {
        assert!(known.split(' ').any(|k| k == *key), "unknown option {key}; known: {known}");
    }
    let sweep = |key: &str, default: f32, t: f32| -> f32 {
        let Some(v) = opts.get(key) else { return default };
        let num = |s: &str| s.parse::<f32>().unwrap_or_else(|_| panic!("{key}: bad number {s}"));
        match v.split_once("..") {
            Some((a, b)) => num(a) + (num(b) - num(a)) * t,
            None => num(v),
        }
    };
    let num = |key: &str, default: f32| sweep(key, default, 0.0);

    let (mut input, fs) = read(&args[0], num("fs", 48_000.0));
    if num("mono", 0.0) > 0.0 && input.len() == 2 {
        input = vec![input[0].iter().zip(&input[1]).map(|(a, b)| 0.5 * (a + b)).collect()];
    }
    let length = input[0].len();
    let room = RoomConfig {
        kind: match *opts.get("room").unwrap_or(&"studio") {
            "off" => RoomKind::Off,
            "studio" => RoomKind::Studio,
            "living" => RoomKind::Living,
            "chamber" => RoomKind::Chamber,
            "hall" => RoomKind::Hall,
            other => panic!("unknown room {other}"),
        },
        size: num("size", 1.0),
        decay: num("decay", 1.0),
    };
    let hrtf = HrtfOptions { consensus: num("consensus", 1.0), contrast: num("contrast", 1.3), ear_size: num("ear", 1.0) };
    let started = Instant::now();
    let set = HrtfSet::build(fs, Engine::fft_len(fs), &hrtf);
    let built = started.elapsed();
    let mut engine = Engine::with_hrtf(fs, input.len(), Arc::new(set));

    let mut limiter = (num("limit", 0.0) > 0.0).then(|| Limiter::new(fs));

    let latency = engine.latency() + limiter.as_ref().map_or(0, Limiter::latency);
    let block = num("block", 512.0) as usize;
    let total = length + latency + (num("tail", 1.5) * fs) as usize;
    input.iter_mut().for_each(|c| c.resize(total, 0.0));
    let (mut left, mut right) = (vec![0.0f32; total], vec![0.0f32; total]);
    let gain = 10f32.powf(num("gain", 0.0) / 20.0);
    let d = Settings::default();
    let started = Instant::now();
    for at in (0..total).step_by(block) {
        let end = (at + block).min(total);
        let t = (at as f32 / length as f32).min(1.0);
        let settings = Settings {
            azimuth: sweep("az", d.azimuth, t),
            elevation: sweep("el", d.elevation, t),
            distance: sweep("dist", d.distance, t),
            width: sweep("width", d.width, t),
            room,
            room_level: sweep("level", d.room_level, t),
            head_size: sweep("head", d.head_size, t),
            head_yaw: sweep("yaw", d.head_yaw, t),
            head_pitch: sweep("pitch", d.head_pitch, t),
            head_roll: sweep("roll", d.head_roll, t),
            doppler: num("doppler", 0.0) > 0.0,
            mix: num("mix", 0.0) > 0.0,
        };
        let block: Vec<&[f32]> = input.iter().map(|c| &c[at..end]).collect();
        let (left, right) = (&mut left[at..end], &mut right[at..end]);
        engine.process(&settings, &block, left, right);
        left.iter_mut().chain(right.iter_mut()).for_each(|s| *s *= gain);
        if let Some(limiter) = &mut limiter {
            limiter.process(true, left, right);
        }
    }
    let took = started.elapsed().as_secs_f64();

    let spec = hound::WavSpec { channels: 2, sample_rate: fs as u32, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut out = hound::WavWriter::create(&args[1], spec).expect("cannot create output");
    let mut peak = 0.0f32;
    for (l, r) in left[latency..].iter().zip(&right[latency..]) {
        for s in [l, r] {
            peak = peak.max(s.abs());
            out.write_sample(*s).unwrap();
        }
    }
    out.finalize().unwrap();
    println!(
        "{} -> {}  peak {:+.1} dBFS, {:.2} % of real time, filters built in {:.0} ms",
        args[0], args[1], 20.0 * peak.max(1e-9).log10(), 100.0 * took / (total as f64 / fs as f64), built.as_secs_f64() * 1e3
    );
}
