//! Binaural rendering engine behind the spatializer plugin. No plugin or GUI dependencies.
//!
//! ```no_run
//! use spatializer_engine::{Engine, Settings};
//! let mut engine = Engine::new(48_000.0, 1);
//! let settings = Settings { azimuth: 45.0, distance: 2.0, ..Default::default() };
//! let input = vec![0.0f32; 480];
//! let (mut left, mut right) = (vec![0.0f32; 480], vec![0.0f32; 480]);
//! engine.process(&settings, &[&input], &mut left, &mut right);
//! ```
//!
//! See `SPATIALIZER.md` in the repository root for the measurements behind the design.
#![forbid(unsafe_code)]

mod bypass;
mod delay;
mod engine;
mod hrtf;
mod late;
mod limiter;
mod nearfield;
mod room;

pub use bypass::Bypass;
pub use engine::{Engine, Settings};
pub use hrtf::{HrtfOptions, HrtfSet};
pub use limiter::Limiter;
pub use room::{Reflection, RoomConfig, RoomKind, RoomMap};
