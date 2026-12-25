//! config.json: the last stream config and the App's own choices (spec 3.1). Where it lives is each
//! app's `paths::config_path`. A live6ix file still loads: what v1 cut is dropped on the way in.
use crate::bitrate::{self, MAX_KBPS, MIN_KBPS};
use crate::protocol::{Codec, CodecChoice, EncodeOn, Inventory, Source, StreamConfig};
use serde::{Deserialize, Deserializer, Serialize};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
pub struct AppConfig {
    #[serde(default, deserialize_with = "last_of")]
    pub last: Option<StreamConfig>,
    /// The codec `last` resolved to when saved: with `auto`, a different one today means its
    /// bitrate no longer fits.
    #[serde(default)]
    pub last_codec: Option<Codec>,
    /// The screen `last`'s monitor Source is (`Monitor::device`): its index numbers the monitors that
    /// were on in that run. None for another Source and in an older file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_monitor: Option<String>,
    /// Windows, up to the first-run flow of issue #38: the first windowed run offered a desktop
    /// shortcut. Nothing asks any more; kept so the field of an older config.json round-trips.
    #[serde(default)]
    pub desktop_shortcut_asked: bool,
    /// The join/leave chime (spec 5.7).
    #[serde(default)]
    pub chime: Chime,
    /// The folder the Broadcaster chose for Clips (issue #51), from the native picker or by hand for
    /// a headless run; none is each OS's default (`Env::clips_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips_dir: Option<std::path::PathBuf>,
    /// The Reach checks' STUN servers (`host:port`), by hand only: none (or an empty list) is the
    /// built-in ones (`reach::STUN_SERVERS`). The Host page has no setting for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stun_servers: Option<Vec<String>>,
    /// The Punched path's Nostr relays (`ws://` or `wss://`) and its Rendezvous page's address, by
    /// hand only (the Windows e2e names a local relay and page): none is the built-in ones
    /// (`server/public/rendezvous.json`). The Host page never shows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relays: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendezvous: Option<String>,
}

/// The chime's toggle and volume (0–1), as the page kept them (`chimePrefs`): on at half volume.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(default)]
pub struct Chime {
    pub on: bool,
    pub volume: f32,
}

impl Default for Chime {
    fn default() -> Self {
        Chime { on: true, volume: 0.5 }
    }
}

impl Chime {
    /// A volume outside 0–1 (a hand-edited file) means the defaults, as the page's `chimePrefs`.
    pub fn checked(self) -> Chime {
        if (0.0..=1.0).contains(&self.volume) { self } else { Chime::default() }
    }
}

/// A saved `last` whose Source is no longer one (a live6ix Game Source) reads as monitor 0, which
/// `reconcile` checks like any other; the rest of the file stays. Its other cut fields (`transport`)
/// are unknown fields, ignored like the file's own (`invite`, `announce`).
fn last_of<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<StreamConfig>, D::Error> {
    let Some(mut last) = Option::<serde_json::Value>::deserialize(deserializer)? else { return Ok(None) };
    if let Some(source) = last.get_mut("source")
        && serde_json::from_value::<Source>(source.clone()).is_err()
    {
        *source = serde_json::json!({ "type": "monitor", "index": 0 });
    }
    Ok(serde_json::from_value(last).ok())
}

/// Missing or corrupt file: start from scratch.
pub fn load(path: &Path) -> AppConfig {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(path: &Path, config: &AppConfig) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(&serde_json::to_vec_pretty(config)?)?;
    // On disk before the rename: a power cut in between left the new name on an empty file, and every
    // choice was gone.
    file.sync_all()?;
    drop(file);
    std::fs::rename(temporary, path)
}

/// `config.json.bad`, beside it: a file that doesn't parse (half written, edited by hand, a newer
/// App's) before the default takes its place, since the choices can be read off it. The first one
/// stays: a later one is what grew from the default.
fn keep_aside(path: &Path, bytes: &[u8]) {
    let bad = path.with_extension("json.bad");
    if bytes.is_empty() || bad.exists() {
        return;
    }
    match std::fs::write(&bad, bytes) {
        Ok(()) => eprintln!("config: the file didn't parse; kept beside it as .bad and started over"),
        Err(e) => eprintln!("config: the file didn't parse and couldn't be kept aside ({e})"),
    }
}

