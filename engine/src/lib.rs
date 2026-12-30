//! musixvid engine: live music visualisation driven by an analysis bundle.
//!
//! Data flow per frame:
//! `playback` (clock) + `analysis` (bundle) -> `frame::FrameContext`
//! -> `scene` (music mapping) -> `particles` -> `post` (bloom, tonemap)
//! -> each `output` window. `app` wires it all together.

pub mod analysis;
pub mod app;
pub mod bodies;
pub mod camera;
pub mod cards;
pub mod fixture;
pub mod fluid;
pub mod fly;
pub mod formation;
pub mod frame;
pub mod gpu;
pub mod fractal;
pub mod haze;
pub mod layer;
pub mod inspector;
pub mod inspector_words;
pub mod lattice;
pub mod mass;
pub mod output;
pub mod overlay;
pub mod particles;
pub mod playback;
pub mod post;
pub mod quality;
pub mod replay;
pub mod scene;
pub mod scene_file;
pub mod shaders;
pub mod sim_clock;
pub mod snapshot;
pub mod terrain;
pub mod timeline;
pub mod track;
#[cfg(target_os = "linux")]
pub mod wayland_drop;
