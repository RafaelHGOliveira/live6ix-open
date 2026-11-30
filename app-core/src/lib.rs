//! The OS-free part of screen-share (spec 2026-10-10-shared-core-design.md). The App crate
//! re-exports these modules under its own `screen_share::` names.
pub mod protocol;
pub mod bitrate;
pub mod config;
pub mod encoders;
pub mod form;
pub mod advice;
pub mod presence;
pub mod chime;
pub mod preview;
pub mod clock;
pub mod stats;
pub mod control;
pub mod headless;
pub mod direct;
pub mod update;
pub mod app;
pub mod on_air;
pub mod stream;
pub mod replay;
pub mod hotkey;
pub mod transmitter;
pub mod platform;
pub mod view;
pub mod ui_text;
#[cfg(feature = "window")]
pub mod window;
