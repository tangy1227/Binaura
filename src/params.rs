//! Host-visible parameters and their translation to engine settings.
//!
//! The `#[id]` strings are stored in sessions and automation: rename fields freely, never the IDs.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use nice_plug::prelude::*;
use spatializer_engine::{HrtfOptions, RoomConfig, RoomKind, Settings};
use spatializer_ui::{format_azimuth, format_elevation};

use crate::filters::Waker;

#[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomChoice {
    #[id = "off"]
    #[name = "Off (no room)"]
    Off,
    #[id = "studio"]
    Studio,
    #[id = "living"]
    #[name = "Living Room"]
    Living,
    #[id = "chamber"]
    #[name = "Chamber Hall"]
    Chamber,
    #[id = "hall"]
    #[name = "Concert Hall"]
    Hall,
}

#[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarChoice {
    #[id = "average"]
    #[name = "Average Human"]
    Average,
    #[id = "ku100"]
    #[name = "KU100 Dummy Head"]
    Ku100,
}

#[derive(Params)]
pub struct SpatializerParams {
    /// Degrees, positive to the listener's left (SOFA convention).
    #[id = "azimuth"]
    pub azimuth: FloatParam,
    #[id = "elevation"]
    pub elevation: FloatParam,
    /// Metres.
    #[id = "distance"]
    pub distance: FloatParam,
    /// Angle between the left and right channel of a stereo input.
    #[id = "width"]
    pub width: FloatParam,

    #[id = "room"]
    pub room: EnumParam<RoomChoice>,
    #[id = "room_level"]
    pub room_level: FloatParam,
    #[id = "room_size"]
    pub room_size: FloatParam,
    #[id = "room_decay"]
    pub room_decay: FloatParam,

    #[id = "ears"]
    pub ears: EnumParam<EarChoice>,
    #[id = "contrast"]
    pub contrast: FloatParam,
    #[id = "head_size"]
    pub head_size: FloatParam,
    #[id = "ear_size"]
    pub ear_size: FloatParam,

    #[id = "head_yaw"]
    pub head_yaw: FloatParam,
    #[id = "head_pitch"]
    pub head_pitch: FloatParam,
    #[id = "head_roll"]
    pub head_roll: FloatParam,

    #[id = "doppler"]
    pub doppler: BoolParam,
    /// Even tone and a clean mono sum instead of height and front/back.
    #[id = "mix_mode"]
    pub mix_mode: BoolParam,
    #[id = "gain"]
    pub gain: FloatParam,
    /// Holds peaks below full scale, after the gain.
    #[id = "limiter"]
    pub limiter: BoolParam,
    /// Plays the input as it came in, to compare (A/B in the window). Hosts take it for their own bypass button.
    #[id = "bypass"]
    pub bypass: BoolParam,

    /// The window's pad leaves the distance alone. Saved with the session, but nothing to automate, so no parameter.
    #[persist = "distance_lock"]
    pub distance_lock: AtomicBool,

    /// Called by the parameters behind [`Self::hrtf_options`].
    pub filter_waker: Arc<Waker>,
}

fn angle(name: &str, limit: f32) -> FloatParam {
    FloatParam::new(name, 0.0, FloatRange::Linear { min: -limit, max: limit })
        .with_unit("°")
        .with_value_to_string(formatters::v2s_f32_rounded(1))
}

fn percent(name: &str, default: f32, min: f32, max: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min, max })
        .with_unit("%")
        .with_value_to_string(formatters::v2s_f32_percentage(0))
        .with_string_to_value(formatters::s2v_f32_percentage())
}

fn decibels(name: &str, range: f32) -> FloatParam {
    let range = FloatRange::Skewed {
        min: util::db_to_gain(-range),
        max: util::db_to_gain(range),
        factor: FloatRange::gain_skew_factor(-range, range),
    };
    FloatParam::new(name, 1.0, range)
        .with_unit(" dB")
        .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
        .with_string_to_value(formatters::s2v_f32_gain_to_db())
}

/// Accepts what `format_azimuth` prints ("30° L", "30° R", "0° F", "180° B") as well as plain
/// signed numbers in the SOFA convention ("30" = left, "-30" = right).
pub fn parse_azimuth(s: &str) -> Option<f32> {
    let s = s.trim().to_ascii_uppercase();
    let (number, sign) = match s.chars().last()? {
        'L' | 'F' | 'B' => (&s[..s.len() - 1], 1.0),
        'R' => (&s[..s.len() - 1], -1.0),
        _ => (s.as_str(), 1.0),
    };
    parse_degrees(number).map(|v| sign * v)
}

