//! VST3/CLAP plugin around [`spatializer_engine`]. All signal processing lives in that crate.

mod params;

use std::sync::Arc;

use nih_plug::prelude::*;
use nih_plug::wrapper::state::ParamValue;
use parking_lot::Mutex;
use spatializer_engine::{Engine, HrtfOptions, HrtfSet};

use params::SpatializerParams;

/// Samples handed to the engine at a time; host blocks may have any length.
const CHUNK: usize = 256;

struct Spatializer {
    params: Arc<SpatializerParams>,
    engine: Option<Engine>,
    input: [[f32; CHUNK]; 2],
    /// What the filters in use were built for.
    loaded: HrtfKey,
    /// A background task is computing new filters.
    building: bool,
    exchange: Arc<Mutex<Exchange>>,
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

    /// The first version stored Cartesian coordinates (labelled as degrees) and had no room. Translate
    /// its sessions so that sources stay where they were heard.
    fn filter_state(state: &mut PluginState) {
        let mut old = |id: &str| match state.params.remove(id) {
            Some(ParamValue::F32(v)) => Some(v / -180.0 + 0.001),
            _ => None,
        };
        if let (Some(x), Some(y), Some(z)) = (old("FrontBack"), old("LeftRight"), old("UpDown")) {
            let mut set = |id: &str, value| state.params.insert(id.to_owned(), value);
            set("azimuth", ParamValue::F32(y.atan2(x).to_degrees()));
            set("elevation", ParamValue::F32(z.atan2(x.hypot(y)).to_degrees()));
            set("distance", ParamValue::F32(1.0));
            set("width", ParamValue::F32(0.0));
            set("room", ParamValue::String("off".to_owned()));
        }
    }

    fn initialize(
        &mut self,
        layout: &AudioIOLayout,
        config: &BufferConfig,
        context: &mut impl InitContext<Self>,
    ) -> bool {
        if !Engine::RATES.contains(&config.sample_rate) {
            nih_error!("Unsupported sample rate: {} Hz", config.sample_rate);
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

nih_export_clap!(Spatializer);
nih_export_vst3!(Spatializer);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{azimuth_to_text, text_to_azimuth};

    #[test]
    fn defaults_match_the_engine() {
        let params = SpatializerParams::default();
        assert_eq!(params.settings(), spatializer_engine::Settings::default());
        assert_eq!(params.hrtf_options(), HrtfOptions::default());
    }

    #[test]
    fn old_sessions_keep_their_direction() {
        let load = |fb: f32, lr: f32, ud: f32| {
            let params = [("FrontBack", fb), ("LeftRight", lr), ("UpDown", ud), ("gain", 0.5)];
            let mut state = PluginState {
                version: "0.1.0".into(),
                params: params.map(|(id, v)| (id.to_owned(), ParamValue::F32(v))).into(),
                fields: Default::default(),
            };
            Spatializer::filter_state(&mut state);
            assert!(!state.params.contains_key("LeftRight"));
            let get = |id: &str| match state.params[id] {
                ParamValue::F32(v) => v,
                _ => panic!("{id} should be a number"),
            };
            assert_eq!(get("gain"), 0.5);
            (get("azimuth"), get("elevation"))
        };
        // The old code negated each value and used it as a coordinate: x front, y left, z up.
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
        assert!(near(load(-180.0, 0.0, 0.0), (0.0, 0.0)));
        assert!(near(load(0.0, -180.0, 0.0), (90.0, 0.0)));
        assert!(near(load(0.0, 180.0, 0.0), (-90.0, 0.0)));
        assert!(near(load(-90.0, 0.0, -90.0), (0.2, 45.0)));
    }

    #[test]
    fn new_sessions_are_left_alone() {
        let params = [("azimuth".to_owned(), ParamValue::F32(12.0))];
        let mut state = PluginState { version: String::new(), params: params.into(), fields: Default::default() };
        Spatializer::filter_state(&mut state);
        assert_eq!(state.params.len(), 1);
    }

    #[test]
    fn azimuth_reads_as_left_and_right() {
        assert_eq!(azimuth_to_text(30.0), "30.0° L");
        assert_eq!(azimuth_to_text(-45.5), "45.5° R");
        assert_eq!(azimuth_to_text(0.0), "0.0°");
        for v in [-120.0, -45.5, 0.0, 30.0, 180.0] {
            assert_eq!(text_to_azimuth(&azimuth_to_text(v)), Some(v));
        }
        assert_eq!(text_to_azimuth("20 r"), Some(-20.0));
        assert_eq!(text_to_azimuth("-20"), Some(-20.0));
        assert_eq!(text_to_azimuth("left"), None);
    }
}
