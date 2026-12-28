//! Framework-agnostic egui widgets and design tokens for the spatializer UI.
//!
//! The plugin hosts these through nice-plug-egui; the standalone example runs them under eframe
//! with the same code. See `../UI.md` for the design rationale.

pub mod controls;
pub mod position;
pub mod scope;
pub mod tokens;

pub use position::{
    describe, format_azimuth, format_distance, format_elevation, EchoView, ElevationStrip, PadPart, PadResponse, PosParam,
    PositionHost, PositionPad, RoomView, SourceView,
};
pub use scope::{Reduction, ScopeView, StereoImage, StereoScope};
pub use tokens::{Palette, Radii, Strokes, ThemeMode, Tokens, TypeScale};