pub fn parse_elevation(s: &str) -> Option<f32> {
    parse_degrees(s)
}

fn parse_degrees(s: &str) -> Option<f32> {
    s.trim().trim_end_matches('°').trim().replace('\u{2212}', "-").parse().ok()
}

impl Default for SpatializerParams {
    fn default() -> Self {
        let engine = Settings::default();
        let ears = HrtfOptions::default();
        let filter_waker = Arc::new(Waker::default());
        Self {
            azimuth: FloatParam::new("Azimuth", 0.0, FloatRange::Linear { min: -180.0, max: 180.0 })
                .with_value_to_string(Arc::new(format_azimuth))
                .with_string_to_value(Arc::new(parse_azimuth)),
            elevation: FloatParam::new("Elevation", 0.0, FloatRange::Linear { min: -90.0, max: 90.0 })
                .with_value_to_string(Arc::new(format_elevation))
                .with_string_to_value(Arc::new(parse_elevation)),
            distance: FloatParam::new(
                "Distance",
                engine.distance,
                FloatRange::Skewed { min: 0.2, max: 20.0, factor: FloatRange::skew_factor(-2.0) },
            )
            .with_unit(" m")
            .with_value_to_string(formatters::v2s_f32_rounded(2)),
            width: FloatParam::new("Stereo Width", engine.width, FloatRange::Linear { min: 0.0, max: 180.0 })
                .with_unit("°")
                .with_value_to_string(formatters::v2s_f32_rounded(0)),

            room: EnumParam::new("Room", RoomChoice::Studio),
            room_level: decibels("Room Level", 24.0),
            room_size: percent("Room Size", engine.room.size, 0.5, 2.0),
            room_decay: percent("Room Decay", engine.room.decay, 0.5, 2.0),

            ears: EnumParam::new("Ears", EarChoice::Average).with_callback(filter_waker.on_change()),
            contrast: percent("Cue Contrast", ears.contrast, 0.5, 2.0).with_callback(filter_waker.on_change()),
            head_size: percent("Head Size", engine.head_size, 0.85, 1.15),
            ear_size: percent("Ear Size", ears.ear_size, 0.85, 1.15).with_callback(filter_waker.on_change()),

            head_yaw: angle("Head Yaw", 180.0),
            head_pitch: angle("Head Pitch", 90.0),
            head_roll: angle("Head Roll", 180.0),

            doppler: BoolParam::new("Doppler", engine.doppler),
            mix_mode: BoolParam::new("Mix Mode", engine.mix),
            gain: decibels("Gain", 30.0).with_smoother(SmoothingStyle::Logarithmic(50.0)),
            limiter: BoolParam::new("Limiter", true),
            bypass: BoolParam::new("Bypass", false)
                .with_value_to_string(formatters::v2s_bool_bypass())
                .with_string_to_value(formatters::s2v_bool_bypass())
                .make_bypass(),
            distance_lock: AtomicBool::new(false),
            filter_waker,
        }
    }
}

impl SpatializerParams {
    /// Everything that can change from block to block. The engine does its own smoothing.
    pub fn settings(&self) -> Settings {
        Settings {
            azimuth: self.azimuth.value(),
            elevation: self.elevation.value(),
            distance: self.distance.value(),
            width: self.width.value(),
            room: RoomConfig {
                kind: match self.room.value() {
                    RoomChoice::Off => RoomKind::Off,
                    RoomChoice::Studio => RoomKind::Studio,
                    RoomChoice::Living => RoomKind::Living,
                    RoomChoice::Chamber => RoomKind::Chamber,
                    RoomChoice::Hall => RoomKind::Hall,
                },
                size: self.room_size.value(),
                decay: self.room_decay.value(),
            },
            room_level: self.room_level.value(),
            head_size: self.head_size.value(),
            head_yaw: self.head_yaw.value(),
            head_pitch: self.head_pitch.value(),
            head_roll: self.head_roll.value(),
            doppler: self.doppler.value(),
            mix: self.mix_mode.value(),
        }
    }

    /// Where the engine puts the left and right channel of a stereo input, for the window's markers.
    pub fn channel_azimuths(&self) -> [f32; 2] {
        let (centre, half) = (self.azimuth.value(), 0.5 * self.width.value());
        [centre + half, centre - half]
    }

    /// Settings that need new filters, which are computed in the background.
    pub fn hrtf_options(&self) -> HrtfOptions {
        HrtfOptions {
            consensus: if self.ears.value() == EarChoice::Average { 1.0 } else { 0.0 },
            contrast: self.contrast.value(),
            ear_size: self.ear_size.value(),
        }
    }
}
