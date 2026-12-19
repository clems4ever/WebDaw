//! The Web DAW's core: the project model and its commands, the audio engine with its built-in
//! instruments and effects, and offline rendering. It has no server in it, so it builds both
//! natively (with the `native` feature: CLAP plugins, parallel tracks, files on disk) and for
//! the browser (`wasm32-unknown-unknown`, without it).

pub mod analyze;
#[cfg(feature = "native")]
pub mod clap_host;
pub mod clock;
pub mod commands;
pub mod devices;
pub mod dsp;
pub mod effects;
pub mod engine;
pub mod files;
pub mod instruments;
pub mod model;
pub mod render;
pub mod time;
pub mod wav;
