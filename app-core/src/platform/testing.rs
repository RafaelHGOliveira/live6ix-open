//! The platform the core's tests run on (shared-core spec 4): no process control, a transmitter
//! and a MediaMTX that run nothing, thumbnails that keep the source asked for, a `Ui` that keeps
//! its lines.
use super::{Failed, Job, Media, Platform, Slot, Thumbnails, Transmitter, Ui};
use crate::chime::Tone;
use crate::direct::Endpoint;
use crate::hotkey::{self, Combo};
use crate::on_air::Sound;
use crate::preview::Still;
use crate::protocol::{Codec, Encoder, Inventory, Source, StreamConfig, StreamState};
use crate::replay::LocalTime;
use crate::transmitter::{Publish, Settings, Status};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{mpsc, watch};

pub struct TestPlatform;

impl Platform for TestPlatform {
    type Job = TestJob;
    type Transmitter = TestTransmitter;
    type Thumbnails = TestThumbnails;
    type Media = TestMedia;
    type Hotkey = TestHotkey;
    const OS: &'static str = "test";
    /// Neither app's nor app-core's own.
    const VERSION: &'static str = "7.7.7";
    /// Windows's, so the tests keep the data they had when they ran in `app`.
    const DEFAULT_EXCLUSIONS: &'static [&'static str] = &["Discord.exe", "Spotify.exe"];

    async fn refresh_inventory(previous: &Inventory) -> Inventory {
        LISTED.with(|l| l.borrow().clone()).unwrap_or_else(|| previous.clone())
    }

    fn apply_update(_exe: &Path, _files: &[crate::update::Swap]) -> Failed {
        Failed::Untouched("no updates on the test platform".into())
    }

    fn update_target(exe: &Path) -> PathBuf {
        exe.to_path_buf()
    }

    fn lan_interfaces() -> Option<Vec<String>> {
        None
    }

    fn copy_text(text: &str) -> bool {
        TEST_UI.keep(format!("copy: {text}"));
        true
    }

    fn local_time() -> LocalTime {
        LocalTime { year: 2026, month: 10, day: 31, hour: 12, minute: 0, second: 0 }
    }

    fn play_tone(tone: Tone) {
        TEST_UI.keep(format!("tone: {tone:?}"));
    }

    /// What `TEST_PICKS` holds for `start` (a test's own folder); holding its lock keeps the picker open.
    fn pick_folder(start: &Path) -> Option<PathBuf> {
        TEST_UI.keep(format!("pick: {}", start.display()));
        let answer = TEST_PICKS.lock().unwrap().get(start).cloned()?;
        answer.lock().unwrap().clone()
    }

    fn register_hotkey(combo: Combo, fired: mpsc::UnboundedSender<()>) -> Option<TestHotkey> {
        if Some(combo) == hotkey::parse(TAKEN_HOTKEY) {
            return None;
        }
        HOTKEYS.lock().unwrap().push((combo, fired));
        Some(TestHotkey { combo })
    }

    fn ui() -> &'static dyn Ui {
        &TEST_UI
    }
}

thread_local! {
    /// What `refresh_inventory` lists on this thread (a `tokio::test` runs on its own), e.g. once a
    /// window closed; none lists the same as before.
    pub static LISTED: RefCell<Option<Inventory>> = const { RefCell::new(None) };
}

/// The picker's answer per starting folder; none is a cancel.
pub static TEST_PICKS: LazyLock<Mutex<HashMap<PathBuf, PickAnswer>>> = LazyLock::new(Default::default);
pub type PickAnswer = Arc<Mutex<Option<PathBuf>>>;

/// The combination another app holds, as far as the test platform says.
pub const TAKEN_HOTKEY: &str = "Ctrl+Alt+T";

/// Every combination held now and how to press it, from every test (a test that presses one uses a
/// combination of its own).
pub static HOTKEYS: Mutex<Vec<(Combo, mpsc::UnboundedSender<()>)>> = Mutex::new(Vec::new());

pub struct TestHotkey {
    pub combo: Combo,
}

impl Drop for TestHotkey {
    fn drop(&mut self) {
        let mut held = HOTKEYS.lock().unwrap();
        if let Some(at) = held.iter().position(|(combo, _)| *combo == self.combo) {
            held.remove(at);
        }
    }
}

