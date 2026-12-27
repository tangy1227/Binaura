//! VST3/CLAP plugin around [`spatializer_engine`]. All signal processing lives in that crate, the window in
//! [`editor`].

mod editor;
#[cfg(all(test, windows))]
mod editor_smoke;
mod params;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use nice_plug::plugin::ParamValue;
use nice_plug::prelude::*;
use nice_plug_egui::EguiEditor;
use parking_lot::Mutex;
use spatializer_engine::{Engine, HrtfOptions, HrtfSet};

use editor::{EditorShared, SpatializerApp};
use params::SpatializerParams;

/// Samples handed to the engine at a time; host blocks may have any length.
const CHUNK: usize = 256;

/// Time for the editor's peak meter to fall by 12 dB after the signal stops.
const PEAK_METER_DECAY_MS: f64 = 150.0;

/// How much louder this engine is than versions 0.1 and 0.2 at 1 m without a room: 2.2 dB on average over
/// four signals and eight directions.
const LOUDER_THAN_BEFORE: f32 = 1.288;

struct Spatializer {
    params: Arc<SpatializerParams>,
    engine: Option<Engine>,
    input: [[f32; CHUNK]; 2],
    /// What the filters in use were built for.
    loaded: HrtfKey,
    /// A background task is computing new filters.
    building: bool,
    exchange: Arc<Mutex<Exchange>>,
    /// Output peak for the editor's meter, linear gain.
    peak_meter: Arc<AtomicF32>,
    peak_meter_decay_weight: f32,
    editor: Arc<EditorShared>,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct HrtfKey {
    sample_rate: f32,
    options: HrtfOptions,
}

/// Where the background thread leaves new filters and collects old ones, so that the audio thread neither
/// allocates nor frees memory.
#[derive(Default)]
struct Exchange {
    fresh: Option<(HrtfKey, Arc<HrtfSet>)>,
    retired: Option<Arc<HrtfSet>>,
}

enum Task {
    Build(HrtfKey),
    FreeRetired,
}

fn build(key: HrtfKey) -> Arc<HrtfSet> {
    Arc::new(HrtfSet::build(key.sample_rate, Engine::fft_len(key.sample_rate), &key.options))
}

impl Default for Spatializer {
    fn default() -> Self {
        Self {
            params: Arc::new(SpatializerParams::default()),
            engine: None,
            input: [[0.0; CHUNK]; 2],
            loaded: HrtfKey::default(),
            building: false,
            exchange: Arc::default(),
            peak_meter: Arc::new(AtomicF32::new(0.0)),
            peak_meter_decay_weight: 1.0,
            editor: Arc::default(),
        }
    }
}

impl Plugin for Spatializer {
    const NAME: &'static str = "Spatializer";
    const VENDOR: &'static str = "Group 1";
    const URL: &'static str = "https://youtu.be/dQw4w9WgXcQ"; // env!("CARGO_PKG_HOMEPAGE");
    const EMAIL: &'static str = "N/A";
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
    type BackgroundTask = Task;

    fn task_executor(&mut self) -> TaskExecutor<Self> {
        let exchange = self.exchange.clone();
        Box::new(move |task| match task {
            Task::Build(key) => {
                let set = build(key);
                exchange.lock().fresh = Some((key, set));
            }
            Task::FreeRetired => {
                // Take it out first: the lock must not be held while freeing.
                let retired = exchange.lock().retired.take();
                drop(retired);
            }
        })
    }

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        editor::create(self.params.clone(), self.peak_meter.clone(), self.editor.clone())
    }

    /// Versions 0.1 and 0.2 had no distance and no room, and 0.1 stored Cartesian coordinates (labelled as
    /// degrees). Translate their sessions so that sources stay where they were and as loud as they were.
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
        if let Some(ParamValue::F32(gain)) = state.params.get_mut("gain") {
            *gain /= LOUDER_THAN_BEFORE;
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
        if key != self.loaded || self.engine.as_ref().map(Engine::channels) != Some(channels) {
            self.engine = Some(Engine::with_hrtf(key.sample_rate, channels, build(key)));
            self.loaded = key;
        }
        if let Some(engine) = &self.engine {
            context.set_latency_samples(engine.latency() as u32);
        }
        self.editor.set_mono_input(channels == 1);
        self.peak_meter_decay_weight =
            0.25f64.powf((config.sample_rate as f64 * PEAK_METER_DECAY_MS / 1000.0).recip()) as f32;
        true
    }

