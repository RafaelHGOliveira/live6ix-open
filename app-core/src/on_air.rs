//! What goes on air (GLOSSARY "On air"): the config, the Audience, the codec the running
//! transmitter was started with and Auto's wait to switch up. Each event returns the one `Action`
//! it takes; the session loop (`app.rs`) carries it out with the transmitter,
//! so nothing here waits, saves or sends.
//!
//! ADR 0001: Auto picks the codec from the Audience, down at once and up only after
//! `UPGRADE_WAIT`. ADR 0013: a bitrate change becomes a Reconfigure inside the running FFmpeg on an
//! encoder in the "reconfigures" set, unless that encoder failed one earlier in the session; the
//! session loop sends it with `set_bitrate` and Restarts when the transmitter says it can't.
//! Auto-lower's steps are Reconfigures too. The codec and the encoder come from the side in use
//! (`encoders::in_use`, GLOSSARY "Encode on").
use crate::bitrate;
use crate::encoders;
use crate::protocol::{Codec, CodecChoice, Encoder, Inventory, Source, StreamConfig};
use crate::transmitter::policy::AutoLower;
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::Instant;

/// Auto goes back to a better codec only after nobody held it back this long, so a reload or a
/// page opened and closed doesn't cost two restarts (spec 2026-10-08-auto-codec-by-audience 2).
pub const UPGRADE_WAIT: Duration = Duration::from_secs(60);

/// What an event changes on the air.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Nothing on the air: at most the config in memory, which the next state shows.
    Keep,
    /// Only the sound (`OnAir::sound`) changed: the running transmitter takes it on the air, and
    /// one that can't Restarts instead.
    SetAudio,
    /// A Restart for a change that needs a new FFmpeg; every Viewer reconnects.
    Restart,
    /// Auto follows the Audience to this codec: a Restart.
    Switch(Codec),
    /// Only the bitrate changed (and maybe the sound with it): the running FFmpeg takes `kbps`
    /// (`audio`: and the transmitter the new sound), no Restart.
    Reconfigure { kbps: u32, audio: bool },
}

/// What the Stream hears (GLOSSARY "On air"): the apps' sound, and the microphone mixed in when it's
/// on. The transmitter is started with it and handed each change; nothing else decides the sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub heard: Heard,
    /// The page's Exclusions. They apply to `Heard::Pc`; under App sound they ride along for the
    /// fallback, the PC's sound minus them when the app's can't be isolated.
    pub exclusions: Vec<String>,
    pub microphone: bool,
    /// The chosen capture device's id; `None` is Windows default (spec 2026-10-13-microphone-choice 3).
    pub microphone_device: Option<String>,
}

/// Which apps' sound goes on air (spec #38).
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// The whole PC's sound minus the Exclusions: a monitor Source.
    Pc,
    /// App sound: every process of these executables, followed by name (a window Source's
    /// executable). The Exclusions don't apply to it.
    App { exes: Vec<String> },
}

/// The warning when App sound can't be isolated and the PC's sound goes on air instead (spec #38).
pub fn cant_isolate(exes: &[String]) -> String {
    format!("Couldn't isolate {}'s sound; the whole PC's sound goes on air", exes.join(", "))
}

impl Sound {
    /// Whether going from `self` to `other` changes what the Stream hears now. Under App sound the
    /// Exclusions don't count: the transmitter keeps the ones it has until it is handed a sound for
    /// another reason.
    fn hears_differently(&self, other: &Sound) -> bool {
        match (&self.heard, &other.heard) {
            (Heard::App { .. }, Heard::App { .. }) => self.heard != other.heard || self.microphone != other.microphone || self.microphone_device != other.microphone_device,
            _ => self != other,
        }
    }
}

/// The on-air decisions of one session. `running` in its events: a transmitter is up and neither
/// stopped nor errored (only the session loop knows).
pub struct OnAir {
    config: StreamConfig,
    /// What every viewer declares (`audience`); `None` with no viewer known.
    audience: Option<Vec<Codec>>,
    /// The executable resolved for the window Source (its id, its exe), kept while that window is
    /// the Source so that no inventory refresh (the window dropped, or listed under another
    /// executable) flips the sound mid-live; forgotten on a Source change.
    window_exe: Option<(String, String)>,
    /// The codec the last transmitter was started with; `None` after a Stop.
    started: Option<Codec>,
    /// When Auto may switch to a better codec the Audience allows again.
    upgrade_at: Option<Instant>,
    /// The encoder the last transmitter was started with; `None` after a Stop.
    encoder: Option<Encoder>,
    /// Encoders whose Reconfigure failed in this session: a bitrate change on them Restarts.
    no_reconfigure: HashSet<String>,
    /// The bitrate FFmpeg's encoder has now: the start's, then each Reconfigure it took.
    bitrate_on_air: Option<u32>,
    /// While `lower_bitrate` is on and the encoder on air reconfigures, from the config's bitrate as
    /// the Ceiling.
    auto_lower: Option<AutoLower>,
}

impl OnAir {
    pub fn new(config: StreamConfig) -> Self {
        OnAir { config, audience: None, started: None, upgrade_at: None, encoder: None, no_reconfigure: HashSet::new(), bitrate_on_air: None, auto_lower: None, window_exe: None }
    }

    /// The bitrate on air, for `stats`; `None` with no transmitter started.
    pub fn bitrate_on_air(&self) -> Option<u32> {
        self.bitrate_on_air
    }

    /// The config as it goes on air: the Host page's, with a Bitrate from table following the codec.
    pub fn config(&self) -> &StreamConfig {
        &self.config
    }