/// One writer at a time in this process: the session and the window both change this file.
static WRITING: Mutex<()> = Mutex::new(());

/// Loads, changes and saves the file under one lock, so one writer never undoes another's change.
/// A file that exists but can't be read (a scanner holding it) is left alone and the error returned:
/// saving the default over it would wipe the Broadcaster's choices. One that reads but doesn't parse
/// starts from the default, or a corrupt config could never be repaired; its bytes are kept
/// (`keep_aside`).
pub fn update(path: &Path, change: impl FnOnce(&mut AppConfig)) -> std::io::Result<()> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            keep_aside(path, &bytes);
            AppConfig::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => AppConfig::default(),
        Err(e) => return Err(e),
    };
    change(&mut c);
    save(path, &c)
}

/// Remembers the last config without touching the rest. Failure to save is not worth stopping for.
pub fn save_last(path: &Path, last: &StreamConfig, inventory: &Inventory) {
    let codec = effective(last, inventory);
    let monitor = match &last.source {
        Source::Monitor { index } => inventory.monitors.iter().find(|m| m.index == *index).map(|m| m.device.clone()).filter(|d| !d.is_empty()),
        _ => None,
    };
    let _ = update(path, |c| {
        c.last = Some(last.clone());
        c.last_codec = Some(codec);
        c.last_monitor = monitor;
    });
}

/// A monitor Source no screen has: the Host page asks for another and Start refuses it. The last index
/// there is (LIMITS.md), which a sixteenth monitor in one run would take.
const NO_MONITOR: Source = Source::Monitor { index: 15 };

/// The connector in a Windows device path (`\\?\DISPLAY#<model>#<connector>#…`): what stays when a
/// KVM or a wake changes the model it reads.
pub fn connector(device: &str) -> Option<&str> {
    device.split('#').nth(2)
}

/// The monitor saved as `device`: the same screen under today's number, the only one on its connector
/// (a KVM), or the only one there is (another port, a new GPU, Remote Desktop). Otherwise none: never
/// the one that has its old number.
fn saved_monitor(device: &str, inventory: &Inventory) -> Source {
    let only = |is: &dyn Fn(&str) -> bool| {
        let mut found = inventory.monitors.iter().filter(|m| is(&m.device));
        found.next().filter(|_| found.next().is_none())
    };
    let same_connector = |d: &str| connector(d).is_some() && connector(d) == connector(device);
    let monitor = only(&|d| d == device).or_else(|| only(&same_connector)).or_else(|| only(&|_| true));
    monitor.map_or(NO_MONITOR, |m| Source::Monitor { index: m.index })
}

/// The config a new session starts from: the saved one made valid for this machine (microphone out), or the default.
/// `exclusions`: the OS's defaults, for a fresh one (`Platform::DEFAULT_EXCLUSIONS`).
pub fn restore(saved: &AppConfig, inventory: &Inventory, exclusions: &[&str]) -> StreamConfig {
    let Some(last) = saved.last.clone() else { return default_config(&bitrate::codecs_in_use(inventory, EncodeOn::Gpu), exclusions) };
    let monitor = saved.last_monitor.as_ref().filter(|_| matches!(last.source, Source::Monitor { .. }));
    let mut c = reconcile(last, inventory);
    if let Some(device) = monitor {
        c.source = saved_monitor(device, inventory);
    }
    // Every session starts with the microphone out of the stream; the chosen device stays
    // (spec 2026-10-13-microphone-choice 2).
    c.microphone = false;
    let now = effective(&c, inventory);
    if c.bitrate_from_table || saved.last_codec.is_some_and(|before| before != now) {
        // Spec 3.1: a change of effective codec puts the bitrate back to the table; one from the
        // table may have been filled for an audience that is gone (spec 2026-10-08-auto-codec-by-audience 3).
        c.bitrate_kbps = bitrate::table(c.resolution, c.fps, now).expect("valid resolution and fps");
        c.bitrate_from_table = true;
    }
    c
}

/// The codecs approved on either side: what a config may hold. What goes on air reads
/// `bitrate::codecs_in_use`.
pub fn approved(inventory: &Inventory) -> Vec<Codec> {
    let mut list = Vec::new();
    for e in &inventory.encoders {
        if !list.contains(&e.codec) {
            list.push(e.codec);
        }
    }
    list
}

