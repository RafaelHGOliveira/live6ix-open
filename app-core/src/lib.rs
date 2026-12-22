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
pub mod local;
mod door;
pub mod network;
pub mod channel;
pub mod reach;
pub mod room;
pub mod reports;
pub mod causes;
pub mod media;
pub mod siblings;
pub mod update;
pub mod unzip;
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