/// No Job Object to kill the process tree: a real MediaMTX a test starts ends with its `Direct` (`kill_on_drop`).
#[derive(Default)]
pub struct TestJob {
    /// How many transmitters of this job were stopped.
    pub stops: AtomicUsize,
    /// The codec of each transmitter of this job, in the order they started: what went on air.
    pub codecs: Mutex<Vec<Codec>>,
}

impl Job for TestJob {
    fn prepare(command: &mut tokio::process::Command) {
        // The App's Job flag, so a test's MediaMTX or cmd.exe never opens a console window
        // (Windows); its own process group elsewhere.
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        #[cfg(unix)]
        command.process_group(0);
    }

    fn assign(&self, _child: &tokio::process::Child) -> std::io::Result<()> {
        Ok(())
    }

    /// Every pid counts as alive: a test never cleans another process's files.
    fn alive(_pid: u32) -> bool {
        true
    }
}

/// Runs nothing and sends no status: the tests drive the state with `on_status`.
pub struct TestTransmitter {
    /// What `set_audio` answers: true, as Windows's transmitter; a test sets false for one that
    /// can't change the sound on the air.
    pub audio_on_air: AtomicBool,
    /// What `set_bitrate` answers: true, as Windows's transmitter on an encoder that reconfigures;
    /// a test sets false for one that can't.
    pub bitrate_on_air: AtomicBool,
    /// Every `set_bitrate`, in order.
    pub bitrates: Mutex<Vec<u32>>,
    /// What it was started to capture.
    pub source: Source,
    /// The bitrate it was started at (`config.bitrate_kbps`).
    pub bitrate_kbps: u32,
    /// The sound it was started with, then every `set_audio`, in order.
    pub sounds: Mutex<Vec<Sound>>,
    job: Arc<TestJob>,
    /// Started with the Replay buffer's output.
    pub replay: bool,
    /// Where it was started to publish the Stream (`Settings::stream`).
    pub stream: Option<Publish>,
}

impl Transmitter<TestPlatform> for TestTransmitter {
    fn start(settings: Arc<Settings>, job: Arc<TestJob>, config: StreamConfig, sound: Sound, encoder: Encoder, _status: mpsc::UnboundedSender<Status>) -> Self {
        job.codecs.lock().unwrap().push(encoder.codec);
        TestTransmitter { audio_on_air: AtomicBool::new(true), bitrate_on_air: AtomicBool::new(true), bitrates: Mutex::new(Vec::new()), source: config.source, bitrate_kbps: config.bitrate_kbps, sounds: Mutex::new(vec![sound]), job, replay: settings.replay.is_some(), stream: settings.stream }
    }

    fn set_audio(&self, sound: &Sound) -> bool {
        self.sounds.lock().unwrap().push(sound.clone());
        self.audio_on_air.load(Ordering::Relaxed)
    }

    fn set_bitrate(&self, kbps: u32) -> bool {
        self.bitrates.lock().unwrap().push(kbps);
        self.bitrate_on_air.load(Ordering::Relaxed)
    }

    async fn stop(self) {
        self.job.stops.fetch_add(1, Ordering::Relaxed);
    }
}

/// A MediaMTX that runs nothing and never exits by itself: a test calls `on_direct_exit` for one
/// that does. Every start gets a port of its own.
pub struct TestMedia {
    pub rtsp: u16,
    /// The publish token it was started with.
    pub token: String,
}

/// The binary name whose start fails, as a MediaMTX that can't bind does.
pub const FAILING_MEDIAMTX: &str = "failing-mediamtx";

static NEXT_RTSP: AtomicUsize = AtomicUsize::new(40_000);

impl Media<TestPlatform> for TestMedia {
    async fn start(binary: &Path, _dir: &Path, token: &str, _loopback: bool, _job: &TestJob) -> Result<TestMedia, String> {
        if binary.file_name().is_some_and(|n| n == FAILING_MEDIAMTX) {
            return Err("MediaMTX failed: test".into());
        }
        Ok(TestMedia { rtsp: NEXT_RTSP.fetch_add(1, Ordering::Relaxed) as u16, token: token.into() })
    }

    fn rtsp_port(&self) -> u16 {
        self.rtsp
    }

