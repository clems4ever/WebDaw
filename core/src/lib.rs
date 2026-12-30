//! The Web DAW's core: the project model and its commands, the audio engine with its built-in
//! instruments and effects, and offline rendering. It has no server in it, so it builds both
//! natively (with the `native` feature: tracks processed in parallel) and for the browser
//! (`wasm32-unknown-unknown`, without it), where every sound of the app is made.

pub mod analyze;
pub mod clock;
pub mod commands;
pub mod devices;
pub mod dsp;
pub mod effects;
pub mod engine;
pub mod files;
pub mod graph;
pub mod instruments;
pub mod model;
pub mod monitor;
pub mod render;
pub mod time;
pub mod wav;