    /// What the Stream hears with this config: a window Source its app's (the executable first
    /// resolved for that window from `inventory`, kept while it is the Source), a monitor the PC's
    /// minus the Exclusions.
    pub fn sound(&mut self, inventory: &Inventory) -> Sound {
        let id = match &self.config.source {
            Source::Window { id } => Some(id),
            _ => None,
        };
        if self.window_exe.as_ref().map(|(i, _)| i) != id {
            self.window_exe = id.and_then(|id| inventory.windows.iter().find(|w| w.id == *id)).map(|w| (w.id.clone(), w.exe.clone()));
        }
        let heard = self.window_exe.as_ref().map_or(Heard::Pc, |(_, exe)| Heard::App { exes: vec![exe.clone()] });
        Sound { heard, exclusions: self.config.exclusions.clone(), microphone: self.config.microphone, microphone_device: self.config.microphone_device.clone() }
    }

    /// When `upgrade` is due; `None` while no switch up waits.
    pub fn upgrade_at(&self) -> Option<Instant> {
        self.upgrade_at
    }

    /// The form's settings, already valid for this machine (`config::reconcile`) and saved by the
    /// caller as they came: the stream restarts only for what needs a new FFmpeg.
    pub fn configure(&mut self, config: StreamConfig, inventory: &Inventory, running: bool) -> Action {
        let sound_before = self.sound(inventory);
        let before = std::mem::replace(&mut self.config, config);
        // The page may not have seen the bitrate the app followed yet: a table one is the
        // codec's on air (or the next Start's), so it doesn't count as a video change. Another codec or
        // side is a Restart: the bitrate is already that one's.
        let same_codec = running && before.codec == self.config.codec && before.encode_on == self.config.encode_on;
        let codec = self.started.filter(|_| same_codec).unwrap_or_else(|| self.target(inventory));
        self.follow_table(codec);
        if !running {
            return Action::Keep;
        }
        // Microphone (and which one) and excluded apps change on the air when the transmitter can,
        // and so does the bitrate on an encoder that reconfigures; anything else needs a new
        // FFmpeg, and every viewer reconnects.
        let video_same = StreamConfig {
            microphone: before.microphone,
            microphone_device: before.microphone_device.clone(),
            exclusions: before.exclusions.clone(),
            bitrate_kbps: before.bitrate_kbps,
            bitrate_from_table: before.bitrate_from_table,
            lower_bitrate: before.lower_bitrate,
            replay_minutes: before.replay_minutes,
            replay_hotkey: before.replay_hotkey.clone(),
            ..self.config.clone()
        } == before;
        if !video_same {
            return Action::Restart;
        }
        let kbps = self.config.bitrate_kbps;
        // The Exclusions under App sound change nothing the Stream hears: no audio change.
        let audio = sound_before.hears_differently(&self.sound(inventory));
        let sound = if audio { Action::SetAudio } else { Action::Keep };
        if kbps == before.bitrate_kbps {
            if self.config.lower_bitrate == before.lower_bitrate {
                return sound;
            }
            // Auto-lower turned off puts a lowered bitrate back to the Ceiling at once.
            let lowered = self.auto_lower.as_ref().is_some_and(|a| a.current() != kbps);
            self.follow_ceiling();
            return if lowered { Action::Reconfigure { kbps, audio } } else { sound };
        }
        if !self.reconfigures() {
            return Action::Restart;
        }
        self.follow_ceiling();
        Action::Reconfigure { kbps, audio }
    }

    /// A transmitter's stats step: Auto-lower's next bitrate from the Viewers' reports
    /// (`reports::Reports::saturated`), as a Reconfigure. Nothing while the stream isn't streaming.
    /// A Restart starts over at the Ceiling (`start`); the transmitter's own retry keeps the
    /// bitrate last set, and so does the controller.
    pub fn stats(&mut self, saturated: Option<bool>, streaming: bool, now: Instant) -> Action {
        match self.auto_lower.as_mut().filter(|_| streaming).and_then(|a| a.update(now.into_std(), saturated)) {
            Some(kbps) => Action::Reconfigure { kbps, audio: false },
            None => Action::Keep,
        }
    }

    /// Auto-lower from the config's bitrate as the Ceiling, while its box is on and the encoder on
    /// air reconfigures; a manual bitrate starts it over.
    fn follow_ceiling(&mut self) {
        let kbps = self.config.bitrate_kbps;
        // Replay only has no upload to fall behind: the Ceiling stays (issue #49).
        if !self.config.lower_bitrate || !self.config.transmit || !self.reconfigures() {
            self.auto_lower = None;
        } else if let Some(a) = &mut self.auto_lower {
            a.ceiling_changed(kbps);
        } else {
            self.auto_lower = Some(AutoLower::new(kbps));
        }
    }

    /// The transmitter's encoder took a Reconfigure.
    pub fn bitrate_applied(&mut self, kbps: u32) {
        self.bitrate_on_air = Some(kbps);
    }

    /// A Reconfigure failed (no answer, or FFmpeg's `error`): the encoder is off the set for the
    /// rest of the session, and the stream Restarts.
    pub fn reconfigure_failed(&mut self) -> Action {
        if let Some(e) = &self.encoder {
            self.no_reconfigure.insert(e.encoder.clone());
        }
        self.auto_lower = None;
        Action::Restart
    }

    /// The encoder on air changes its bitrate inside FFmpeg.
    fn reconfigures(&self) -> bool {
        self.encoder.as_ref().is_some_and(|e| e.reconfigures && !self.no_reconfigure.contains(&e.encoder))
    }

    /// The server's `audience`. Auto follows it: down at once, so nobody is left unable to watch;
    /// up only after UPGRADE_WAIT, when `upgrade` checks again.
    pub fn audience(&mut self, codecs: Option<Vec<Codec>>, inventory: &Inventory, running: bool, now: Instant) -> Action {
        self.audience = codecs;
        let Some(on_air) = self.auto_on_air(inventory, running) else {
            self.upgrade_at = None;
            if !running {
                // The next Start uses the codec this audience allows: the page sees its bitrate now.
                self.follow_table(self.target(inventory));
            }
            return Action::Keep;
        };
        let target = self.target(inventory);
        if bitrate::better(target, on_air) {
            self.upgrade_at.get_or_insert(now + UPGRADE_WAIT);
            return Action::Keep;
        }
        self.upgrade_at = None;
        if target != on_air { Action::Switch(target) } else { Action::Keep }
    }

