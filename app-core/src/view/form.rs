//! The host form (spec 2026-10-10-app-host-window 5.3; page.js `populate`, `readForm`, `changed`):
//! its options, what is enabled, and each accepted change as the config for the session.
use crate::advice::{allowed_codecs, codec_label};
use crate::bitrate::{self, codec_name, inventory_codecs};
use crate::control::Command;
use crate::form::{self as rules, ExclusionRow, NO_DIRECT};
use crate::protocol::{Advice, Codec, CodecChoice, Inventory, Source, StreamConfig, Transport};

pub const BITRATE_HELP: &str = "Set automatically by codec, resolution and FPS. 1 to 16.";
pub const BITRATE_KEPT: &str = "Only 1 to 16 Mbit/s: kept the previous value.";
/// Under the app list when this Windows can't capture sound per app; the Slint side takes it through a property.
pub const NO_EXCLUSION: &str = "This Windows does not allow separating sound by app: the entire PC sound will go out.";
/// The Resolution, FPS and Transport options, in the order of their lists (`resolutions`, `fps_options`, `transports`).
pub const RESOLUTIONS: [u32; 3] = [1440, 1080, 720];
pub const FPS: [u32; 4] = [120, 90, 60, 30];
pub const TRANSPORTS: [Transport; 2] = [Transport::Server, Transport::Direct];

/// The Resolution list's texts, one per `RESOLUTIONS` entry.
pub fn resolutions() -> Vec<String> {
    RESOLUTIONS.iter().map(|r| format!("{r}p")).collect()
}

/// The FPS list's texts, one per `FPS` entry: above 60 is experimental.
pub fn fps_options() -> Vec<String> {
    FPS.iter().map(|f| if *f > 60 { format!("{f} (experimental)") } else { f.to_string() }).collect()
}

/// The "Stream via" list's texts, one per `TRANSPORTS` entry (Direct ships as "P2P").
pub fn transports() -> Vec<String> {
    TRANSPORTS.iter().map(|t| if *t == Transport::Direct { "P2P" } else { "Server" }.to_string()).collect()
}

fn choice(codec: Codec) -> CodecChoice {
    match codec {
        Codec::Av1 => CodecChoice::Av1,
        Codec::H265 => CodecChoice::H265,
        Codec::H264 => CodecChoice::H264,
    }
}

/// An app row's grey text: its exe, or that a saved one isn't running.
pub fn app_detail(row: &ExclusionRow) -> String {
    if row.running { row.exe.clone() } else { format!("{}, not running", row.exe) }
}

#[derive(Debug, Default)]
pub struct Form {
    inventory: Option<Inventory>,
    /// What the form shows: the session's last config, or the host's change on its way to it.
    config: Option<StreamConfig>,
    advice: Option<Advice>,
    /// The last typed bitrate was refused (outside 1–16 Mbit/s, or no number): the help line warns.
    pub bitrate_kept: bool,
    /// What the Source and Codec lists showed when they took focus. They aren't redrawn under focus
    /// (spec 5.3), so a pick reads its index here, never in a list a refresh reordered since.
    held_sources: Option<Vec<Option<Source>>>,
    held_codecs: Option<Vec<CodecChoice>>,
}

impl Form {
    pub fn set_inventory(&mut self, inventory: Inventory) {
        self.inventory = Some(inventory);
        self.fall_back_to_auto();
    }

    pub fn set_advice(&mut self, advice: Advice) {
        self.advice = Some(advice);
    }

    /// The session's config, unless the form shows it already (page.js `sameConfig`).
    pub fn state_config(&mut self, config: &StreamConfig) {
        if self.config.as_ref() != Some(config) {
            self.config = Some(config.clone());
            self.fall_back_to_auto();
        }
    }

    pub fn config(&self) -> Option<&StreamConfig> {
        self.config.as_ref()
    }

    pub fn advice(&self) -> Option<&Advice> {
        self.advice.as_ref()
    }

    /// The lists and a config: the form can be used.
    pub fn ready(&self) -> bool {
        self.inventory.is_some() && self.config.is_some()
    }