/// The codec this config puts on air with nobody holding a better one back.
fn effective(config: &StreamConfig, inventory: &Inventory) -> Codec {
    let made = bitrate::codecs_in_use(inventory, config.encode_on);
    bitrate::effective(bitrate::counted(config.codec, &made), &made)
}

/// `approved`: the codecs of the side in use with the default choice, the GPU.
pub fn default_config(approved: &[Codec], exclusions: &[&str]) -> StreamConfig {
    let codec = bitrate::effective(CodecChoice::Auto, approved);
    StreamConfig {
        source: Source::Monitor { index: 0 },
        codec: CodecChoice::Auto,
        encode_on: EncodeOn::Gpu,
        resolution: 1080,
        fps: 60,
        bitrate_kbps: bitrate::table(1080, 60, codec).expect("1080p60 is in the table"),
        bitrate_from_table: true,
        lower_bitrate: true,
        microphone: false,
        microphone_device: None,
        exclusions: exclusions.iter().map(|e| e.to_string()).collect(),
        advanced: None,
        replay: false,
        replay_minutes: crate::replay::DEFAULT_MINUTES,
        transmit: true,
        replay_hotkey: crate::hotkey::DEFAULT.into(),
    }
}

pub fn source_exists(source: &Source, inventory: &Inventory) -> bool {
    match source {
        Source::Monitor { index } => inventory.monitors.iter().any(|m| m.index == *index),
        Source::Window { id } => inventory.windows.iter().any(|w| &w.id == id),
    }
}