    /// UPGRADE_WAIT is over: switches only if the audience still allows the better codec.
    pub fn upgrade(&mut self, inventory: &Inventory, running: bool) -> Action {
        self.upgrade_at = None;
        let target = self.target(inventory);
        match self.auto_on_air(inventory, running) {
            Some(on_air) if bitrate::better(target, on_air) => Action::Switch(target),
            _ => Action::Keep,
        }
    }

    /// A transmitter starts now (Start, a Restart or a Switch): the encoder it uses.
    pub fn start(&mut self, inventory: &Inventory) -> Encoder {
        let codec = self.target(inventory);
        self.follow_table(codec);
        self.started = Some(codec);
        self.upgrade_at = None;
        let side = encoders::in_use(&inventory.encoders, self.config.encode_on);
        let encoder = encoders::pick(&side, codec).unwrap_or(Encoder { codec: Codec::H264, encoder: "libopenh264".into(), reconfigures: false, cpu: true });
        self.encoder = Some(encoder.clone());
        self.bitrate_on_air = Some(self.config.bitrate_kbps);
        self.auto_lower = None;
        self.follow_ceiling();
        encoder
    }

    /// The stream stopped: nothing on air, no switch waits.
    pub fn stop(&mut self) {
        self.started = None;
        self.upgrade_at = None;
        self.encoder = None;
        self.bitrate_on_air = None;
        self.auto_lower = None;
    }

    /// The codec a start uses, among those the side in use makes: auto skips what some viewer can't
    /// decode (spec 2026-10-08-auto-codec-by-audience 4).
    fn target(&self, inventory: &Inventory) -> Codec {
        let made = bitrate::codecs_in_use(inventory, self.config.encode_on);
        // Replay only: nobody watches, whoever has the page open (issue #49).
        let audience = self.audience.as_deref().filter(|_| self.config.transmit);
        bitrate::effective(bitrate::counted(self.config.codec, &made), &bitrate::allowed(&made, audience))
    }

    /// The running codec auto may still change; `None` stopped, errored, with a codec chosen by hand
    /// that the side in use makes, or in Replay only.
    fn auto_on_air(&self, inventory: &Inventory, running: bool) -> Option<Codec> {
        let auto = bitrate::counted(self.config.codec, &bitrate::codecs_in_use(inventory, self.config.encode_on)) == CodecChoice::Auto;
        self.started.filter(|_| running && self.config.transmit && auto)
    }