    fn approved(&self) -> Vec<Codec> {
        self.inventory.as_ref().map(inventory_codecs).unwrap_or_default()
    }

    /// What auto picks from: the approved codecs no viewer is missing (spec 2026-10-08-auto-codec-by-audience 5).
    fn allowed(&self) -> Vec<Codec> {
        allowed_codecs(&self.approved(), self.advice.as_ref())
    }

    /// What Auto resolves to with this audience.
    pub fn auto(&self) -> Codec {
        bitrate::effective(CodecChoice::Auto, &self.allowed())
    }

    /// The form's codec as it would go on air: the advice's "current" codec before Start.
    pub fn effective_codec(&self) -> Option<Codec> {
        self.config.as_ref().map(|c| bitrate::effective(c.codec, &self.allowed()))
    }

    /// What Auto resolves to while the form says Auto; None with a codec chosen by hand.
    pub fn auto_codec(&self) -> Option<Codec> {
        self.config.as_ref().filter(|c| c.codec == CodecChoice::Auto).map(|_| self.auto())
    }

    /// A codec that left the inventory falls back to Auto, its bitrate to the table (page.js `populate`).
    fn fall_back_to_auto(&mut self) {
        if self.inventory.is_none() {
            return;
        }
        let (approved, auto) = (self.approved(), self.auto());
        if let Some(c) = &mut self.config
            && c.codec.fixed().is_some_and(|f| !approved.contains(&f))
        {
            c.codec = CodecChoice::Auto;
            c.bitrate_kbps = bitrate::table(c.resolution, c.fps, auto).unwrap_or(c.bitrate_kbps);
            c.bitrate_from_table = true;
        }
    }

    /// The Source list: a vanished source first (it picks nothing), then monitors, games and windows.
    fn source_entries(&self) -> Vec<(String, Option<Source>)> {
        let (Some(inventory), Some(config)) = (&self.inventory, &self.config) else { return Vec::new() };
        let mut entries = Vec::new();
        if !rules::source_available(&config.source, inventory) {
            let text = match config.source {
                Source::Window { .. } => "Window closed: pick a source",
                Source::Monitor { .. } => "Screen not found: pick a source",
                Source::Game { .. } => "Game not open: pick a source",
            };
            entries.push((text.to_string(), None));
        }
        entries.extend(inventory.monitors.iter().map(|m| (format!("Monitor {}: {} ({}×{})", m.index + 1, m.name, m.width, m.height), Some(Source::Monitor { index: m.index }))));
        entries.extend(inventory.games.iter().map(|g| (format!("{} (game)", g.name), Some(Source::Game { id: g.id.clone() }))));
        entries.extend(inventory.windows.iter().map(|w| (format!("{} — {}", w.exe, w.title), Some(Source::Window { id: w.id.clone() }))));
        entries
    }

    pub fn sources(&self) -> Vec<String> {
        self.source_entries().into_iter().map(|(text, _)| text).collect()
    }

    pub fn source_index(&self) -> usize {
        let Some(config) = &self.config else { return 0 };
        self.source_entries().iter().position(|(_, s)| s.as_ref() == Some(&config.source)).unwrap_or(0)
    }

    fn codec_choices(&self) -> Vec<CodecChoice> {
        std::iter::once(CodecChoice::Auto).chain(self.approved().into_iter().map(choice)).collect()
    }

    /// Auto and the approved codecs, each with how many viewers can't decode it.
    pub fn codecs(&self) -> Vec<String> {
        let advice = self.advice.as_ref();
        self.codec_choices()
            .into_iter()
            .map(|c| match c.fixed() {
                None => codec_label("Auto", advice, self.auto()),
                Some(codec) => codec_label(codec_name(codec), advice, codec),
            })
            .collect()
    }

    pub fn codec_index(&self) -> usize {
        self.config.as_ref().and_then(|c| self.codec_choices().iter().position(|x| *x == c.codec)).unwrap_or(0)
    }

    pub fn resolution_index(&self) -> usize {
        self.config.as_ref().and_then(|c| RESOLUTIONS.iter().position(|r| *r == c.resolution)).unwrap_or(1)
    }

