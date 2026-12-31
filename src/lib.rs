//! VST3/CLAP plugin around [`spatializer_engine`]. All signal processing lives in that crate, the window in
//! [`editor`].

#[cfg(target_os = "macos")]
mod audio_unit;
mod clap_entry;
mod controls;
mod editor;
#[cfg(all(test, windows))]
mod editor_smoke;
mod filters;
mod help;
mod params;
mod tap;

use std::sync::Arc;
use std::time::{Duration, Instant};

use nice_plug::plugin::ParamValue;
use nice_plug::prelude::*;
use nice_plug_egui::EguiEditor;
use spatializer_engine::{Bypass, Engine, Limiter};

use editor::{EditorShared, SpatializerApp};
use filters::{FilterThread, HrtfKey, Pace};
use params::SpatializerParams;

/// Samples handed to the engine at a time; host blocks may have any length.
const CHUNK: usize = 256;

/// How long the start may wait for the right filters. Then the sound has to begin, even on a computer so busy that they
/// are not ready. The tests are not about that, although they may keep it busy themselves.
const START_PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 3 });

/// Level of this engine relative to versions 0.1 and 0.2 at 1 m without a room: -2.3 dB on average over four
/// signals and six directions, and within 1.4 dB of that for each of them.
const LEVEL_SINCE_0_2: f32 = 0.769;

struct Spatializer {
    params: Arc<SpatializerParams>,
    chain: Option<Chain>,
    input: [[f32; CHUNK]; 2],
    /// What the filters in use were built for.
    loaded: HrtfKey,
    filters: FilterThread,
    pace: Pace,
    /// No sound yet since the last reset.
    starting: bool,
    editor: Arc<EditorShared>,
}

/// What the sound runs through, in this order. The gain comes after the engine.
struct Chain {
    engine: Engine,
    limiter: Limiter,
    bypass: Bypass,
}

/// Samples by which the sound comes out late at this sample rate, whatever the settings.
fn latency(sample_rate: f32) -> usize {
    Engine::latency_at(sample_rate) + Limiter::latency_at(sample_rate)
}

impl Chain {
    fn new(key: HrtfKey, channels: usize) -> Self {
        let engine = Engine::with_hrtf(key.sample_rate, channels, key.build());
        let limiter = Limiter::new(key.sample_rate);
        let bypass = Bypass::new(key.sample_rate, latency(key.sample_rate));
        Self { engine, limiter, bypass }
    }

    fn reset(&mut self) {
        self.engine.reset();
        self.limiter.reset();
        self.bypass.reset();
    }
}

impl Default for Spatializer {
    fn default() -> Self {
        let params = Arc::new(SpatializerParams::default());
        Self {
            filters: FilterThread::new(params.clone()),
            params,
            chain: None,
            input: [[0.0; CHUNK]; 2],
            loaded: HrtfKey::default(),
            pace: Pace::new(),
            starting: true,
            editor: Arc::default(),
        }
    }
}