    /// A bitrate the page filled from the table becomes `codec`'s table value; a typed one stays (spec
    /// 2026-10-08-auto-codec-by-audience 3). In memory only: the next state shows the page the bitrate
    /// really used.
    fn follow_table(&mut self, codec: Codec) {
        if self.config.bitrate_from_table {
            self.config.bitrate_kbps = bitrate::table(self.config.resolution, self.config.fps, codec).unwrap_or(self.config.bitrate_kbps);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::protocol::{EncodeOn, Window};

    const RUNNING: bool = true;
    const STOPPED: bool = false;

    fn inventory() -> Inventory {
        serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap()).unwrap()
    }

    /// The fixture's inventory (AV1, H.265 and H.264 approved) and its default config: Auto, 1080p60,
    /// AV1's 7000 from the table.
    use crate::reports::Reports;

    fn on_air() -> (OnAir, Inventory) {
        let inventory = inventory();
        (OnAir::new(config::default_config(&config::approved(&inventory), &[])), inventory)
    }

    fn h264() -> Option<Vec<Codec>> {
        Some(vec![Codec::H264])
    }

    fn av1_and_h264() -> Option<Vec<Codec>> {
        Some(vec![Codec::Av1, Codec::H264])
    }

    #[test]
    fn auto_starts_on_what_the_audience_decodes_with_its_table_bitrate() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        assert_eq!(p.config().bitrate_kbps, 7000, "AV1 1080p60 from the table");
        assert_eq!(p.audience(h264(), &inv, STOPPED, now), Action::Keep, "stopped: only stored");
        assert_eq!(p.config().bitrate_kbps, 10000, "the page sees what Start will use");
        assert_eq!(p.start(&inv), Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: true, cpu: false }, "the GPU's by default");
        assert_eq!(p.config().bitrate_kbps, 10000);
    }

    /// The table the Host page's model reads too (`server/test/host-model.test.js`).
    #[test]
    fn encode_on_follows_the_table_shared_with_the_page() {
        let table: serde_json::Value = serde_json::from_str(include_str!("../../docs/protocol/encode-on-cases.json")).unwrap();
        for case in table["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let (mut p, mut inv) = on_air();
            inv.encoders = serde_json::from_value(case["encoders"].clone()).unwrap();
            p.config.codec = serde_json::from_value(case["codec"].clone()).unwrap();
            p.config.encode_on = case.get("encodeOn").map_or(EncodeOn::Gpu, |v| serde_json::from_value(v.clone()).unwrap());
            let cannot_decode: Vec<Codec> = case.get("cannotDecode").map_or(Vec::new(), |v| serde_json::from_value(v.clone()).unwrap());
            let audience = [Codec::Av1, Codec::H265, Codec::H264].into_iter().filter(|c| !cannot_decode.contains(c)).collect();
            p.audience(Some(audience), &inv, STOPPED, Instant::now());
            let encoder = p.start(&inv);
            let aired = serde_json::json!({ "codec": encoder.codec, "encoder": encoder.encoder, "kbps": p.config().bitrate_kbps });
            assert_eq!(aired, case["onAir"], "{name}");
            assert_eq!(serde_json::to_value(p.config().codec).unwrap(), case["codec"], "{name}: the choice is kept");
        }
    }

    #[test]
    fn a_switch_of_side_on_air_is_one_restart_and_the_codec_and_its_table_bitrate_come_back() {
        for (codec, on_gpu, kbps) in [(CodecChoice::Av1, Codec::Av1, 7000), (CodecChoice::H265, Codec::H265, 8000), (CodecChoice::Auto, Codec::Av1, 7000)] {
            let (mut p, inv) = on_air();
            p.configure(StreamConfig { codec, ..p.config().clone() }, &inv, STOPPED);
            assert_eq!((p.start(&inv).codec, p.config().bitrate_kbps), (on_gpu, kbps));

            let gpu = p.config().clone();
            assert_eq!(p.configure(StreamConfig { encode_on: EncodeOn::Cpu, ..gpu }, &inv, RUNNING), Action::Restart);
            assert_eq!(p.config().bitrate_kbps, 10000, "H.264's before the new FFmpeg starts");
            assert_eq!((p.start(&inv).encoder.as_str(), p.config().bitrate_kbps, p.config().codec), ("libopenh264", 10000, codec));
            let same = p.config().clone();
            assert_eq!(p.configure(same, &inv, RUNNING), Action::Keep, "one Restart, not two");

            let cpu = p.config().clone();
            assert_eq!(p.configure(StreamConfig { encode_on: EncodeOn::Gpu, ..cpu }, &inv, RUNNING), Action::Restart);
            assert_eq!((p.start(&inv).codec, p.config().bitrate_kbps), (on_gpu, kbps), "{codec:?} is back");
        }
    }

    #[test]
    fn a_choice_whose_side_is_gone_is_kept_and_applies_once_it_is_back() {
        for (choice, missing_cpu, meanwhile, back) in [(EncodeOn::Cpu, true, "av1_nvenc", "libopenh264"), (EncodeOn::Gpu, false, "libopenh264", "av1_nvenc")] {
            let (mut p, inv) = on_air();
            let mut one_side = inv.clone();
            one_side.encoders.retain(|e| e.cpu != missing_cpu);
            p.configure(StreamConfig { encode_on: choice, ..p.config().clone() }, &one_side, STOPPED);
            assert_eq!(p.start(&one_side).encoder, meanwhile);
            p.configure(StreamConfig { fps: 30, ..p.config().clone() }, &one_side, RUNNING);
            assert_eq!(p.config().encode_on, choice, "another setting changed");
            assert_eq!(p.start(&inv).encoder, back);
        }
    }

    #[test]
    fn a_typed_bitrate_stays_when_the_side_changes() {
        let (mut p, inv) = on_air();
        p.configure(StreamConfig { codec: CodecChoice::Av1, bitrate_kbps: 6000, bitrate_from_table: false, ..p.config().clone() }, &inv, STOPPED);
        p.start(&inv);
        for encode_on in [EncodeOn::Cpu, EncodeOn::Gpu] {
            assert_eq!(p.configure(StreamConfig { encode_on, ..p.config().clone() }, &inv, RUNNING), Action::Restart);
            p.start(&inv);
            assert_eq!((p.config().bitrate_kbps, p.bitrate_on_air()), (6000, Some(6000)), "{encode_on:?}");
        }
    }

    #[test]
    fn the_audience_never_moves_the_stream_off_h264_while_the_cpu_encodes() {
        for codec in [CodecChoice::Auto, CodecChoice::Av1] {
            let (mut p, inv) = on_air();
            let now = Instant::now();
            p.configure(StreamConfig { codec, encode_on: EncodeOn::Cpu, ..p.config().clone() }, &inv, STOPPED);
            assert_eq!(p.start(&inv).encoder, "libopenh264");
            for audience in [None, av1_and_h264(), h264(), Some(vec![Codec::Av1]), Some(vec![])] {
                assert_eq!(p.audience(audience.clone(), &inv, RUNNING, now), Action::Keep, "{codec:?}, {audience:?}");
                assert_eq!(p.upgrade_at(), None);
            }
            p.audience(None, &inv, RUNNING, now);
            assert_eq!(p.upgrade(&inv, RUNNING), Action::Keep);
        }
    }

    /// OpenH264 takes no bitrate on the air: what the Host page says while the CPU is in use.
    #[test]
    fn on_the_cpu_a_new_bitrate_restarts_and_auto_lower_never_steps() {
        let (mut p, inv) = on_air();
        p.configure(StreamConfig { encode_on: EncodeOn::Cpu, ..p.config().clone() }, &inv, STOPPED);
        p.start(&inv);
        assert!(p.config().lower_bitrate, "the box is on");
        assert_eq!(p.stats(Some(true), RUNNING, Instant::now()), Action::Keep, "most Viewers degrade");
        let typed = StreamConfig { bitrate_kbps: 6000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Restart);
    }

    #[test]
    fn auto_switches_down_at_once_and_up_only_after_the_wait() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        assert_eq!(p.start(&inv).codec, Codec::Av1);

        assert_eq!(p.audience(h264(), &inv, RUNNING, now), Action::Switch(Codec::H264), "down at once");
        assert_eq!(p.upgrade_at(), None);
        assert_eq!(p.start(&inv).codec, Codec::H264);
        assert_eq!(p.config().bitrate_kbps, 10000);

        assert_eq!(p.audience(None, &inv, RUNNING, now), Action::Keep, "up waits");
        assert_eq!(p.upgrade_at(), Some(now + UPGRADE_WAIT));
        let later = now + Duration::from_secs(10);
        assert_eq!(p.audience(av1_and_h264(), &inv, RUNNING, later), Action::Keep);
        assert_eq!(p.upgrade_at(), Some(now + UPGRADE_WAIT), "another change that still allows AV1 doesn't push the wait");
        assert_eq!(p.audience(h264(), &inv, RUNNING, later), Action::Keep, "H.264 only again: no restart");
        assert_eq!(p.upgrade_at(), None, "and the wait is dropped");

        assert_eq!(p.audience(av1_and_h264(), &inv, RUNNING, later), Action::Keep);
        p.audience = h264(); // changed again without reaching `audience`'s decision
        assert_eq!(p.upgrade(&inv, RUNNING), Action::Keep, "the wait over, it checks again");

        assert_eq!(p.audience(av1_and_h264(), &inv, RUNNING, later), Action::Keep);
        assert_eq!(p.upgrade(&inv, RUNNING), Action::Switch(Codec::Av1));
        assert_eq!(p.upgrade_at(), None);
        p.start(&inv);
        assert_eq!(p.config().bitrate_kbps, 7000);
        p.stop();
        assert_eq!(p.upgrade_at(), None);
    }

    #[test]
    fn an_upgrade_off_air_switches_nothing() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        p.audience(h264(), &inv, STOPPED, now);
        p.start(&inv);
        assert_eq!(p.audience(None, &inv, RUNNING, now), Action::Keep);
        assert!(p.upgrade_at().is_some());
        assert_eq!(p.upgrade(&inv, STOPPED), Action::Keep, "errored meanwhile: the next Start picks the codec");
        assert_eq!(p.upgrade_at(), None);
    }

    #[test]
    fn a_codec_chosen_by_hand_and_a_hand_bitrate_never_follow_the_audience() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        p.config.codec = CodecChoice::Av1;
        assert_eq!(p.start(&inv).codec, Codec::Av1);
        assert_eq!(p.audience(h264(), &inv, RUNNING, now), Action::Keep);
        assert_eq!(p.upgrade_at(), None);
        p.stop();

        p.config.codec = CodecChoice::Auto;
        p.config.bitrate_kbps = 7000;
        p.config.bitrate_from_table = false;
        assert_eq!(p.start(&inv).codec, Codec::H264);
        assert_eq!(p.config().bitrate_kbps, 7000);
    }

    #[test]
    fn the_flag_not_the_number_decides_whether_the_bitrate_follows() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        // The Codex case: 10 Mbit/s typed as an upload cap at 1440p60, equal to AV1's table value.
        p.config.resolution = 1440;
        p.config.bitrate_kbps = 10000;
        p.config.bitrate_from_table = false;
        assert_eq!(p.start(&inv).codec, Codec::Av1);
        assert_eq!(p.audience(h264(), &inv, RUNNING, now), Action::Switch(Codec::H264));
        p.start(&inv);
        assert_eq!(p.config().bitrate_kbps, 10000, "never 16 Mbit/s");
        p.stop();

        // From the table, even a number that is no table value follows.
        p.config.bitrate_kbps = 7000;
        p.config.bitrate_from_table = true;
        assert_eq!(p.start(&inv).codec, Codec::H264);
        assert_eq!(p.config().bitrate_kbps, 16000);
    }

    #[test]
    fn stopped_or_errored_an_audience_only_moves_a_table_bitrate() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        assert_eq!(p.audience(h264(), &inv, STOPPED, now), Action::Keep, "stopped: nothing starts");
        assert_eq!(p.config().bitrate_kbps, 10000, "the page sees what Start will use");
        p.audience(None, &inv, STOPPED, now);
        assert_eq!(p.config().bitrate_kbps, 7000, "AV1 again");
        p.config.bitrate_from_table = false;
        p.audience(h264(), &inv, STOPPED, now);
        assert_eq!(p.config().bitrate_kbps, 7000, "typed stays");

        p.config.bitrate_from_table = true;
        p.start(&inv);
        // Errored: the transmitter stays until the next Start, but nothing runs.
        assert_eq!(p.audience(None, &inv, STOPPED, now), Action::Keep, "errored: nothing restarts");
        assert_eq!(p.upgrade_at(), None);
        assert_eq!(p.config().bitrate_kbps, 7000, "the next Start's");
    }

    #[test]
    fn configure_while_stopped_changes_nothing_on_the_air() {
        let (mut p, inv) = on_air();
        let wanted = StreamConfig { fps: 30, ..p.config().clone() };
        assert_eq!(p.configure(wanted, &inv, STOPPED), Action::Keep);
        assert_eq!((p.config().fps, p.config().bitrate_kbps), (30, 6500), "a Bitrate from table follows its row");
    }

    #[test]
    fn a_monitor_source_hears_the_pc_minus_the_exclusions_and_the_microphone() {
        let (mut p, inv) = on_air();
        let config = StreamConfig { microphone: true, exclusions: vec!["Discord.exe".into(), "Spotify.exe".into()], ..p.config().clone() };
        p.configure(config, &inv, STOPPED);
        assert_eq!(p.sound(&inv), Sound { heard: Heard::Pc, exclusions: vec!["Discord.exe".into(), "Spotify.exe".into()], microphone: true, microphone_device: None });
    }

    #[test]
    fn a_window_source_hears_only_its_app_and_the_microphone() {
        let (mut p, inv) = on_air();
        let window = Source::Window { id: "0x000A12F4".into() };
        let config = StreamConfig { source: window, microphone: true, exclusions: vec!["Discord.exe".into()], ..p.config().clone() };
        p.configure(config, &inv, STOPPED);
        let app = Heard::App { exes: vec!["notepad.exe".into()] };
        let sound = Sound { heard: app, exclusions: vec!["Discord.exe".into()], microphone: true, microphone_device: None };
        assert_eq!(p.sound(&inv), sound, "the window's executable, from the inventory; the Exclusions for the fallback");
    }

    /// The table the Host page's `appSound` reads too (`server/test/form.test.js`): each step a
    /// Source and a refresh of the inventory's windows, and what goes on air.
    #[test]
    fn app_sound_follows_the_table_shared_with_the_page() {
        let table: serde_json::Value = serde_json::from_str(include_str!("../../docs/protocol/app-sound-cases.json")).unwrap();
        for case in table["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let (mut p, mut inv) = on_air();
            inv.process_loopback = case["processLoopback"].as_bool().unwrap();
            for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                p.config.source = serde_json::from_value(step["source"].clone()).unwrap();
                inv.windows = step["windows"].as_array().unwrap().iter().map(|w| Window { id: w["id"].as_str().unwrap().into(), title: String::new(), exe: w["exe"].as_str().unwrap().into() }).collect();
                let heard = match &step["heard"] {
                    serde_json::Value::String(pc) if pc == "pc" => Heard::Pc,
                    app => Heard::App { exes: serde_json::from_value(app["app"].clone()).unwrap() },
                };
                assert_eq!(p.sound(&inv).heard, heard, "{name}, step {}", i + 1);
            }
        }
    }

    #[test]
    fn a_microphone_change_keeps_the_window_s_app() {
        let (mut p, mut inv) = on_air();
        p.config.source = Source::Window { id: "0x000A12F4".into() };
        p.start(&inv);
        let heard = p.sound(&inv).heard;
        inv.windows.retain(|w| w.id != "0x000A12F4");
        let microphone = StreamConfig { microphone: !p.config().microphone, ..p.config().clone() };
        assert_eq!(p.configure(microphone, &inv, RUNNING), Action::SetAudio);
        assert_eq!(p.sound(&inv).heard, heard, "a microphone change doesn't flip it to the PC's sound");
    }

    #[test]
    fn a_device_only_change_is_set_audio_under_a_monitor_and_a_window_source() {
        for source in [Source::Monitor { index: 0 }, Source::Window { id: "0x000A12F4".into() }] {
            let (mut p, inv) = on_air();
            p.config.source = source.clone();
            p.start(&inv);
            assert!(matches!(p.sound(&inv).heard, Heard::App { .. }) == matches!(source, Source::Window { .. }), "{source:?}");
            let chosen = StreamConfig { microphone_device: Some("{0.0.1.00000000}.{usb}".into()), ..p.config().clone() };
            assert_eq!(p.configure(chosen, &inv, RUNNING), Action::SetAudio, "{source:?}");
            assert_eq!(p.sound(&inv).microphone_device.as_deref(), Some("{0.0.1.00000000}.{usb}"), "{source:?}");
        }
    }

    #[test]
    fn the_warning_names_the_window_s_executable() {
        assert_eq!(cant_isolate(&["notepad.exe".to_string()]), "Couldn't isolate notepad.exe's sound; the whole PC's sound goes on air");
    }

    #[test]
    fn under_a_window_source_the_exclusions_change_nothing_on_air_and_the_microphone_does() {
        let (mut p, inv) = on_air();
        p.config.source = Source::Window { id: "0x000A12F4".into() };
        p.start(&inv);
        let excluded = StreamConfig { exclusions: vec!["Discord.exe".into()], ..p.config().clone() };
        assert_eq!(p.configure(excluded, &inv, RUNNING), Action::Keep, "the list doesn't apply to App sound");
        let microphone = StreamConfig { microphone: !p.config().microphone, ..p.config().clone() };
        assert_eq!(p.configure(microphone, &inv, RUNNING), Action::SetAudio);
        let app = Heard::App { exes: vec!["notepad.exe".into()] };
        assert_eq!((p.sound(&inv).heard, p.sound(&inv).exclusions), (app, vec!["Discord.exe".into()]), "handed with the microphone, the Exclusions for the fallback come along");
        let monitor = StreamConfig { source: Source::Monitor { index: 0 }, ..p.config().clone() };
        assert_eq!(p.configure(monitor, &inv, RUNNING), Action::Restart, "a Source change Restarts, with the new sound");
        assert_eq!((p.sound(&inv).heard, p.sound(&inv).exclusions), (Heard::Pc, vec!["Discord.exe".into()]));
    }

    #[test]
    fn from_a_monitor_to_a_window_restarts_with_the_window_s_app() {
        let (mut p, inv) = on_air();
        p.start(&inv);
        assert_eq!(p.sound(&inv).heard, Heard::Pc);
        let window = StreamConfig { source: Source::Window { id: "0x000A12F4".into() }, ..p.config().clone() };
        assert_eq!(p.configure(window, &inv, RUNNING), Action::Restart, "a Source change Restarts");
        assert_eq!(p.sound(&inv).heard, Heard::App { exes: vec!["notepad.exe".into()] }, "the new transmitter hears the window's app");
    }

    #[test]
    fn sound_changes_on_the_air_and_video_restarts() {
        let (mut p, inv) = on_air();
        p.start(&inv);
        let excluded = StreamConfig { exclusions: vec!["Discord.exe".into()], ..p.config().clone() };
        assert_eq!(p.configure(excluded, &inv, RUNNING), Action::SetAudio, "excluded apps alone");
        let sound = StreamConfig { microphone: !p.config().microphone, exclusions: Vec::new(), ..p.config().clone() };
        assert_eq!(p.configure(sound, &inv, RUNNING), Action::SetAudio, "microphone and excluded apps");
        let fps = StreamConfig { fps: 30, ..p.config().clone() };
        assert_eq!(p.configure(fps, &inv, RUNNING), Action::Restart, "a video change restarts");
    }

    #[test]
    fn a_bitrate_change_reconfigures_an_encoder_in_the_set() {
        let (mut p, inv) = on_air();
        assert!(p.start(&inv).reconfigures, "av1_nvenc in the fixture");
        assert_eq!(p.bitrate_on_air(), Some(7000));
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Reconfigure { kbps: 9000, audio: false });
        assert_eq!(p.bitrate_on_air(), Some(7000), "until FFmpeg took it");
        p.bitrate_applied(9000);
        assert_eq!(p.bitrate_on_air(), Some(9000));
        let both = StreamConfig { bitrate_kbps: 6000, microphone: !p.config().microphone, ..p.config().clone() };
        assert_eq!(p.configure(both, &inv, RUNNING), Action::Reconfigure { kbps: 6000, audio: true }, "sound and bitrate together: neither restarts");
        let off = StreamConfig { lower_bitrate: false, ..p.config().clone() };
        assert_eq!(p.configure(off, &inv, RUNNING), Action::Keep, "Auto-lower alone changes nothing on the air");
        let video = StreamConfig { bitrate_kbps: 5000, fps: 30, ..p.config().clone() };
        assert_eq!(p.configure(video, &inv, RUNNING), Action::Restart, "with a video change it Restarts");
        p.stop();
        assert_eq!(p.bitrate_on_air(), None);
    }

    #[test]
    fn an_encoder_outside_the_set_or_that_failed_restarts_for_the_bitrate() {
        let (mut p, mut inv) = on_air();
        let encoder = p.start(&inv);
        assert_eq!(p.reconfigure_failed(), Action::Restart);
        p.start(&inv);
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Restart, "off the set for the rest of the session");
        p.stop();
        p.start(&inv);
        assert_eq!(p.configure(StreamConfig { bitrate_kbps: 8000, ..p.config().clone() }, &inv, RUNNING), Action::Restart, "a Stop doesn't put it back");

        let (mut p, _) = on_air();
        inv.encoders.iter_mut().for_each(|e| e.reconfigures = false); // an older app
        assert_eq!(p.start(&inv), Encoder { reconfigures: false, ..encoder });
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Restart);
    }

    #[test]
    fn auto_lower_steps_are_reconfigures_while_streaming_on_an_encoder_in_the_set() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        p.start(&inv); // av1_nvenc at 7000, the box on by default
        assert_eq!(p.stats(Some(true), STOPPED, now), Action::Keep, "not while restarting");
        assert_eq!(p.stats(Some(true), RUNNING, now), Action::Reconfigure { kbps: 5300, audio: false });
        assert_eq!(p.stats(None, RUNNING, at(10)), Action::Keep, "nobody reports");

        let off = StreamConfig { lower_bitrate: false, ..p.config().clone() };
        assert_eq!(p.configure(off.clone(), &inv, RUNNING), Action::Reconfigure { kbps: 7000, audio: false }, "off puts the Ceiling back at once");
        assert_eq!(p.stats(Some(true), RUNNING, at(20)), Action::Keep, "and never steps");
        assert_eq!(p.configure(StreamConfig { lower_bitrate: true, ..off }, &inv, RUNNING), Action::Keep, "on again, from the Ceiling");
        assert_eq!(p.stats(Some(true), RUNNING, at(30)), Action::Reconfigure { kbps: 5300, audio: false });

        let typed = StreamConfig { bitrate_kbps: 8000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Reconfigure { kbps: 8000, audio: false }, "a manual bitrate goes on air at once");
        assert_eq!(p.stats(Some(true), RUNNING, at(31)), Action::Reconfigure { kbps: 6000, audio: false }, "from the new Ceiling, without the 4 s wait");

        p.reconfigure_failed();
        p.start(&inv);
        assert_eq!(p.stats(Some(true), RUNNING, at(60)), Action::Keep, "an encoder off the set never steps");
    }

    #[test]
    fn a_sound_change_from_a_page_behind_the_followed_bitrate_stays_on_the_air() {
        let (mut p, inv) = on_air();
        let page = p.config().clone(); // 7000 from AV1's table, before the H.264 viewer
        p.audience(h264(), &inv, STOPPED, Instant::now());
        p.start(&inv);
        assert_eq!(p.config().bitrate_kbps, 10000);
        let sound = StreamConfig { microphone: !page.microphone, ..page };
        assert_eq!(p.configure(sound, &inv, RUNNING), Action::SetAudio, "no restart");
        assert_eq!(p.config().bitrate_kbps, 10000, "still H.264's");
    }

    fn replay_only(p: &OnAir) -> StreamConfig {
        StreamConfig { replay: true, transmit: false, ..p.config().clone() }
    }

    #[test]
    fn every_change_between_transmit_and_replay_restarts() {
        let (mut p, inv) = on_air();
        let transmit_only = p.config().clone();
        let both = StreamConfig { replay: true, ..transmit_only.clone() };
        let only = replay_only(&p);
        for (from, to, name) in [
            (&transmit_only, &both, "Transmit only to both"),
            (&both, &transmit_only, "both to Transmit only"),
            (&both, &only, "both to Replay only: the RTSP destination goes"),
            (&only, &both, "Replay only to both: the RTSP destination is missing"),
            (&only, &transmit_only, "Replay only to Transmit only"),
            (&transmit_only, &only, "Transmit only to Replay only"),
        ] {
            p.configure(from.clone(), &inv, STOPPED);
            p.start(&inv);
            assert_eq!(p.configure(to.clone(), &inv, RUNNING), Action::Restart, "{name}");
            p.stop();
        }
    }

    #[test]
    fn a_device_only_change_with_replay_on_is_set_audio() {
        let (mut p, inv) = on_air();
        p.configure(StreamConfig { replay: true, ..p.config().clone() }, &inv, STOPPED);
        p.start(&inv);
        let chosen = StreamConfig { microphone_device: Some("{0.0.1.00000000}.{usb}".into()), ..p.config().clone() };
        assert_eq!(p.configure(chosen, &inv, RUNNING), Action::SetAudio);
    }

    #[test]
    fn turning_replay_on_with_a_device_change_restarts() {
        let (mut p, inv) = on_air();
        p.start(&inv);
        let both = StreamConfig {
            replay: true,
            microphone_device: Some("{0.0.1.00000000}.{usb}".into()),
            ..p.config().clone()
        };
        assert_eq!(p.configure(both, &inv, RUNNING), Action::Restart);
    }

    /// Viewer report sequences (issue #29): every 2 s from `t0`, each step one report per Viewer
    /// (true: degraded, none: silent), then the transmitter's stats step. What each step put on air.
    fn fed(p: &mut OnAir, reports: &mut Reports, t0: Instant, from: u64, steps: &[impl AsRef<[Option<bool>]>]) -> Vec<Option<u32>> {
        use crate::reports::tests::{clean, lossy};
        steps
            .iter()
            .enumerate()
            .map(|(i, viewers)| {
                let now = t0 + Duration::from_secs(from + 2 * i as u64);
                for (socket, degraded) in viewers.as_ref().iter().enumerate() {
                    if let Some(d) = degraded {
                        reports.take(socket as u64, &if *d { lossy() } else { clean() }, now);
                    }
                }
                match p.stats(reports.saturated(now), RUNNING, now) {
                    Action::Reconfigure { kbps, audio: false } => Some(kbps),
                    Action::Keep => None,
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    const D: Option<bool> = Some(true);
    const C: Option<bool> = Some(false);

    #[test]
    fn viewer_reports_lower_when_most_degrade_hold_for_one_and_raise_when_clean_up_to_the_ceiling() {
        let (mut p, inv) = on_air();
        p.start(&inv); // av1_nvenc at 7000, the Ceiling
        let t0 = Instant::now();
        let mut r = Reports::default();
        assert_eq!(fed(&mut p, &mut r, t0, 0, &[&[D, C, C], &[D, C, C], &[D, C, C], &[C, D, C]]), [None; 4], "one of three degrades: hold");
        assert_eq!(fed(&mut p, &mut r, t0, 8, &[&[D, D, C], &[D, D, C], &[D, D, D]]), [Some(5300), None, Some(4000)], "two of three, then all: down every 4 s");
        assert_eq!(fed(&mut p, &mut r, t0, 14, &[&[D, D, D]; 3]), [None, Some(3500), None], "down to half the Ceiling, the floor");
        let clean: Vec<Vec<Option<bool>>> = (0..31).map(|i| vec![C, C, if i % 2 == 0 { D } else { C }]).collect();
        let raised = fed(&mut p, &mut r, t0, 20, &clean);
        assert_eq!(raised.iter().flatten().copied().collect::<Vec<_>>(), [4200, 4900], "one lossy Viewer doesn't hold the raise back: +10 % every 30 s");
        let up = fed(&mut p, &mut r, t0, 82, &[[C, C, C]; 60]);
        assert_eq!(up.iter().flatten().copied().collect::<Vec<_>>(), [5600, 6300, 7000], "back to the Ceiling and never above it");
        assert_eq!(p.bitrate_on_air(), Some(7000), "the stats steps don't apply the bitrate: the transmitter's answer does");
    }

    #[test]
    fn viewer_reports_move_nothing_with_auto_lower_off_and_a_silent_room_moves_nothing() {
        let (mut p, inv) = on_air();
        p.start(&inv);
        let t0 = Instant::now();
        let mut r = Reports::default();
        let off = StreamConfig { lower_bitrate: false, ..p.config().clone() };
        assert_eq!(p.configure(off, &inv, RUNNING), Action::Keep);
        assert_eq!(fed(&mut p, &mut r, t0, 0, &[&[D, D]; 10]), [None; 10], "the checkbox off");

        let (mut p, _) = on_air();
        p.start(&inv);
        let mut r = Reports::default();
        assert_eq!(fed(&mut p, &mut r, t0, 0, &[&[D]]), [Some(5300)], "a single Viewer is its own majority");
        assert_eq!(fed(&mut p, &mut r, t0, 6, &[&[None]; 40]), [None; 40], "it stops reporting: no signal, the bitrate stays");
    }

    #[test]
    fn replay_only_never_auto_lowers_and_stays_at_the_ceiling() {
        let (mut p, inv) = on_air();
        let only = replay_only(&p);
        p.configure(only, &inv, STOPPED);
        assert!(p.start(&inv).reconfigures, "an encoder that could");
        let now = Instant::now();
        assert_eq!(p.stats(Some(true), RUNNING, now), Action::Keep, "no upload to hold it back");
        assert_eq!(p.stats(Some(true), RUNNING, now + Duration::from_secs(30)), Action::Keep);
        assert_eq!(p.bitrate_on_air(), Some(7000));
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..p.config().clone() };
        assert_eq!(p.configure(typed, &inv, RUNNING), Action::Reconfigure { kbps: 9000, audio: false }, "a new Ceiling still lands");
        assert_eq!(p.stats(Some(true), RUNNING, now + Duration::from_secs(60)), Action::Keep);

        let back = StreamConfig { transmit: true, ..p.config().clone() };
        assert_eq!(p.configure(back, &inv, RUNNING), Action::Restart);
        p.start(&inv);
        assert!(matches!(p.stats(Some(true), RUNNING, now + Duration::from_secs(90)), Action::Reconfigure { .. }), "on air, Auto-lower is back");
    }

    #[test]
    fn replay_only_under_auto_uses_the_best_codec_whoever_has_the_page_open() {
        let (mut p, inv) = on_air();
        let now = Instant::now();
        p.audience(h264(), &inv, STOPPED, now);
        assert_eq!(p.config().bitrate_kbps, 10000, "H.264's with a Live");
        let only = replay_only(&p);
        p.configure(only, &inv, STOPPED);
        assert_eq!(p.config().bitrate_kbps, 7000, "the page sees what Start will use");
        assert_eq!(p.start(&inv).codec, Codec::Av1, "nobody watches: the best Approved");
        assert_eq!(p.audience(h264(), &inv, RUNNING, now), Action::Keep, "no Switch for a page that isn't watching");
        assert_eq!(p.audience(None, &inv, RUNNING, now), Action::Keep);
        assert_eq!(p.upgrade_at(), None);

        // Transmit on: the Audience decides again.
        p.audience(h264(), &inv, RUNNING, now);
        let back = StreamConfig { transmit: true, ..p.config().clone() };
        assert_eq!(p.configure(back, &inv, RUNNING), Action::Restart);
        assert_eq!(p.start(&inv).codec, Codec::H264);
    }

    #[test]
    fn errored_a_configure_follows_the_next_starts_codec() {
        let (mut p, inv) = on_air();
        p.start(&inv); // AV1
        p.audience(h264(), &inv, STOPPED, Instant::now());
        let page = StreamConfig { bitrate_kbps: 7000, ..p.config().clone() };
        assert_eq!(p.configure(page, &inv, STOPPED), Action::Keep);
        assert_eq!(p.config().bitrate_kbps, 10000, "H.264's: what the next Start uses, not the codec that errored");
    }
}