    /// The fake WHEP every test MediaMTX shares (`FAKE_WHEP`).
    fn endpoint(&self) -> Endpoint {
        // The App installs it in main; reqwest's client needs one.
        let _ = rustls::crypto::ring::default_provider().install_default();
        Endpoint::new(0, *FAKE_WHEP, FAKE_WHEP_SECRET)
    }

    async fn exited(&mut self) -> String {
        std::future::pending().await
    }

    async fn stop(self) {}
}

/// The read secret of every test MediaMTX.
pub const FAKE_WHEP_SECRET: &str = "test-secret";

/// One request the fake WHEP got.
#[derive(Debug, Clone, PartialEq)]
pub struct WhepRequest {
    pub method: String,
    pub path: String,
    pub authorization: String,
    pub body: String,
}

/// Every request the fake WHEP got, from every test (each test's Live has a path of its own).
pub static WHEP_REQUESTS: Mutex<Vec<WhepRequest>> = Mutex::new(Vec::new());

/// A MediaMTX's WHEP on loopback, as far as the network listener sees it: a POST to
/// `/<path>/whep` gets 201 with an answer, its `Location` and `ID` (mediamtx-whep-201.json), or 400
/// when the offer says `refuse` (a codec MediaMTX can't send); a DELETE gets 200. Its port.
pub static FAKE_WHEP: LazyLock<u16> = LazyLock::new(|| {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port for the fake WHEP");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (n, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { continue };
            std::thread::spawn(move || answer_whep(stream, n));
        }
    });
    port
});

fn answer_whep(mut stream: std::net::TcpStream, n: usize) {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
    let (mut length, mut authorization) = (0, String::new());
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or_default();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "authorization" => authorization = value.trim().to_string(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let body = String::from_utf8_lossy(&body).into_owned();
    let refuse = body.contains("refuse");
    WHEP_REQUESTS.lock().unwrap().push(WhepRequest { method: method.clone(), path: path.clone(), authorization, body });
    let response = if method == "POST" && !refuse {
        let answer = "v=0\r\no=- answer\r\n";
        format!("HTTP/1.1 201 Created\r\nContent-Type: application/sdp\r\nLocation: {path}/0b1c2d3e-0000-4000-8000-{n:012}\r\nID: session-{n}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len())
    } else if method == "POST" {
        "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    } else {
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    };
    let _ = stream.write_all(response.as_bytes());
}

/// Keeps the source it was asked for and captures nothing; a test puts stills in `slot` itself.
pub struct TestThumbnails {
    pub slot: watch::Sender<Option<Still>>,
    source: Option<Source>,
}

impl Thumbnails<TestPlatform> for TestThumbnails {
    fn new(_ffmpeg: PathBuf, _job: Arc<TestJob>) -> (Self, Slot) {
        let (slot, latest) = watch::channel(None);
        (TestThumbnails { slot, source: None }, latest)
    }

    fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    async fn want(&mut self, wanted: Option<Source>) {
        self.source = wanted;
    }
}

/// Every line the core showed, from every test (they run in parallel: look for a line, never count).
pub struct TestUi {
    pub lines: Mutex<Vec<String>>,
}

pub static TEST_UI: TestUi = TestUi { lines: Mutex::new(Vec::new()) };

impl TestUi {
    fn keep(&self, line: String) {
        self.lines.lock().unwrap().push(line);
    }
}

impl Ui for TestUi {
    fn step(&self, text: &str) {
        self.keep(format!("step: {text}"));
    }

    fn ok(&self, text: &str) {
        self.keep(format!("ok: {text}"));
    }

    fn warn(&self, text: &str) {
        self.keep(format!("warn: {text}"));
    }

    fn prompt(&self, label: &str) {
        self.keep(format!("prompt: {label}"));
    }

    fn download(&self, version: &str, percent: u8) {
        self.keep(format!("download: {version} {percent}%"));
    }

    fn ask_update(&self, current: &str, available: &str) -> bool {
        self.keep(format!("ask_update: {current} {available}"));
        false
    }

    fn status(&self, state: StreamState, streamed: bool, codec: Option<Codec>, config: &StreamConfig, message: Option<&str>) {
        let line = crate::ui_text::status_text(state, streamed, codec, config, message);
        self.keep(format!("status: {line}"));
    }
}