    pub fn fps_index(&self) -> usize {
        self.config.as_ref().and_then(|c| FPS.iter().position(|f| *f == c.fps)).unwrap_or(2)
    }

    pub fn transport_index(&self) -> usize {
        usize::from(self.config.as_ref().is_some_and(|c| c.transport == Transport::Direct))
    }

    pub fn bitrate_text(&self) -> String {
        self.config.as_ref().map(|c| rules::bitrate_field(c.bitrate_kbps)).unwrap_or_default()
    }

    pub fn bitrate_help(&self) -> &'static str {
        if self.bitrate_kept { BITRATE_KEPT } else { BITRATE_HELP }
    }

    pub fn transport_enabled(&self) -> bool {
        self.inventory.as_ref().is_some_and(|i| i.direct == Some(true))
    }

    /// Why Direct is off, or what it costs while chosen (spec 2026-10-08-direct-mode 3.3).
    pub fn transport_help(&self) -> String {
        if !self.transport_enabled() {
            return NO_DIRECT.into();
        }
        match &self.config {
            Some(c) if c.transport == Transport::Direct => rules::direct_note(c.bitrate_kbps),
            _ => String::new(),
        }
    }

    pub fn microphone(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.microphone)
    }

    pub fn microphone_enabled(&self) -> bool {
        self.inventory.as_ref().is_some_and(|i| i.microphone)
    }

    /// The app list shows only with per-app capture; otherwise the no-exclusion note does.
    pub fn apps_shown(&self) -> bool {
        self.inventory.as_ref().is_some_and(|i| i.process_loopback)
    }

    pub fn apps(&self) -> Vec<ExclusionRow> {
        match (&self.inventory, &self.config) {
            (Some(i), Some(c)) if i.process_loopback => rules::exclusion_rows(&i.apps, &c.exclusions),
            _ => Vec::new(),
        }
    }

    /// Why Start can't be pressed (`start_blocker`).
    pub fn blocker(&self) -> Option<&'static str> {
        rules::start_blocker(self.config.as_ref(), self.inventory.as_ref())
    }

    /// The line under Source: the blocker, once the lists are in (before that the state line explains).
    pub fn source_help(&self) -> Option<&'static str> {
        self.inventory.as_ref().and(self.blocker())
    }

    /// Source took focus (true) or gave it up: keeps the rows it shows now, which the window drew
    /// last, until the blur.
    pub fn hold_sources(&mut self, on: bool) {
        if !on {
            self.held_sources = None;
        } else if self.held_sources.is_none() {
            self.held_sources = Some(self.source_entries().into_iter().map(|(_, s)| s).collect());
        }
    }

    /// The same for Codec.
    pub fn hold_codecs(&mut self, on: bool) {
        if !on {
            self.held_codecs = None;
        } else if self.held_codecs.is_none() {
            self.held_codecs = Some(self.codec_choices());
        }
    }

    /// The page's `changed()`: `after` is the form with one field changed, `typed` when it is the
    /// bitrate the host typed. None: refused (the help line says why), or nothing to change: Slint's
    /// ComboBox fires `selected` for the item already chosen, where the page's `change` fires only
    /// on a real change.
    fn changed(&mut self, mut after: StreamConfig, typed: bool) -> Option<Command> {
        let before = self.config.clone()?;
        if after == before {
            return None;
        }
        let allowed = self.allowed();
        if !typed {
            after.bitrate_kbps = bitrate::next_bitrate(&before, &after, before.bitrate_kbps, &allowed);
        }
        after.bitrate_from_table = bitrate::next_from_table(&before, &after, typed, &allowed);
        if !bitrate::validate(after.bitrate_kbps) {
            self.bitrate_kept = true;
            return None;
        }
        self.bitrate_kept = false;
        self.config = Some(after.clone());
        Some(Command::Configure(after))
    }

    /// The row the host saw: the held list while Source has focus (a vanished source's marker picks nothing).
    pub fn pick_source(&mut self, index: usize) -> Option<Command> {
        let source = match &self.held_sources {
            Some(rows) => rows.get(index)?.clone()?,
            None => self.source_entries().into_iter().nth(index)?.1?,
        };
        let c = self.config.clone()?;
        self.changed(StreamConfig { source, ..c }, false)
    }

    pub fn pick_codec(&mut self, index: usize) -> Option<Command> {
        let codec = match &self.held_codecs {
            Some(rows) => *rows.get(index)?,
            None => *self.codec_choices().get(index)?,
        };
        let c = self.config.clone()?;
        self.changed(StreamConfig { codec, ..c }, false)
    }

    pub fn pick_resolution(&mut self, index: usize) -> Option<Command> {
        let resolution = *RESOLUTIONS.get(index)?;
        let c = self.config.clone()?;
        self.changed(StreamConfig { resolution, ..c }, false)
    }

    pub fn pick_fps(&mut self, index: usize) -> Option<Command> {
        let fps = *FPS.get(index)?;
        let c = self.config.clone()?;
        self.changed(StreamConfig { fps, ..c }, false)
    }

    pub fn pick_transport(&mut self, index: usize) -> Option<Command> {
        if !self.transport_enabled() {
            return None;
        }
        let transport = *TRANSPORTS.get(index)?;
        let c = self.config.clone()?;
        self.changed(StreamConfig { transport, ..c }, false)
    }

    /// The Bitrate field, left or Enter pressed: the value shown again sends nothing.
    pub fn typed_bitrate(&mut self, text: &str) -> Option<Command> {
        let c = self.config.clone()?;
        if text.trim() == rules::bitrate_field(c.bitrate_kbps) {
            return None;
        }
        let Some(bitrate_kbps) = rules::parse_bitrate(text) else {
            self.bitrate_kept = true;
            return None;
        };
        self.changed(StreamConfig { bitrate_kbps, ..c }, true)
    }

    pub fn set_microphone(&mut self, microphone: bool) -> Option<Command> {
        let c = self.config.clone()?;
        self.changed(StreamConfig { microphone, ..c }, false)
    }

    /// One app's box: the exclusions become the checked rows, in the list's order (page.js `readForm`).
    pub fn toggle_app(&mut self, index: usize) -> Option<Command> {
        let mut rows = self.apps();
        let row = rows.get_mut(index)?;
        row.checked = !row.checked;
        let exclusions = rules::capped(rows.into_iter().filter(|r| r.checked).map(|r| r.exe).collect());
        let c = self.config.clone()?;
        self.changed(StreamConfig { exclusions, ..c }, false)
    }

    /// Start: the form's config first (the page sent `configure` then `start`), unless something blocks it.
    pub fn start(&self) -> Vec<Command> {
        match (&self.config, self.blocker()) {
            (Some(c), None) => vec![Command::Configure(c.clone()), Command::Start],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::form::direct_note;
    use crate::view::fixture;
    use crate::protocol::{Advanced, HostCount, State, Window};

    /// The fixtures' lists and the state's config: monitor 0, Auto, 1440p60 at 10 Mbit/s from the
    /// table, microphone on, Spotify and Discord excluded, Direct.
    fn form() -> Form {
        let mut f = Form::default();
        f.set_inventory(fixture("inventory"));
        f.state_config(&fixture::<State>("state").config);
        f
    }

    fn sent(command: Option<Command>) -> StreamConfig {
        match command {
            Some(Command::Configure(c)) => c,
            other => panic!("expected a Configure, got {other:?}"),
        }
    }

    #[test]
    fn the_options_come_from_the_inventory_and_the_config() {
        let f = form();
        assert_eq!(f.sources(), ["Monitor 1: DELL S2721DGF (2560×1440)", "League of Legends (game)", "notepad.exe — Untitled - Notepad"]);
        assert_eq!(f.codecs(), ["Auto", "AV1", "H.265", "H.264"]);
        assert_eq!((f.source_index(), f.codec_index(), f.resolution_index(), f.fps_index(), f.transport_index()), (0, 0, 0, 2, 1));
        assert_eq!((f.bitrate_text().as_str(), f.bitrate_help()), ("10", BITRATE_HELP));
        assert!(f.transport_enabled() && f.microphone() && f.microphone_enabled() && f.apps_shown());
        assert_eq!(f.transport_help(), direct_note(10_000), "Direct chosen: what it costs");
        let rows: Vec<(String, String, bool)> = f.apps().iter().map(|r| (r.name.clone(), app_detail(r), r.checked)).collect();
        assert_eq!(rows, [("Spotify".to_string(), "Spotify.exe".to_string(), true), ("Discord".to_string(), "Discord.exe".to_string(), true)]);
        assert_eq!((f.blocker(), f.source_help()), (None, None));
    }

    #[test]
    fn codec_options_say_how_many_cant_watch() {
        let mut f = form();
        f.set_advice(fixture::<HostCount>("count-host").advice);
        assert_eq!(f.codecs(), ["Auto", "AV1 (1 can't watch)", "H.265 (2 can't watch)", "H.264"]);
        assert_eq!(f.auto(), Codec::H264, "Auto skips what Dalua can't decode");
    }

    #[test]
    fn a_vanished_source_is_marked_cant_be_picked_and_blocks_start() {
        let mut f = form();
        let mut config = f.config().unwrap().clone();
        config.source = Source::Window { id: "0xDEAD".into() };
        f.state_config(&config);
        assert_eq!(f.sources()[0], "Window closed: pick a source");
        assert_eq!(f.source_index(), 0);
        assert_eq!(f.pick_source(0), None, "the marker picks nothing");
        assert_eq!(f.source_help(), Some("The selected window is no longer open. Pick a screen or window."));
        assert!(f.start().is_empty());
        config.source = Source::Monitor { index: 5 };
        f.state_config(&config);
        assert_eq!(f.sources()[0], "Screen not found: pick a source");
        assert_eq!(sent(f.pick_source(1)).source, Source::Monitor { index: 0 });
    }

    #[test]
    fn before_the_lists_start_waits_and_nothing_shows_under_source() {
        let mut f = Form::default();
        f.state_config(&fixture::<State>("state").config);
        assert_eq!(f.blocker(), Some("Waiting for the app's lists."));
        assert_eq!(f.source_help(), None, "the state line already explains");
        assert!(!f.ready() && f.start().is_empty() && f.sources().is_empty());
        assert_eq!(f.transport_help(), NO_DIRECT);
    }

    #[test]
    fn codec_resolution_and_fps_refill_the_bitrate_and_a_typed_one_sticks_otherwise() {
        let mut f = form();
        let typed = sent(f.typed_bitrate("4.5"));
        assert_eq!((typed.bitrate_kbps, typed.bitrate_from_table), (4500, false));
        let mic = sent(f.set_microphone(false));
        assert_eq!((mic.bitrate_kbps, mic.bitrate_from_table, mic.microphone), (4500, false, false), "a typed bitrate stays through other changes");
        let smaller = sent(f.pick_resolution(1));
        assert_eq!((smaller.resolution, smaller.bitrate_kbps, smaller.bitrate_from_table), (1080, bitrate::table(1080, 60, Codec::Av1).unwrap(), true), "a resolution change refills from the table");
        let fps = sent(f.pick_fps(3));
        assert_eq!((fps.fps, fps.bitrate_kbps), (30, bitrate::table(1080, 30, Codec::Av1).unwrap()));
        let h264 = sent(f.pick_codec(3));
        assert_eq!((h264.codec, h264.bitrate_kbps), (CodecChoice::H264, bitrate::table(1080, 30, Codec::H264).unwrap()));
        assert_eq!(f.bitrate_text(), rules::bitrate_field(h264.bitrate_kbps), "the field shows what was sent");
    }

    #[test]
    fn outside_1_to_16_or_no_number_keeps_the_previous_value() {
        let mut f = form();
        assert_eq!(f.typed_bitrate("20"), None);
        assert_eq!((f.bitrate_help(), f.bitrate_text().as_str()), (BITRATE_KEPT, "10"));
        assert_eq!(f.typed_bitrate("8,5"), None, "a decimal comma isn't a number here, as on the page");
        assert_eq!(f.typed_bitrate("abc"), None);
        assert_eq!(f.config().unwrap().bitrate_kbps, 10_000);
        assert_eq!(sent(f.typed_bitrate("8.5")).bitrate_kbps, 8500);
        assert_eq!(f.bitrate_help(), BITRATE_HELP, "an accepted change clears the warning");
        assert_eq!(f.typed_bitrate(" 8.5 "), None, "the value already shown: nothing to send");
    }

    #[test]
    fn a_codec_that_leaves_the_inventory_falls_back_to_auto() {
        let mut f = Form::default();
        let mut config = fixture::<State>("state").config;
        config.codec = CodecChoice::H265;
        config.bitrate_kbps = 9000;
        config.bitrate_from_table = false;
        f.state_config(&config);
        let mut inventory: Inventory = fixture("inventory");
        inventory.encoders.retain(|e| e.codec != Codec::H265);
        f.set_inventory(inventory);
        let c = f.config().unwrap();
        assert_eq!((c.codec, c.bitrate_kbps, c.bitrate_from_table), (CodecChoice::Auto, bitrate::table(1440, 60, Codec::Av1).unwrap(), true));
        assert_eq!(f.codecs(), ["Auto", "AV1", "H.264"]);
    }

    #[test]
    fn transport_microphone_and_apps_follow_the_inventory() {
        let mut f = form();
        let mut inventory: Inventory = fixture("inventory");
        inventory.direct = None;
        inventory.microphone = false;
        inventory.process_loopback = false;
        f.set_inventory(inventory);
        assert!(!f.transport_enabled() && !f.microphone_enabled() && !f.apps_shown());
        assert_eq!(f.transport_help(), NO_DIRECT);
        assert_eq!(f.pick_transport(0), None, "a disabled select changes nothing");
        assert!(f.apps().is_empty());
    }

    #[test]
    fn an_app_toggles_alone_and_a_saved_one_not_running_stays() {
        let mut f = form();
        let mut config = f.config().unwrap().clone();
        config.exclusions = vec!["Spotify.exe".into(), "Game.exe".into()];
        f.state_config(&config);
        assert_eq!(f.apps().iter().map(app_detail).collect::<Vec<_>>(), ["Spotify.exe", "Discord.exe", "Game.exe, not running"]);
        assert_eq!(sent(f.toggle_app(1)).exclusions, ["Spotify.exe", "Discord.exe", "Game.exe"]);
        assert_eq!(sent(f.toggle_app(0)).exclusions, ["Discord.exe", "Game.exe"]);
        assert_eq!(f.toggle_app(9), None);
    }

    #[test]
    fn start_sends_the_form_then_start() {
        let f = form();
        assert_eq!(f.start(), vec![Command::Configure(f.config().unwrap().clone()), Command::Start]);
    }

    #[test]
    fn a_bitrate_typed_and_not_yet_confirmed_goes_out_with_start_once_applied() {
        let mut f = form();
        // The window applies the field's text before it sends Start (Start never blurs the field).
        let _ = f.typed_bitrate("7.5");
        let start = f.start();
        assert_eq!(start.len(), 2);
        assert!(matches!(&start[0], Command::Configure(c) if c.bitrate_kbps == 7500), "Start carries the typed value: {start:?}");
        assert_eq!(start[1], Command::Start);
        let mut f = form();
        assert_eq!(f.typed_bitrate("20"), None);
        assert!(matches!(&f.start()[0], Command::Configure(c) if c.bitrate_kbps == 10_000), "a refused text leaves the previous value");
    }

    #[test]
    fn choosing_what_is_already_chosen_sends_nothing() {
        let mut f = form();
        assert_eq!((f.pick_source(0), f.pick_codec(0), f.pick_resolution(0), f.pick_fps(2), f.pick_transport(1)), (None, None, None, None, None));
        f.bitrate_kept = true;
        assert_eq!(f.pick_fps(2), None);
        assert!(f.bitrate_kept, "an unchanged pick leaves the help line as it was");
        assert!(f.pick_fps(3).is_some(), "a real change still goes out");
    }

    #[test]
    fn a_check_past_the_exclusion_limit_changes_nothing() {
        let mut f = form();
        // Running apps come first in the list, so only a row after 200 checked ones is past the limit.
        let mut inventory: Inventory = fixture("inventory");
        inventory.apps = (0..=rules::MAX_EXCLUSIONS).map(|i| crate::protocol::App { exe: format!("App{i}.exe"), name: format!("App{i}") }).collect();
        let mut config = f.config().unwrap().clone();
        config.exclusions = (0..rules::MAX_EXCLUSIONS).map(|i| format!("App{i}.exe")).collect();
        f.set_inventory(inventory);
        f.state_config(&config);
        let last = rules::MAX_EXCLUSIONS;
        assert!(f.apps()[..last].iter().all(|r| r.checked) && !f.apps()[last].checked);
        assert_eq!(f.toggle_app(last), None, "the 201st exclusion is refused: nothing is sent");
        assert!(!f.apps()[last].checked, "the row stays unchecked, so the window's box and strike-through stay off");
        assert_eq!(f.config().unwrap().exclusions, config.exclusions);
    }

    #[test]
    fn a_pick_reads_the_row_the_host_saw_while_a_refresh_reorders_the_list() {
        let mut f = form();
        let mut two: Inventory = fixture("inventory");
        two.windows.push(Window { id: "0x000B0001".into(), title: "Game".into(), exe: "game.exe".into() });
        f.set_inventory(two.clone());
        f.hold_sources(true);
        two.windows.reverse(); // the click on the app's own window changed the z-order
        f.set_inventory(two);
        assert_eq!(sent(f.pick_source(2)).source, Source::Window { id: "0x000A12F4".into() }, "the first window shown was Notepad");
        f.hold_sources(false);
        assert_eq!(sent(f.pick_source(2)).source, Source::Window { id: "0x000B0001".into() }, "after the blur: the list as redrawn");
    }

    #[test]
    fn a_codec_pick_reads_the_row_the_host_saw() {
        let mut f = form();
        f.hold_codecs(true);
        let mut fewer: Inventory = fixture("inventory");
        fewer.encoders.retain(|e| e.codec != Codec::H265);
        f.set_inventory(fewer);
        assert_eq!(sent(f.pick_codec(3)).codec, CodecChoice::H264, "the fourth row shown was H.264");
        f.hold_codecs(false);
        assert_eq!(f.pick_codec(3), None, "redrawn: Auto, AV1, H.264");
    }

    #[test]
    fn a_pick_keeps_the_advanced_settings_the_window_does_not_edit() {
        let mut f = form();
        let advanced = Advanced { preset: "p6".into(), tune: "ull".into(), spatial_aq: true, multipass: "qres".into(), keyframe_sec: 4 };
        let mut config = f.config().unwrap().clone();
        config.advanced = Some(advanced.clone());
        f.state_config(&config);
        assert_eq!(sent(f.pick_resolution(1)).advanced, Some(advanced.clone()));
        assert_eq!(sent(f.pick_codec(3)).advanced, Some(advanced.clone()));
        assert_eq!(sent(f.typed_bitrate("7")).advanced, Some(advanced.clone()));
        assert_eq!(sent(f.set_microphone(false)).advanced, Some(advanced.clone()));
        assert_eq!(sent(f.toggle_app(0)).advanced, Some(advanced.clone()));
        assert_eq!(f.start(), vec![Command::Configure(f.config().unwrap().clone()), Command::Start]);
        assert_eq!(f.config().unwrap().advanced, Some(advanced));
    }

    #[test]
    fn the_texts_are_the_pages() {
        let html = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/index.html")).unwrap();
        let model = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/host-model.js")).unwrap();
        assert!(html.contains(BITRATE_HELP), "BITRATE_HELP differs from index.html");
        assert!(html.contains(NO_EXCLUSION), "NO_EXCLUSION differs from index.html");
        assert!(model.contains(BITRATE_KEPT), "BITRATE_KEPT differs from host-model.js");
        for label in resolutions().into_iter().chain(fps_options()).chain(transports()) {
            assert!(html.contains(&format!(">{label}</option>")), "{label} is not an option of index.html");
        }
        assert_eq!(resolutions().len() + fps_options().len() + transports().len(), RESOLUTIONS.len() + FPS.len() + TRANSPORTS.len());
    }
}