impl Plugin for Spatializer {
    const NAME: &'static str = "Binaura";
    const VENDOR: &'static str = "Binaura";
    const URL: &'static str = env!("CARGO_PKG_HOMEPAGE");
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            names: PortNames { layout: Some("Stereo to binaural"), ..PortNames::const_default() },
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(2),
            names: PortNames { layout: Some("Mono to binaural"), ..PortNames::const_default() },
            ..AudioIOLayout::const_default()
        },
    ];

    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type Editor = EguiEditor<SpatializerApp>;
    type SysExMessage = ();
    type BackgroundTask = (); // See `filters` for why this is not used.

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        editor::create(self.params.clone(), self.editor.clone())
    }

    /// Versions 0.1 and 0.2 had no distance, no room and no limiter, and 0.1 stored Cartesian coordinates (labelled
    /// as degrees). Translate their sessions so that sources stay where they were and as loud as they were.
    fn filter_state(state: &mut PluginState) {
        let mut old = |id: &str| match state.params.remove(id) {
            Some(ParamValue::F32(v)) => Some(v / -180.0 + 0.001),
            _ => None,
        };
        if let (Some(x), Some(y), Some(z)) = (old("FrontBack"), old("LeftRight"), old("UpDown")) {
            let mut set = |id: &str, value| state.params.insert(id.to_owned(), ParamValue::F32(value));
            set("azimuth", y.atan2(x).to_degrees());
            set("elevation", z.atan2(x.hypot(y)).to_degrees());
            set("width", 0.0);
        }
        // Every later version stores the room.
        if !state.params.contains_key("azimuth") || state.params.contains_key("room") {
            return;
        }
        state.params.insert("distance".to_owned(), ParamValue::F32(1.0));
        state.params.insert("room".to_owned(), ParamValue::String("off".to_owned()));
        state.params.insert("limiter".to_owned(), ParamValue::Bool(false));
        if let Some(ParamValue::F32(gain)) = state.params.get_mut("gain") {
            *gain /= LEVEL_SINCE_0_2;
        }
    }

    fn activate(
        &mut self,
        layout: &AudioIOLayout,
        config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        if !Engine::RATES.contains(&config.sample_rate) {
            nice_error!("Unsupported sample rate: {} Hz", config.sample_rate);
            return false;
        }
        let channels = layout.main_input_channels.map_or(2, NonZeroU32::get) as usize;
        let key = HrtfKey { sample_rate: config.sample_rate, options: self.params.hrtf_options() };
        // Hosts call this often; only start over if something relevant changed.
        if key != self.loaded || self.chain.as_ref().map(|c| c.engine.channels()) != Some(channels) {
            self.chain = Some(Chain::new(key, channels));
            self.loaded = key;
            self.filters.starts_with(key);
        }
        context.set_latency_samples(latency(config.sample_rate) as u32);
        self.editor.set_mono_input(channels == 1);
        self.editor.tap.set_rate(config.sample_rate);
        true
    }

    fn reset(&mut self) {
        if let Some(chain) = &mut self.chain {
            chain.reset();
        }
        self.starting = true;
        self.pace = Pace::new();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        _context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let Some(Chain { engine, limiter, bypass }) = &mut self.chain else {
            return ProcessStatus::Error("processing before initialization");
        };

        // New filters come in while the old ones play on. Two cases have to wait for them: the start, when settings
        // may just have been loaded, and an export, which would be seconds further on by the time they are ready.
        let spare = self.pace.advance(buffer.samples() as f64 / self.loaded.sample_rate as f64);
        let patience = if self.starting { START_PATIENCE } else { spare };
        self.starting = false;
        let until = Instant::now() + patience;
        // While somebody keeps turning a knob the filters never catch up. One set may be lying ready and one be in the
        // making, but the third is from after this began.
        let mut sets = 0;
        while sets < 3 && self.loaded.options != self.params.hrtf_options() {
            let loaded = &mut self.loaded;
            let collected = self.filters.collect(|key, set| {
                *loaded = key;
                engine.set_hrtf(set)
            });
            if collected {
                sets += 1;
            } else if patience.is_zero() || !self.filters.wait(until) {
                break;
            }
        }

        let settings = self.params.settings();
        let channels = engine.channels();
        let [left, right] = buffer.as_slice() else {
            return ProcessStatus::Error("expected a stereo output");
        };
        let editor_open = self.editor.is_open();
        let mut audible = false;
        for (left, right) in left.chunks_mut(CHUNK).zip(right.chunks_mut(CHUNK)) {
            let n = left.len();
            self.input[0][..n].copy_from_slice(left);
            // On a mono track the host's second channel is only there for the output.
            self.input[1][..n].copy_from_slice(if channels == 1 { left } else { right });
            let input = [&self.input[0][..n], &self.input[1][..n]];
            engine.process(&settings, &input[..channels], left, right);
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let gain = self.params.gain.smoothed.next();
                *l *= gain;
                *r *= gain;
            }
            let held_back = limiter.process(self.params.limiter.value(), left, right);
            // Everything above keeps running, so that switching back is seamless.
            bypass.process(self.params.bypass.value(), input, left, right);
            if editor_open {
                self.editor.limited(held_back);
                self.editor.tap.write(input, [left, right]);
                audible |= left.iter().chain(right.iter()).any(|v| v.abs() > 1e-4);
            }
        }
        // Only wake the window for sound (above -80 dBFS). It keeps itself awake until its display has settled.
        if audible {
            self.editor.request_repaint();
        }
        ProcessStatus::Tail((engine.tail() + limiter.latency()) as u32)
    }
}

// The ids are from the time when the plugin was called Spatializer. Projects find it by them: never change them.

impl ClapPlugin for Spatializer {
    const CLAP_ID: &'static str = "edu.gatech.ase-project";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Binaural spatializer for headphones");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::Stereo,
        ClapFeature::Mono,
        ClapFeature::Utility,
    ];
}

impl Vst3Plugin for Spatializer {
    const VST3_CLASS_ID: [u8; 16] = *b"ASE-Spatial-Plug";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Tools];
}

