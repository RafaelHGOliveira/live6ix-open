//! Plays the chime (spec 2026-10-10-app-host-window 5.7) once on the default output: a WASAPI
//! shared render stream on its own thread, opened per chime and closed when it has played. The
//! render stream belongs to this process, so the chime reaches the broadcast like any other sound
//! on the PC (spec 5.7, ruling of 2026-10-11).
use screen_share_core::chime::{CHANNELS, RATE, Tone, samples};
use std::time::{Duration, Instant};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

/// The player's thread: a panic there loses one chime, not the window (`window::SURVIVABLE`).
pub const THREAD: &str = "chime";

/// Starts playing and returns at once. Errors (no output device, one going away) only log.
pub fn play(tone: Tone, volume: f32) {
    let samples = samples(tone, volume);
    if samples.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new().name(THREAD.into()).spawn(move || {
        if let Err(e) = render(&samples) {
            eprintln!("chime: {e}");
        }
    });
    if let Err(e) = spawned {
        eprintln!("chime: could not start the player ({e})");
    }
}

fn render(samples: &[f32]) -> Result<(), Box<dyn std::error::Error>> {
    initialize_mta().ok()?;
    let device = DeviceEnumerator::new()?.get_default_device(&Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, &SampleType::Float, RATE, CHANNELS, None);
    // 0.5 s holds the whole 0.38 s chime: one write, no refill loop.
    client.initialize_client(&format, &Direction::Render, &StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 5_000_000 })?;
    let render = client.get_audiorenderclient()?;
    let frames = (samples.len() / CHANNELS).min(client.get_available_space_in_frames()? as usize);
    let bytes: Vec<u8> = samples[..frames * CHANNELS].iter().flat_map(|s| s.to_le_bytes()).collect();
    render.write_to_device(frames, &bytes, None)?;
    client.start_stream()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while client.get_current_padding()? > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    client.stop_stream()?;
    Ok(())
}
