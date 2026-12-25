//! The plain text both apps' `ui.rs` print or show in the window: the stream's status line and the
//! inventory summary. What differs per OS (the encoder engine's name, colors, the clock) stays there.
use crate::protocol::{Codec, Inventory, StreamConfig, StreamState};

pub fn codec_label(c: Codec) -> &'static str {
    match c {
        Codec::Av1 => "AV1",
        Codec::H265 => "H.265",
        Codec::H264 => "H.264",
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Counts and codecs only: window titles never reach the terminal. `engine` names the hardware
/// encoder the OS found, or the software one.
pub fn summary(inv: &Inventory, engine: &str) -> String {
    let mut codecs: Vec<&str> = Vec::new();
    for e in &inv.encoders {
        let label = codec_label(e.codec);
        if !codecs.contains(&label) {
            codecs.push(label);
        }
    }
    format!(
        "{} · {} · {} via {engine}",
        plural(inv.monitors.len(), "monitor"),
        plural(inv.windows.len(), "window"),
        codecs.join(", ")
    )
}

pub fn mbps(kbps: u32) -> String {
    let m = kbps as f64 / 1000.0;
    if m.fract() == 0.0 { format!("{m:.0}") } else { format!("{m:.1}") }
}

/// The Card's line for `stopped` once the Stream has run in this Live (the Host page's Paused, issue #130).
pub const PAUSED: &str = "⏸ Paused";

/// The line `Ui::status` shows: the session loop reports only a changed one. `streamed`: the Stream
/// has been on air in this Live (`Stream::streamed`), so `stopped` is a Pause.
pub fn status_text(state: StreamState, streamed: bool, codec: Option<Codec>, config: &StreamConfig, message: Option<&str>) -> String {
    match state {
        StreamState::Streaming => format!(
            "● Live  {} · {}p{} · {} Mbit/s",
            codec.map(codec_label).unwrap_or("?"),
            config.resolution,
            config.fps,
            mbps(config.bitrate_kbps)
        ),
        StreamState::Restarting => "↻ Restarting…".into(),
        StreamState::Stopped if streamed => PAUSED.into(),
        StreamState::Stopped => "■ Stopped".into(),
        StreamState::Replay => "◆ Replay active".into(),
        StreamState::Error => format!("! Error: {}", message.and_then(|m| m.lines().next()).unwrap_or("unknown")),
    }
}

/// The audio engine's warning when the chosen microphone is gone (app's `audio::engine`).
pub const MIC_MISSING: &str = "The chosen microphone isn't connected: nothing from it goes on air.";

/// The Host page's note under the app list (index.html) when this Windows can't capture sound per app.
pub const NO_EXCLUSION: &str = "This Windows does not allow separating sound by app: the entire PC sound will go out.";

/// The warning when a Reconfigure fails and the Stream restarts instead.
pub fn bitrate_failed(error: &str) -> String {
    format!("The bitrate didn't change on the air ({error}): restarting the stream")
}

/// The App's fatal error when its Host page's listener can't start, before ": <the reason>".
pub const HOST_PAGE_FAILED: &str = "The Host page could not start on 127.0.0.1";
/// The App's fatal error when the Viewers' listener can't start, before ": <the reason>".
pub const LINK_FAILED: &str = "The viewer link could not start";
/// The App's fatal error when its media server (the video's UDP ports) can't start, before ": <the reason>".
pub const MEDIA_FAILED: &str = "The video server could not start";

/// The warning when the media server (the hub of `media`) stopped by itself and started again.
pub fn media_stopped(why: &str) -> String {
    format!("The video server stopped ({why}): restarting the stream")
}

/// The same with nothing going through it, off air or with Replay only: no stream restarts.
pub fn media_restarted(why: &str) -> String {
    format!("The video server stopped ({why}) and started again")
}

/// The Stream's error when the media server stopped again and again.
pub const MEDIA_UNSTABLE: &str = "The video server keeps stopping";

/// Every Reach text with its next step, the update notice and every failure and warning message the
/// App itself shows the Broadcaster on the Card or the Host page (issue #38), as the README quotes
/// them: "…" where the App fills in a folder, a version or a reason. The README must hold each one
/// word for word (the test below); the Host page's own lines are server/test/host-model.test.js's.
pub fn documented() -> Vec<String> {
    use crate::reach::Scope;
    use crate::replay::Saved;
    use crate::siblings::Missing;
    let mut all: Vec<String> = [Scope::Checking, Scope::Anywhere, Scope::Try, Scope::Lan].into_iter().flat_map(|s| [s.text(), s.step()]).filter(|t| !t.is_empty()).map(String::from).collect();
    all.extend([
        crate::update::ready_text("…", "…"),
        crate::update::failed_text("…"),
        crate::update::no_restart_text("…", "…"),
        crate::siblings::unpack_failed("…", "…"),
        Missing::Named("…".into()).to_string(),
        Missing::Sibling("…".into()).to_string(),
        format!("{HOST_PAGE_FAILED}: …"),
        format!("{LINK_FAILED}: …"),
        format!("{MEDIA_FAILED}: …"),
    ]);
    all.extend([
        MIC_MISSING.to_string(),
        crate::on_air::cant_isolate(&["…".to_string()]),
        bitrate_failed("…"),
        media_stopped("…"),
        media_restarted("…"),
        MEDIA_UNSTABLE.to_string(),
        crate::view::panic_message("…"),
        format!("{}: …", crate::transmitter::FFMPEG_FAILED),
        crate::app::PATH_TOO_LONG.to_string(),
        crate::app::KEEP_FAILED.to_string(),
    ]);
    let dir = std::path::Path::new("clips");
    for saved in [Saved::NothingNew, Saved::Failed("No space left on device".into()), Saved::Failed("…".into())] {
        all.extend(crate::replay::result_line(&saved, dir).map(|(_, line)| line));
    }
    all.extend(
        [
            crate::stream::SOURCE_GONE,
            crate::stream::BOTH_OFF,
            crate::transmitter::CAPTURE_GONE,
            crate::transmitter::UPLOAD_WARNING,
            crate::transmitter::ENCODER_WARNING,
            crate::transmitter::CPU_ENCODER_WARNING,
            crate::transmitter::CPU_WARNING,
            NO_EXCLUSION,
            crate::view::CLOSE_REPLAY,
        ]
        .map(String::from),
    );
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CodecChoice, Encoder, Source};

    fn inventory() -> Inventory {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn config(kbps: u32) -> StreamConfig {
        StreamConfig { source: Source::Monitor { index: 0 }, codec: CodecChoice::Auto, encode_on: Default::default(), resolution: 1440, fps: 60, bitrate_kbps: kbps, bitrate_from_table: false, lower_bitrate: true, microphone: false, microphone_device: None, exclusions: vec![], advanced: None, replay: false, replay_minutes: 5, replay_hotkey: crate::hotkey::DEFAULT.into(), transmit: true }
    }

    #[test]
    fn summary_counts_and_codecs_without_titles() {
        assert_eq!(summary(&inventory(), "NVENC"), "1 monitor · 1 window · AV1, H.265, H.264 via NVENC");
        let mut inv = inventory();
        inv.monitors.push(inv.monitors[0].clone());
        inv.windows.clear();
        inv.encoders = vec![
            Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false },
            Encoder { codec: Codec::H264, encoder: "libopenh264".into(), reconfigures: false, cpu: true },
        ];
        assert_eq!(summary(&inv, "OpenH264 (CPU)"), "2 monitors · 0 windows · H.264 via OpenH264 (CPU)", "a codec once");
    }

    #[test]
    fn bitrate_in_mbit() {
        assert_eq!(mbps(10000), "10");
        assert_eq!(mbps(2500), "2.5");
    }

    #[test]
    fn one_line_per_state() {
        let c = config(10000);
        assert_eq!(status_text(StreamState::Streaming, false, Some(Codec::Av1), &c, None), "● Live  AV1 · 1440p60 · 10 Mbit/s");
        assert_eq!(status_text(StreamState::Streaming, true, None, &config(2500), None), "● Live  ? · 1440p60 · 2.5 Mbit/s");
        assert_eq!(status_text(StreamState::Restarting, true, None, &c, None), "↻ Restarting…");
        assert_eq!(status_text(StreamState::Stopped, false, None, &c, None), "■ Stopped", "before the first Start");
        assert_eq!(status_text(StreamState::Stopped, true, None, &c, None), "⏸ Paused", "after a Pause");
        assert_eq!(status_text(StreamState::Replay, true, None, &c, None), "◆ Replay active");
        assert_eq!(status_text(StreamState::Error, true, None, &c, Some("FFmpeg exited\nmore")), "! Error: FFmpeg exited");
        assert_eq!(status_text(StreamState::Error, false, None, &c, None), "! Error: unknown");
    }

    #[test]
    fn the_note_on_separating_sound_is_the_pages() {
        let html = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/index.html")).unwrap();
        assert!(html.contains(NO_EXCLUSION), "NO_EXCLUSION differs from index.html");
    }

    /// Issue #38: the docs quote every Reach text, next step and failure message word for word.
    #[test]
    fn the_readme_quotes_every_reach_text_and_failure_message() {
        let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md")).unwrap();
        let missing: Vec<String> = super::documented().into_iter().filter(|line| !readme.contains(line.as_str())).collect();
        assert!(missing.is_empty(), "README.md doesn't quote:\n{}", missing.join("\n"));
    }
}