    fn reset(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.reset();
        }
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let Some(engine) = &mut self.engine else {
            return ProcessStatus::Error("processing before initialization");
        };

        if self.building {
            // Never wait: if the other side holds the lock, the filters can come with the next block.
            if let Some(mut slots) = self.exchange.try_lock() {
                if slots.retired.is_none() {
                    if let Some((key, set)) = slots.fresh.take() {
                        self.building = false;
                        // The sample rate may have changed since the task was started.
                        slots.retired = Some(if key.sample_rate == self.loaded.sample_rate {
                            self.loaded = key;
                            engine.set_hrtf(set)
                        } else {
                            set
                        });
                        context.execute_background(Task::FreeRetired);
                    }
                }
            }
        }
        let wanted = HrtfKey { options: self.params.hrtf_options(), ..self.loaded };
        if wanted != self.loaded && !self.building {
            self.building = true;
            context.execute_background(Task::Build(wanted));
        }

        let settings = self.params.settings();
        let channels = engine.channels();
        let [left, right] = buffer.as_slice() else {
            return ProcessStatus::Error("expected a stereo output");
        };
        let editor_open = self.editor.is_open();
        let previous_peak = self.peak_meter.load(Ordering::Relaxed);
        let mut peak = previous_peak;
        for (left, right) in left.chunks_mut(CHUNK).zip(right.chunks_mut(CHUNK)) {
            let n = left.len();
            self.input[0][..n].copy_from_slice(left);
            self.input[1][..n].copy_from_slice(right);
            let input = [&self.input[0][..n], &self.input[1][..n]];
            engine.process(&settings, &input[..channels], left, right);
            for (l, r) in left.iter_mut().zip(right) {
                let gain = self.params.gain.smoothed.next();
                *l *= gain;
                *r *= gain;
                if editor_open {
                    let amplitude = l.abs().max(r.abs());
                    peak = if amplitude > peak {
                        amplitude
                    } else {
                        peak * self.peak_meter_decay_weight + amplitude * (1.0 - self.peak_meter_decay_weight)
                    };
                }
            }
        }
        if editor_open {
            self.peak_meter.store(peak, Ordering::Relaxed);
            // Only wake the window while the meter is visibly moving (-80 dBFS floor).
            if peak > 1e-4 || previous_peak > 1e-4 {
                self.editor.request_repaint();
            }
        }
        ProcessStatus::Tail(engine.tail() as u32)
    }
}

impl ClapPlugin for Spatializer {
    const CLAP_ID: &'static str = "edu.gatech.ase-project";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("A spatializer plugin");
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
    const VST3_CLASS_ID: [u8; 16] = *b"ASE-Spatial-Plug"; // Have to be 16 characters?
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Tools];
}

nice_export_clap!(Spatializer);
nice_export_vst3!(Spatializer);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{parse_azimuth, parse_elevation};
    use spatializer_ui::{format_azimuth, format_elevation};

    fn number(state: &PluginState, id: &str) -> f32 {
        match state.params[id] {
            ParamValue::F32(v) => v,
            _ => panic!("{id} should be a number"),
        }
    }

    fn room_is_off(state: &PluginState) -> bool {
        matches!(&state.params["room"], ParamValue::String(id) if id == "off")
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
            assert!(!state.params.contains_key("LeftRight") && room_is_off(&state));
            assert_eq!(number(&state, "gain"), 0.5 / LOUDER_THAN_BEFORE);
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
        assert!(room_is_off(&state));
        let now = ["azimuth", "elevation", "width", "distance", "gain"].map(|id| number(&state, id));
        assert_eq!(now, [30.0, -10.0, 90.0, 1.0, 2.0 / LOUDER_THAN_BEFORE]);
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