nice_export_vst3!(Spatializer);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{parse_azimuth, parse_elevation};
    use nice_plug::context::{process::SendEventError, PluginApi};
    use spatializer_engine::HrtfOptions;
    use spatializer_ui::{format_azimuth, format_elevation};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Stands in for the host's side of a process call.
    struct Host(Transport);

    impl ActivateContext<Spatializer> for Host {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Vst3
        }
        fn execute(&self, _task: ()) {}
        fn set_latency_samples(&self, _samples: u32) {}
        fn set_current_voice_capacity(&self, _capacity: u32) {}
    }

    impl ProcessContext<Spatializer> for Host {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Vst3
        }
        fn execute_background(&self, _task: ()) {
            panic!("see `filters` for why this must not be used");
        }
        fn execute_gui(&self, _task: ()) {}
        fn transport(&self) -> &Transport {
            &self.0
        }
        fn next_event(&mut self) -> Option<PluginNoteEvent<Spatializer>> {
            None
        }
        fn try_send_event(
            &mut self,
            _event: PluginNoteEvent<Spatializer>,
        ) -> Result<(), (PluginNoteEvent<Spatializer>, SendEventError)> {
            Ok(())
        }
        fn set_latency_samples(&self, _samples: u32) {}
        fn request_restart(&self) {}
        fn set_current_voice_capacity(&self, _capacity: u32) {}
    }

    const RATE: f32 = 48_000.0;

    fn activate(plugin: &mut Spatializer) {
        let config = BufferConfig {
            sample_rate: RATE,
            min_buffer_size: None,
            max_buffer_size: 512,
            process_mode: ProcessMode::Realtime,
        };
        for (_, param, _) in plugin.params.param_map() {
            unsafe { param._internal_update_smoother(RATE, true) };
        }
        let mut host = Host(Transport::new(RATE));
        assert!(plugin.activate(&Spatializer::AUDIO_IO_LAYOUTS[0], &config, &mut host));
        plugin.reset();
    }

    fn set(plugin: &Spatializer, id: &str, normalized: f32) {
        set_in(&plugin.params, id, normalized);
    }

    fn set_in(params: &SpatializerParams, id: &str, normalized: f32) {
        let param = params.param_map().into_iter().find(|p| p.0 == id).unwrap().1;
        unsafe {
            param._internal_set_normalized_value(normalized);
            param._internal_update_smoother(RATE, true);
        }
    }

    /// Sends blocks of a repeating noise through as fast as possible, which is what an export does.
    fn export(plugin: &mut Spatializer, blocks: usize) -> Vec<f32> {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * 0.2 - 0.1
        };
        let input: [Vec<f32>; 2] = std::array::from_fn(|_| (0..512).map(|_| noise()).collect());
        let mut heard = vec![];
        for _ in 0..blocks {
            let [mut left, mut right] = input.clone();
            let mut buffer = Buffer::default();
            unsafe { buffer.set_slices(512, |slices| *slices = vec![&mut left, &mut right]) };
            let mut aux = AuxiliaryBuffers { inputs: &mut [], outputs: &mut [] };
            plugin.process(&mut buffer, &mut aux, &mut Host(Transport::new(RATE)));
            heard.extend(left.into_iter().chain(right));
        }
        assert!(heard.iter().all(|v| v.is_finite()) && heard.iter().any(|v| v.abs() > 0.01));
        heard
    }

    /// Hosts load the settings of a session before or after they start the plugin.
    #[test]
    fn a_session_sounds_right_from_the_first_sample() {
        let settings = [("ears", 1.0), ("contrast", 0.1), ("ear_size", 0.9), ("azimuth", 0.7), ("room", 0.0)];
        let mut early = Spatializer::default();
        settings.iter().for_each(|(id, v)| set(&early, id, *v));
        activate(&mut early);
        let mut late = Spatializer::default();
        activate(&mut late);
        settings.iter().for_each(|(id, v)| set(&late, id, *v));
        assert!(export(&mut early, 20) == export(&mut late, 20));
    }

    /// Whoever turns a knob while the sound starts must not hold it up.
    #[test]
    fn a_turning_knob_does_not_block_the_start() {
        let mut plugin = Spatializer::default();
        activate(&mut plugin);
        let before = Instant::now();
        plugin.loaded.build();
        let one_set = before.elapsed();
        let (params, done) = (plugin.params.clone(), AtomicBool::new(false));
        let waited = std::thread::scope(|scope| {
            scope.spawn(|| {
                let sizes = (0..1000).cycle().map(|i| i as f32 / 1000.0);
                for size in sizes.take_while(|_| !done.load(Ordering::Relaxed)) {
                    set_in(&params, "ear_size", size);
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            std::thread::sleep(Duration::from_millis(20));
            let before = Instant::now();
            export(&mut plugin, 1);
            done.store(true, Ordering::Relaxed);
            before.elapsed()
        });
        assert!(waited < one_set * 6 + Duration::from_millis(500), "{waited:?} at {one_set:?} for a set of filters");
    }

    #[test]
    fn an_export_waits_for_new_ears() {
        let run = |change: bool| {
            let mut plugin = Spatializer::default();
            activate(&mut plugin);
            let mut heard = export(&mut plugin, 100);
            // Even if this computer is too busy to be faster than real time.
            plugin.pace = Pace::ahead_by(20.0);
            set(&plugin, "ears", if change { 1.0 } else { 0.0 });
            heard.extend(export(&mut plugin, 20));
            heard
        };
        let (first, second, without) = (run(true), run(true), run(false));
        assert!(first == second, "two exports differ");
        // The change is heard within the block after it.
        let differs = first.iter().zip(&without).position(|(a, b)| a != b).unwrap() / 1024;
        assert!((100..=101).contains(&differs), "new ears in block {differs}");
    }

    fn number(state: &PluginState, id: &str) -> f32 {
        match state.params[id] {
            ParamValue::F32(v) => v,
            _ => panic!("{id} should be a number"),
        }
    }

    fn room_is_off(state: &PluginState) -> bool {
        matches!(&state.params["room"], ParamValue::String(id) if id == "off")
    }

    fn limiter_is_off(state: &PluginState) -> bool {
        matches!(state.params.get("limiter"), Some(ParamValue::Bool(false)))
    }

    #[test]
    fn defaults_match_the_engine() {
        let params = SpatializerParams::default();
        assert_eq!(params.settings(), spatializer_engine::Settings::default());
        assert_eq!(params.hrtf_options(), HrtfOptions::default());
    }

    #[test]
    fn sessions_from_0_1_keep_their_direction() {
        let load = |fb: f32, lr: f32, ud: f32| {
            let params = [("FrontBack", fb), ("LeftRight", lr), ("UpDown", ud), ("gain", 0.5)];
            let mut state = PluginState {
                version: "0.1.0".into(),
                params: params.map(|(id, v)| (id.to_owned(), ParamValue::F32(v))).into(),
                fields: Default::default(),
            };
            Spatializer::filter_state(&mut state);
            assert!(!state.params.contains_key("LeftRight") && room_is_off(&state) && limiter_is_off(&state));
            assert_eq!(number(&state, "gain"), 0.5 / LEVEL_SINCE_0_2);
            assert_eq!((number(&state, "distance"), number(&state, "width")), (1.0, 0.0));
            (number(&state, "azimuth"), number(&state, "elevation"))
        };
        // The old code negated each value and used it as a coordinate: x front, y left, z up.
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
        assert!(near(load(-180.0, 0.0, 0.0), (0.0, 0.0)));
        assert!(near(load(0.0, -180.0, 0.0), (90.0, 0.0)));
        assert!(near(load(0.0, 180.0, 0.0), (-90.0, 0.0)));
        assert!(near(load(-90.0, 0.0, -90.0), (0.2, 45.0)));
    }

    #[test]
    fn sessions_from_0_2_stay_dry_and_as_loud_as_they_were() {
        let params = [("azimuth", 30.0), ("elevation", -10.0), ("width", 90.0), ("gain", 2.0)];
        let mut state = PluginState {
            version: "0.2.0".into(),
            params: params.map(|(id, v)| (id.to_owned(), ParamValue::F32(v))).into(),
            fields: Default::default(),
        };
        Spatializer::filter_state(&mut state);
        assert!(room_is_off(&state) && limiter_is_off(&state));
        let now = ["azimuth", "elevation", "width", "distance", "gain"].map(|id| number(&state, id));
        assert_eq!(now, [30.0, -10.0, 90.0, 1.0, 2.0 / LEVEL_SINCE_0_2]);
    }

    #[test]
    fn new_sessions_are_left_alone() {
        let new = [
            ("azimuth".to_owned(), ParamValue::F32(12.0)),
            ("room".to_owned(), ParamValue::String("hall".to_owned())),
            ("gain".to_owned(), ParamValue::F32(1.0)),
        ];
        for params in [new.into(), Default::default()] {
            let mut state = PluginState { version: String::new(), params, fields: Default::default() };
            let before = state.params.len();
            Spatializer::filter_state(&mut state);
            assert_eq!(state.params.len(), before);
            assert!(before == 0 || (number(&state, "gain") == 1.0 && !room_is_off(&state)));
        }
    }

    #[test]
    fn azimuth_strings_round_trip() {
        for v in [-180.0f32, -90.0, -30.0, 0.0, 30.0, 90.0, 180.0] {
            let parsed = parse_azimuth(&format_azimuth(v)).unwrap();
            assert!((parsed - v).abs() < 1e-3 || (v.abs() == 180.0 && parsed == 180.0), "{v} -> {parsed}");
        }
        assert_eq!(parse_azimuth("-45"), Some(-45.0));
        assert_eq!(parse_azimuth("45 r"), Some(-45.0));
        assert_eq!(parse_azimuth("left"), None);
    }

    #[test]
    fn elevation_strings_round_trip() {
        for v in [-90.0f32, -10.0, 0.0, 10.0, 90.0] {
            assert_eq!(parse_elevation(&format_elevation(v)), Some(v));
        }
    }
}