/// Makes a saved or received config valid for this machine (spec 5: a codec approved on neither side
/// falls to auto and the bitrate goes back to the table; a source that is gone falls to monitor 0).
pub fn reconcile(config: StreamConfig, inventory: &Inventory) -> StreamConfig {
    let mut c = config;
    let mut back_to_table = false;
    // Both sides: the codec chosen for the GPU stays while the CPU encodes, and comes back with it.
    if let Some(fixed) = c.codec.fixed()
        && !approved(inventory).contains(&fixed)
    {
        c.codec = CodecChoice::Auto;
        back_to_table = true;
    }
    if ![1440, 1080, 720].contains(&c.resolution) {
        c.resolution = 1080;
        back_to_table = true;
    }
    if ![120, 90, 60, 30].contains(&c.fps) {
        c.fps = 60;
        back_to_table = true;
    }
    if !(MIN_KBPS..=MAX_KBPS).contains(&c.bitrate_kbps) {
        back_to_table = true;
    }
    // The headless stdin skips live-control's `configProblem`, which refuses every `state` whose
    // device is empty or over 256 chars (spec 2026-10-13-microphone-choice 4.1).
    if c.microphone_device.as_ref().is_some_and(|d| d.is_empty() || d.chars().count() > 256) {
        c.microphone_device = None;
    }
    if back_to_table {
        let codec = effective(&c, inventory);
        c.bitrate_kbps = bitrate::table(c.resolution, c.fps, codec).expect("valid resolution and fps");
        c.bitrate_from_table = true;
    }
    if !source_exists(&c.source, inventory) {
        c.source = Source::Monitor { index: 0 };
    }
    if let Some(a) = &c.advanced
        && !(["p1", "p2", "p3", "p4", "p5", "p6", "p7"].contains(&a.preset.as_str())
            && ["ll", "ull"].contains(&a.tune.as_str())
            && ["off", "qres", "fullres"].contains(&a.multipass.as_str())
            && (1..=10).contains(&a.keyframe_sec))
    {
        c.advanced = None;
    }
    if inventory.replay != Some(true) {
        c.replay = false;
        c.transmit = true; // no Transmit box either: Replay only needs an app that can Replay
    }
    if !(1..=crate::replay::MAX_MINUTES).contains(&c.replay_minutes) {
        c.replay_minutes = crate::replay::DEFAULT_MINUTES;
    }
    if crate::hotkey::parse(&c.replay_hotkey).is_none() {
        c.replay_hotkey = crate::hotkey::DEFAULT.into();
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Platform;
    use crate::platform::testing::TestPlatform;
    use crate::protocol::Encoder;

    fn inventory() -> Inventory {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn only_h264() -> Inventory {
        let mut inv = inventory();
        inv.encoders = vec![Encoder { codec: Codec::H264, encoder: "libopenh264".into(), reconfigures: false, cpu: true }];
        inv
    }

    #[test]
    fn a_file_from_before_encode_on_encodes_on_the_gpu_as_it_did() {
        let last = serde_json::to_value(StreamConfig { bitrate_from_table: true, bitrate_kbps: 10500, ..sample() }).unwrap();
        assert!(last.get("encodeOn").is_none(), "the GPU isn't written: this is the older file's shape");
        let saved: AppConfig = serde_json::from_value(serde_json::json!({ "last": last, "last_codec": "av1" })).unwrap();
        let c = restore(&saved, &inventory(), &[]);
        assert_eq!((c.encode_on, c.codec, c.bitrate_kbps), (EncodeOn::Gpu, CodecChoice::Av1, 10500));
        assert_eq!(restore(&AppConfig::default(), &inventory(), &[]).encode_on, EncodeOn::Gpu, "nothing saved");
    }

    #[test]
    fn the_cpu_and_the_codec_kept_for_the_gpu_survive_a_save_and_a_new_session() {
        let dir = std::env::temp_dir().join(format!("ss-config-encode-on-{}", std::process::id()));
        let path = dir.join("config.json");
        for (codec, on_gpu) in [(CodecChoice::Av1, 10500), (CodecChoice::H265, 12000), (CodecChoice::Auto, 10500)] {
            let typed = StreamConfig { encode_on: EncodeOn::Cpu, codec, bitrate_kbps: 9000, microphone: false, ..sample() };
            assert_eq!(reconcile(typed.clone(), &inventory()), typed, "the CPU doesn't make it, and it stays");
            save_last(&path, &typed, &inventory());
            assert_eq!(load(&path).last_codec, Some(Codec::H264), "what the CPU puts on air");
            assert_eq!(restore(&load(&path), &inventory(), &[]), typed, "a typed bitrate too");
            // From the table: H.264's on the CPU, the codec's own once back on the GPU.
            save_last(&path, &StreamConfig { bitrate_from_table: true, ..typed.clone() }, &inventory());
            assert_eq!(restore(&load(&path), &inventory(), &[]).bitrate_kbps, 16000, "1440p60 H.264");
            save_last(&path, &StreamConfig { bitrate_from_table: true, encode_on: EncodeOn::Gpu, ..typed }, &inventory());
            assert_eq!(restore(&load(&path), &inventory(), &[]).bitrate_kbps, on_gpu, "{codec:?} at 1440p60");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_choice_survives_an_inventory_without_that_side() {
        let mut no_cpu = inventory();
        no_cpu.encoders.retain(|e| !e.cpu);
        let on_cpu = StreamConfig { encode_on: EncodeOn::Cpu, ..sample() };
        assert_eq!(reconcile(on_cpu.clone(), &no_cpu), on_cpu);
        assert_eq!(reconcile(StreamConfig { codec: CodecChoice::Auto, ..sample() }, &only_h264()).encode_on, EncodeOn::Gpu, "no GPU encoder today");
    }

    #[test]
    fn replay_needs_an_app_that_can_and_a_duration_in_range() {
        let on = StreamConfig { replay: true, replay_minutes: 10, ..sample() };
        let kept = reconcile(on.clone(), &inventory());
        assert_eq!((kept.replay, kept.replay_minutes), (true, 10));
        let older = Inventory { replay: None, ..inventory() };
        assert!(!reconcile(on.clone(), &older).replay, "an app without Replay (older apps)");
        assert!(reconcile(StreamConfig { transmit: false, ..on.clone() }, &older).transmit, "nor Replay only");
        assert!(!reconcile(StreamConfig { transmit: false, ..on.clone() }, &inventory()).transmit);
        for minutes in [0, 11] {
            assert_eq!(reconcile(StreamConfig { replay_minutes: minutes, ..on.clone() }, &inventory()).replay_minutes, 5);
        }
        assert!(!default_config(&[Codec::H264], &[]).replay, "off by default");
    }

    #[test]
    fn a_saved_hotkey_stays_and_one_that_isnt_a_combination_is_the_default() {
        assert_eq!(reconcile(StreamConfig { replay_hotkey: "Alt+F9".into(), ..sample() }, &inventory()).replay_hotkey, "Alt+F9");
        assert_eq!(reconcile(StreamConfig { replay_hotkey: "nonsense".into(), ..sample() }, &inventory()).replay_hotkey, "Ctrl+Alt+R");
    }

    fn sample() -> StreamConfig {
        StreamConfig {
            source: Source::Monitor { index: 0 },
            codec: CodecChoice::Av1,
            encode_on: EncodeOn::Gpu,
            resolution: 1440,
            fps: 60,
            bitrate_kbps: 7500,
            bitrate_from_table: false,
            lower_bitrate: true,
            microphone: true,
            microphone_device: None,
            exclusions: vec!["Spotify.exe".into()],
            advanced: None,
            replay: false,
            replay_minutes: 5,
            transmit: true,
            replay_hotkey: crate::hotkey::DEFAULT.into(),
        }
    }

    #[test]
    fn a_new_session_starts_with_the_microphone_out_and_keeps_the_chosen_device() {
        let last = StreamConfig { microphone: true, microphone_device: Some("{0.0.1.00000000}.{gone}".into()), ..sample() };
        let saved = AppConfig { last: Some(last), ..AppConfig::default() };
        let c = restore(&saved, &inventory(), TestPlatform::DEFAULT_EXCLUSIONS);
        assert!(!c.microphone, "the last live had it in");
        assert_eq!(c.microphone_device.as_deref(), Some("{0.0.1.00000000}.{gone}"), "absent from the inventory, still remembered");
        assert!(!restore(&AppConfig::default(), &inventory(), TestPlatform::DEFAULT_EXCLUSIONS).microphone);
    }

    #[test]
    fn a_saved_monitor_is_the_same_screen_in_the_next_run_or_none() {
        let on = |devices: &[(u32, &str)]| {
            let monitors = devices.iter().map(|&(index, device)| crate::protocol::Monitor { index, name: "Screen".into(), width: 2560, height: 1440, device: device.into() }).collect();
            Inventory { monitors, ..inventory() }
        };
        let dir = std::env::temp_dir().join(format!("ss-config-monitor-{}", std::process::id()));
        let path = dir.join("config.json");
        let restored = |inventory: &Inventory| restore(&load(&path), inventory, &[]).source;
        // A went off during the run and B, still 1, was picked; the next run starts without A.
        let picked = StreamConfig { source: Source::Monitor { index: 1 }, ..sample() };
        save_last(&path, &picked, &on(&[(1, "B"), (2, "C")]));
        assert_eq!(restored(&on(&[(0, "B"), (1, "C")])), Source::Monitor { index: 0 }, "B, not the one numbered 1 now");
        let without = on(&[(0, "A"), (1, "C")]);
        let none = restored(&without);
        assert!(!source_exists(&none, &without), "B is off: nothing chosen, {none:?}");
        assert_eq!(restored(&on(&[(0, "C")])), Source::Monitor { index: 0 }, "the only one there is: another port, Remote Desktop");
        let (screen, by_kvm) = (r"\\?\DISPLAY#AAA0001#1&2b3c&0&UID101#{e6f0}", r"\\?\DISPLAY#Default_Monitor#1&2b3c&0&UID101#{e6f0}");
        save_last(&path, &picked, &on(&[(1, screen)]));
        assert_eq!(restored(&on(&[(0, "A"), (1, "C"), (2, by_kvm)])), Source::Monitor { index: 2 }, "the same connector, read by a KVM");
        assert_eq!(restored(&on(&[(0, by_kvm), (1, "C"), (2, screen)])), Source::Monitor { index: 2 }, "the same screen before its connector");
        let twice = on(&[(0, by_kvm), (1, by_kvm)]);
        assert!(!source_exists(&restored(&twice), &twice), "two on that connector: neither");
        save_last(&path, &picked, &on(&[(1, "")]));
        assert_eq!(restored(&on(&[(0, "A"), (1, "C")])), Source::Monitor { index: 1 }, "no device known (an older file): the index");
        save_last(&path, &StreamConfig { source: Source::Window { id: "0x000A12F4".into() }, ..sample() }, &on(&[(0, "A")]));
        assert_eq!(load(&path).last_monitor, None);
        assert!(!serde_json::to_string(&without).unwrap().contains("device"), "never on the wire");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_microphone_device_out_of_range_is_windows_default() {
        let with = |d: &str| reconcile(StreamConfig { microphone_device: Some(d.into()), ..sample() }, &inventory()).microphone_device;
        assert_eq!(with(""), None, "the server refuses an empty one in every state");
        assert_eq!(with(&"x".repeat(257)), None);
        assert_eq!(with(&"x".repeat(256)).map(|d| d.len()), Some(256));
    }

    #[test]
    fn advanced_out_of_range_falls_to_the_defaults() {
        let with = |f: fn(&mut crate::protocol::Advanced)| {
            let mut a = crate::protocol::Advanced::default();
            f(&mut a);
            StreamConfig { advanced: Some(a), ..sample() }
        };
        let valid = with(|a| {
            a.preset = "p6".into();
            a.tune = "ull".into();
            a.multipass = "qres".into();
            a.keyframe_sec = 10;
        });
        assert_eq!(reconcile(valid.clone(), &inventory()), valid);
        assert_eq!(reconcile(with(|a| a.preset = "p9".into()), &inventory()).advanced, None);
        assert_eq!(reconcile(with(|a| a.tune = "hq".into()), &inventory()).advanced, None);
        assert_eq!(reconcile(with(|a| a.multipass = "x".into()), &inventory()).advanced, None);
        assert_eq!(reconcile(with(|a| a.keyframe_sec = 0), &inventory()).advanced, None);
        assert_eq!(reconcile(with(|a| a.keyframe_sec = 11), &inventory()).advanced, None);
    }

    #[test]
    fn valid_config_is_kept() {
        assert_eq!(reconcile(sample(), &inventory()), sample());
    }

    #[test]
    fn unapproved_codec_falls_to_auto_and_bitrate_to_the_table() {
        let c = StreamConfig { codec: CodecChoice::H265, ..sample() };
        let r = reconcile(c, &only_h264());
        assert_eq!(r.codec, CodecChoice::Auto);
        assert_eq!(r.bitrate_kbps, 16000, "1440p60 H.264 from the table");
        assert!(r.bitrate_from_table, "back to the table: it follows the codec on air");
    }

    #[test]
    fn missing_window_or_monitor_falls_back_to_monitor_0() {
        let gone = StreamConfig { source: Source::Window { id: "0x00DEAD00".into() }, ..sample() };
        assert_eq!(reconcile(gone, &inventory()).source, Source::Monitor { index: 0 });
        let unplugged = StreamConfig { source: Source::Monitor { index: 3 }, ..sample() };
        assert_eq!(reconcile(unplugged, &inventory()).source, Source::Monitor { index: 0 });
        let present = StreamConfig { source: Source::Window { id: "0x000A12F4".into() }, ..sample() };
        assert_eq!(reconcile(present.clone(), &inventory()).source, present.source);
    }

    #[test]
    fn experimental_fps_is_kept() {
        for fps in [120, 90] {
            let c = StreamConfig { fps, ..sample() };
            assert_eq!(reconcile(c.clone(), &inventory()), c, "{fps} fps");
        }
    }

    #[test]
    fn bitrate_out_of_range_goes_back_to_the_table() {
        let c = StreamConfig { bitrate_kbps: 50_000, ..sample() };
        assert_eq!(reconcile(c, &inventory()).bitrate_kbps, 10500, "1440p60 AV1");
    }

    #[test]
    fn default_follows_auto() {
        let d = default_config(&[Codec::H264], TestPlatform::DEFAULT_EXCLUSIONS);
        assert_eq!((d.codec, d.resolution, d.fps, d.bitrate_kbps), (CodecChoice::Auto, 1080, 60, 10000));
        assert!(d.bitrate_from_table);
        assert_eq!(default_config(&[Codec::Av1, Codec::H264], TestPlatform::DEFAULT_EXCLUSIONS).bitrate_kbps, 7000);
        assert_eq!(d.exclusions, TestPlatform::DEFAULT_EXCLUSIONS, "the OS's defaults");
    }

    #[test]
    fn auto_bitrate_goes_back_to_the_table_when_the_effective_codec_changed() {
        let auto = StreamConfig { codec: CodecChoice::Auto, resolution: 1080, fps: 60, bitrate_kbps: 8000, ..sample() };
        let saved = AppConfig { last: Some(auto.clone()), last_codec: Some(Codec::Av1), ..AppConfig::default() };
        assert_eq!(restore(&saved, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_kbps, 10000, "AV1 failed the probe today: H.264's table value");
        let same = AppConfig { last_codec: Some(Codec::H264), ..saved.clone() };
        assert_eq!(restore(&same, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_kbps, 8000, "same codec: the manual value stays");
        assert!(restore(&saved, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_from_table, "back to the table: it follows again");
        assert!(!restore(&same, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_from_table, "typed stays typed");
        let filled = AppConfig { last: Some(StreamConfig { bitrate_kbps: 6000, bitrate_from_table: true, ..auto.clone() }), ..same.clone() };
        assert_eq!(restore(&filled, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_kbps, 10000, "filled from the table for another audience: H.264's now");
        let old_file = AppConfig { last_codec: None, ..saved };
        assert_eq!(restore(&old_file, &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS).bitrate_kbps, 8000, "file from before last_codec existed");
        assert_eq!(restore(&AppConfig::default(), &only_h264(), TestPlatform::DEFAULT_EXCLUSIONS), default_config(&[Codec::H264], TestPlatform::DEFAULT_EXCLUSIONS));
    }

    #[test]
    fn save_and_load_round_trip_and_corrupt_file_gives_default() {
        let dir = std::env::temp_dir().join(format!("ss-config-{}", std::process::id()));
        let path = dir.join("screen-share").join("config.json");
        let c = AppConfig { last: Some(sample()), last_codec: None, desktop_shortcut_asked: true, chime: Chime { on: false, volume: 0.25 }, ..AppConfig::default() };
        save(&path, &c).unwrap();
        assert_eq!(load(&path), c);
        save_last(&path, &StreamConfig { fps: 30, ..sample() }, &inventory());
        assert_eq!(load(&path).last.unwrap().fps, 30);
        assert_eq!(load(&path).chime, c.chime, "save_last keeps the rest");
        assert!(load(&path).desktop_shortcut_asked, "and the shortcut answer");
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load(&path), AppConfig::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_older_file_reads_with_the_default_chime() {
        let c: AppConfig = serde_json::from_str(r#"{"desktop_shortcut_asked":true}"#).unwrap();
        assert_eq!(c.chime, Chime { on: true, volume: 0.5 });
        let c: AppConfig = serde_json::from_str(r#"{"chime":{"on":false}}"#).unwrap();
        assert_eq!(c.chime, Chime { on: false, volume: 0.5 }, "a missing field takes its default");
    }

    /// A config.json live6ix wrote, with what v1 cut: the invite, the Discord announce, a Game Source
    /// and the transport. It loads, keeps everything else, and its next save writes none of them.
    #[test]
    fn a_live6ix_file_loads_and_the_cut_fields_are_dropped() {
        let text = r#"{
            "invite": "devinvitedevinvitedevinvit",
            "announce": "chat",
            "desktop_shortcut_asked": true,
            "chime": { "on": false, "volume": 0.3 },
            "last_codec": "av1",
            "last": {
                "source": { "type": "game", "id": "lol" },
                "codec": "auto", "resolution": 1080, "fps": 60, "bitrateKbps": 7000, "bitrateFromTable": true,
                "microphone": false, "exclusions": ["Spotify.exe"], "transport": "direct", "replay": true
            }
        }"#;
        let c: AppConfig = serde_json::from_str(text).unwrap();
        assert!(c.desktop_shortcut_asked);
        assert_eq!((c.chime, c.last_codec), (Chime { on: false, volume: 0.3 }, Some(Codec::Av1)));
        let last = c.last.clone().expect("the last config stays");
        assert_eq!((last.source, last.replay, last.exclusions), (Source::Monitor { index: 0 }, true, vec!["Spotify.exe".to_string()]));
        let restored = restore(&c, &inventory(), TestPlatform::DEFAULT_EXCLUSIONS);
        assert_eq!(restored.source, Source::Monitor { index: 0 });
        let written = serde_json::to_string(&c).unwrap();
        for cut in ["invite", "announce", "transport", "game"] {
            assert!(!written.contains(cut), "{cut} in {written}");
        }
        let window = text.replace(r#"{ "type": "game", "id": "lol" }"#, r#"{ "type": "window", "id": "0x000A12F4" }"#);
        let kept: AppConfig = serde_json::from_str(&window).unwrap();
        assert_eq!(kept.last.unwrap().source, Source::Window { id: "0x000A12F4".into() }, "a Source that still is one stays");
    }

    #[test]
    fn the_clips_folder_is_settable_by_hand_and_absent_until_chosen() {
        let c: AppConfig = serde_json::from_str(r#"{"clips_dir":"D:\\Clips"}"#).unwrap();
        assert_eq!(c.clips_dir.as_deref(), Some(Path::new("D:\\Clips")));
        assert_eq!(serde_json::from_str::<AppConfig>("{}").unwrap().clips_dir, None, "an older file");
        assert!(serde_json::to_value(AppConfig::default()).unwrap().get("clips_dir").is_none());
    }

    #[test]
    fn the_stun_servers_relays_and_rendezvous_page_are_settable_by_hand_and_survive_another_writer() {
        let dir = std::env::temp_dir().join(format!("config-stun-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"stun_servers":["stun.example.net:3478"],"relays":["ws://127.0.0.1:7000/"],"rendezvous":"http://127.0.0.1:8000/"}"#).unwrap();
        update(&path, |c| c.desktop_shortcut_asked = true).unwrap();
        let c = load(&path);
        assert_eq!(c.stun_servers.as_deref(), Some(&["stun.example.net:3478".to_string()][..]));
        let settings = crate::reach::Settings::new(c.stun_servers.as_deref(), c.relays.as_deref(), c.rendezvous.as_deref());
        assert_eq!(settings.stun, ["stun.example.net:3478"], "the Reach checks ask them");
        assert_eq!((settings.relays.as_slice(), settings.rendezvous.as_str()), (&["ws://127.0.0.1:7000/".to_string()][..], "http://127.0.0.1:8000/"), "and the Punched path these");
        let fresh = serde_json::to_value(AppConfig::default()).unwrap();
        assert!(["stun_servers", "relays", "rendezvous"].iter().all(|k| fresh.get(k).is_none()), "the built-in ones, unwritten");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_volume_outside_0_to_1_means_the_defaults() {
        assert_eq!(Chime { on: false, volume: 3.0 }.checked(), Chime::default());
        assert_eq!(Chime { on: false, volume: -0.1 }.checked(), Chime::default());
        assert_eq!(Chime { on: false, volume: 0.0 }.checked(), Chime { on: false, volume: 0.0 });
    }

    #[test]
    fn update_keeps_the_rest_and_concurrent_writers_lose_nothing() {
        let dir = std::env::temp_dir().join(format!("ss-config-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        save(&path, &AppConfig { desktop_shortcut_asked: true, ..AppConfig::default() }).unwrap();
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        if i % 2 == 0 {
                            update(&path, |c| c.chime.on = !c.chime.on).unwrap();
                        } else {
                            update(&path, |c| c.last_codec = Some(Codec::H265)).unwrap();
                        }
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let c = load(&path);
        assert!(c.desktop_shortcut_asked);
        assert_eq!(c.last_codec, Some(Codec::H265));
        assert!(c.chime.on, "80 flips land back on: none was lost");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_does_not_save_over_a_file_it_cannot_read_but_repairs_a_corrupt_one() {
        let dir = std::env::temp_dir().join(format!("ss-config-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A directory where the file should be: it exists, and reading it fails with something other than NotFound.
        let unreadable = dir.join("unreadable.json");
        std::fs::create_dir(&unreadable).unwrap();
        assert!(update(&unreadable, |c| c.chime.on = false).is_err());
        assert!(unreadable.is_dir() && !unreadable.with_extension("json.tmp").exists(), "nothing was written");
        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, b"{ not json").unwrap();
        update(&corrupt, |c| c.chime.on = false).unwrap();
        assert!(!load(&corrupt).chime.on, "a file that reads but doesn't parse starts from the default");
        let bad = dir.join("corrupt.json.bad");
        assert_eq!(std::fs::read(&bad).unwrap(), b"{ not json", "and is kept aside");
        std::fs::write(&corrupt, b"later").unwrap();
        update(&corrupt, |c| c.chime.on = false).unwrap();
        assert_eq!(std::fs::read(&bad).unwrap(), b"{ not json", "the first one stays: it had the choices");
        let empty = dir.join("empty.json");
        std::fs::write(&empty, b"").unwrap();
        update(&empty, |_| {}).unwrap();
        assert!(!dir.join("empty.json.bad").exists(), "nothing to keep");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
