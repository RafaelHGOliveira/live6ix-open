//! WASAPI capture (spec 3.1, from R1): device loopback, process loopback (exclude/include) and
//! the microphone, each on its own thread, mixed by the clock in `mixer`.
use super::mixer::{self, Clock, Mixer, Packet, SharedQueue};
use super::timeline::{self, Kind, T0};
use super::plan::{Mode, Plan, plan};
use super::tree::Proc;
use screen_share_core::on_air::{Heard, Sound};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, RefreshKind, System};
use wasapi::{AudioClient, AudioClientProperties, Device, DeviceEnumerator, DeviceState, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

type AnyError = Box<dyn std::error::Error>;

fn format() -> WaveFormat {
    WaveFormat::new(32, 32, &SampleType::Float, mixer::RATE, mixer::CHANNELS, None)
}

pub fn processes() -> HashMap<u32, Proc> {
    // Name and parent come with the base snapshot; everything() would also read every process's
    // command line, environment and cwd.
    let system = System::new_with_specifics(RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing()));
    system
        .processes()
        .iter()
        .map(|(pid, p)| {
            let pid = pid.as_u32();
            (pid, Proc { pid, parent: p.parent().map(|x| x.as_u32()), exe: p.name().to_string_lossy().into_owned() })
        })
        .collect()
}

/// PIDs with an audio session on one output device.
fn session_pids(device: &Device) -> Result<Vec<u32>, AnyError> {
    let sessions = device.get_iaudiosessionmanager()?.get_audiosessionenumerator()?;
    let mut pids = Vec::new();
    for i in 0..sessions.get_count()? {
        let pid = sessions.get_session(i)?.get_process_id()?;
        if pid != 0 {
            pids.push(pid);
        }
    }
    Ok(pids)
}

/// PIDs with an audio session on the default output device, or why they could not be listed.
fn list_pids_with_audio() -> Result<Vec<u32>, AnyError> {
    initialize_mta().ok()?;
    session_pids(&DeviceEnumerator::new()?.get_default_device(&Direction::Render)?)
}

/// PIDs with an audio session on any active output device, or why the devices could not be listed.
fn list_pids_on_every_device() -> Result<Vec<u32>, AnyError> {
    initialize_mta().ok()?;
    let devices = DeviceEnumerator::new()?.get_device_collection(&Direction::Render)?;
    let count = devices.get_nbr_devices()?;
    Ok(on_any_device((0..count).map(|i| session_pids(&devices.get_device_at_index(i)?))))
}

/// The PIDs of every device that could be read; one that fails (unplugged mid-listing) is skipped.
fn on_any_device(listed: impl IntoIterator<Item = Result<Vec<u32>, AnyError>>) -> Vec<u32> {
    listed.into_iter().filter_map(Result::ok).flatten().collect()
}

/// PIDs with an audio session on any active output device (none when they cannot be listed): the
/// page's list. Discord plays on the default communication device and keeps the one it opened until
/// it restarts, so the default device alone missed it (2026-10-21). The planner keeps the default
/// device (`list_pids_with_audio`): Device mode captures that device's loopback.
pub fn pids_with_audio() -> Vec<u32> {
    list_pids_on_every_device().unwrap_or_default()
}

/// The planner's list: when the enumeration fails (a device going away) the last list that worked
/// stands, so the plan does not turn into "only apps playing sound, none yet" and drop every
/// capture for a re-plan. (No log: the captures already say when the device changed.)
fn listed_or_last(listed: Result<Vec<u32>, AnyError>, last: &mut Vec<u32>) -> Vec<u32> {
    if let Ok(pids) = listed {
        *last = pids;
    }
    last.clone()
}

/// The probes' thread: a panic there is caught (the check answers false), so the window's panic
/// hook must not take it for a crash.
pub const PROBE_THREAD: &str = "audio-probe";
/// The captures' threads: `keep_capturing` catches a panic there and reopens.
pub const CAPTURE_THREAD: &str = "audio-capture";

fn probe(check: impl FnOnce() -> bool + Send + 'static) -> bool {
    std::thread::Builder::new().name(PROBE_THREAD.into()).spawn(check).is_ok_and(|h| h.join().unwrap_or(false))
}

/// Process loopback works on Windows 11 and updated Windows 10 2004+; elsewhere the page hides
/// the exclusion list (spec 5).
pub fn process_loopback_available() -> bool {
    probe(|| {
        if initialize_mta().ok().is_err() {
            return false;
        }
        AudioClient::new_application_loopback_client(std::process::id(), true)
            .and_then(|mut c| c.initialize_client(&format(), &Direction::Capture, &StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }))
            .is_ok()
    })
}

pub fn microphone_available() -> bool {
    probe(|| {
        initialize_mta().ok().is_ok() && DeviceEnumerator::new().and_then(|e| e.get_default_device(&Direction::Capture)).is_ok()
    })
}

/// The active capture devices as (id, name); None when the collection can't be read, so the
/// inventory doesn't show a plugged-in device as gone (spec 2026-10-13-microphone-choice 3). The
/// names stay in memory: never logged.
pub fn microphones() -> Option<Vec<(String, String)>> {
    let list = || -> Result<Vec<(String, String)>, AnyError> {
        initialize_mta().ok()?;
        let collection = DeviceEnumerator::new()?.get_device_collection(&Direction::Capture)?;
        let mut out = Vec::new();
        for device in &collection {
            // One unreadable device doesn't hide the others: no id, skipped; no name, listed unnamed.
            let Ok(device) = device else { continue };
            let Ok(id) = device.get_id() else { continue };
            out.push((id, device.get_friendlyname().unwrap_or_default()));
        }
        Ok(out)
    };
    std::thread::Builder::new().name(PROBE_THREAD.into()).spawn(move || list().ok()).ok().and_then(|h| h.join().ok()).flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Target {
    Device,
    Microphone,
    Process { pid: u32, include_tree: bool },
}

/// The endpoint a device capture follows (process loopback follows the app, not a device).
fn endpoint(target: Target) -> Option<Direction> {
    match target {
        Target::Device => Some(Direction::Render),
        Target::Microphone => Some(Direction::Capture),
        Target::Process { .. } => None,
    }
}

fn kind(target: Target) -> Kind {
    match target {
        Target::Device => Kind::Device,
        Target::Microphone => Kind::Microphone,
        Target::Process { .. } => Kind::Process,
    }
}

/// The process loopback's stamps follow its own sample count (R13): its place comes from arrivals.
fn clock(target: Target) -> Clock {
    match target {
        Target::Process { .. } => Clock::Arrivals,
        _ => Clock::Stamps,
    }
}

fn default_id(direction: &Direction) -> Option<String> {
    DeviceEnumerator::new().and_then(|e| e.get_default_device(direction)).and_then(|d| d.get_id()).ok()
}

/// The warning while the chosen microphone is missing (issue #29, ruling 2026-10-31).
pub use screen_share_core::ui_text::MIC_MISSING;

/// The microphone's check found another device wanted (a new pick, the chosen one back, a new
/// default on Windows default): `spawn_capture` reopens at once, without the pause after a failure.
const SWITCH: &str = "the microphone changed";

/// What the microphone opens: the chosen device while it is active; the default on Windows default;
/// nothing for a chosen one that isn't active, which never gives way to another microphone (ruling
/// 2026-10-31). The second value says a chosen one is missing (the warning).
fn pick(chosen: Option<&str>, chosen_active: bool, default: Option<String>) -> (Option<String>, bool) {
    match chosen {
        Some(id) if chosen_active => (Some(id.to_string()), false),
        Some(_) => (None, true),
        None => (default, false),
    }
}

fn active(id: &str) -> bool {
    DeviceEnumerator::new().and_then(|e| e.get_device(id)).and_then(|d| d.get_state()).is_ok_and(|s| matches!(s, DeviceState::Active))
}

/// The chosen microphone: the planner sets it, the microphone's capture follows it.
#[derive(Default)]
struct Mic {
    device: std::sync::Mutex<Option<String>>,
    missing: AtomicBool,
}

impl Mic {
    /// The device the microphone should be on now; remembers whether the chosen one is missing.
    fn wanted(&self) -> Option<String> {
        let chosen = self.device.lock().unwrap().clone();
        let (id, missing) = pick(chosen.as_deref(), chosen.as_deref().is_some_and(active), default_id(&Direction::Capture));
        // Stored only if the planner hasn't changed the device meanwhile: a stale probe mustn't
        // bring the warning back (`follow` clears it under this same lock).
        let device = self.device.lock().unwrap();
        if *device == chosen {
            self.missing.store(missing, Ordering::Relaxed);
        }
        id
    }

    /// A new sound: only a change of `microphone` or `microphone_device` takes the new device and
    /// clears the warning (the capture says it again when it opens or checks); a change of
    /// Exclusions mustn't make it blink.
    fn follow(&self, before: Option<&Sound>, now: &Sound) {
        if before.is_none_or(|b| (b.microphone, &b.microphone_device) != (now.microphone, &now.microphone_device)) {
            let mut device = self.device.lock().unwrap();
            *device = now.microphone_device.clone();
            self.missing.store(false, Ordering::Relaxed);
        }
    }
}

/// The plan's warnings, and the microphone's when a chosen one is missing.
fn audio_warnings(plan: &[String], mic_missing: bool) -> Vec<String> {
    let mut warnings = plan.to_vec();
    if mic_missing {
        warnings.push(MIC_MISSING.into());
    }
    warnings
}

/// Runs until stopped. A device capture returns an error when its endpoint goes away, another one
/// becomes the default, or (the microphone) the chosen one comes or goes, so the caller reopens.
fn capture(target: Target, queue: &SharedQueue, stop: &AtomicBool, own: &AtomicBool, t0: u64, mic: &Mic) -> Result<(), AnyError> {
    let _mmcss = super::mmcss::Mmcss::audio();
    initialize_mta().ok()?;
    let polling = StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 200_000 };
    let (mut client, mode, opened) = match (target, endpoint(target)) {
        (Target::Process { pid, include_tree }, _) => (
            AudioClient::new_application_loopback_client(pid, include_tree)?,
            StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 },
            None,
        ),
        (_, direction) => {
            let direction = direction.expect("device targets have an endpoint");
            let enumerator = DeviceEnumerator::new()?;
            let device = match target {
                Target::Microphone => enumerator.get_device(&mic.wanted().ok_or("no microphone to open")?)?,
                _ => enumerator.get_default_device(&direction)?,
            };
            let id = device.get_id()?;
            let client = device.get_iaudioclient()?;
            if target == Target::Microphone {
                // Default mode, category Other, no RAW, pinned: the mic's effects (Soundpad's UniteFx
                // wrapping Equalizer APO and its rnnoise) declare only Default mode, and RAW skips them.
                // These are Windows' defaults, so a failure here changes nothing and only logs.
                if let Err(e) = client.set_properties(AudioClientProperties::new()) {
                    eprintln!("audio: microphone stream properties ({e})");
                }
            }
            (client, polling, Some((direction, id)))
        }
    };
    client.initialize_client(&format(), &Direction::Capture, &mode)?;
    let event = match target {
        Target::Process { .. } => Some(client.set_get_eventhandle()?),
        _ => None,
    };
    let capture = client.get_audiocaptureclient()?;
    let mut bytes = std::collections::VecDeque::<u8>::new();
    client.start_stream()?;
    let mut checked = Instant::now();
    while !stop.load(Ordering::Relaxed) && !own.load(Ordering::Relaxed) {
        if let Some((direction, id)) = &opened
            && checked.elapsed() >= Duration::from_secs(1)
        {
            checked = Instant::now();
            // The microphone follows the chosen device; the speakers' loopback, and the microphone
            // on Windows default, follow the default.
            let now = if target == Target::Microphone { mic.wanted() } else { default_id(direction) };
            if now.as_ref() != Some(id) {
                return Err(if target == Target::Microphone { SWITCH } else { "the default audio device changed" }.into());
            }
        }
        match &event {
            // During silence no event arrives: the timeout is not an error.
            Some(e) => {
                let _ = e.wait_for_event(20);
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
        let mut read = Vec::new();
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let info = capture.read_from_device_to_deque(&mut bytes)?;
            let mut samples: Vec<f32> =
                bytes.drain(..).collect::<Vec<u8>>().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            // A silent packet's data is to be ignored, not played.
            if info.flags.silent {
                samples.fill(0.0);
            }
            read.push((info, samples));
        }
        let frames: Vec<usize> = read.iter().map(|(_, s)| s.len() / mixer::CHANNELS).collect();
        for ((info, samples), arrival) in read.into_iter().zip(timeline::backdate(timeline::qpc_now(), &frames)) {
            let (stamp, flagged) = (info.timestamp, info.flags.timestamp_error);
            let t = timeline::capture_time(kind(target), stamp, flagged, arrival, t0);
            let estimated = !timeline::usable(stamp, flagged, arrival);
            mixer::push(queue, Packet { t, arrival: timeline::seconds(arrival, t0), estimated, samples });
        }
    }
    Ok(())
}

/// Starts a capture; setting the returned flag stops only this one (the mixer drops its queue).
fn spawn_capture(target: Target, inputs: &Sender<SharedQueue>, stop: &Arc<AtomicBool>, mic: &Arc<Mic>, t0: u64) -> Arc<AtomicBool> {
    let queue = mixer::queue(clock(target));
    let _ = inputs.send(queue.clone());
    let stop = stop.clone();
    let mic = mic.clone();
    let own = Arc::new(AtomicBool::new(false));
    let flag = own.clone();
    let spawned = std::thread::Builder::new().name(CAPTURE_THREAD.into()).spawn(move || {
        let stopped = || stop.load(Ordering::Relaxed) || own.load(Ordering::Relaxed);
        keep_capturing(stopped, Duration::from_secs(1), || capture(target, &queue, &stop, &own, t0, &mic));
        queue.lock().unwrap().closed = true;
    });
    spawned.expect("audio capture thread");
    flag
}

/// Reopens `capture` until it is stopped: an unplugged headset, a new default device, the chosen
/// microphone back, a process loopback the audio service dropped. A panic counts as a failure too
/// (`wasapi` unwraps `ReleaseBuffer`, which fails when the device goes in the middle of a read). One
/// line per different error, and `pause` after each: an app that is gone fails until the next plan
/// drops it.
fn keep_capturing(stopped: impl Fn() -> bool, pause: Duration, mut capture: impl FnMut() -> Result<(), AnyError>) {
    let mut last_error = String::new();
    loop {
        let text = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut capture)) {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "the capture panicked".into(),
        };
        if stopped() {
            eprintln!("audio: a capture stopped ({text})");
            return;
        }
        // The pause is for failures: a planned switch takes effect within the check's ~1 s.
        let switch = text == SWITCH;
        if text != last_error {
            eprintln!("audio: {text}; reopening");
            last_error = text;
        }
        if !switch {
            std::thread::sleep(pause);
        }
    }
}

fn targets(mode: &Mode) -> Vec<Target> {
    match mode {
        Mode::Device => vec![Target::Device],
        Mode::Exclude(root) => vec![Target::Process { pid: *root, include_tree: false }],
        Mode::Include(roots) => roots.iter().map(|&pid| Target::Process { pid, include_tree: true }).collect(),
    }
}

fn wanted(mode: &Mode, microphone: bool) -> Vec<Target> {
    let mut list = targets(mode);
    if microphone {
        list.push(Target::Microphone);
    }
    list
}

/// When the plan is redone, and for which sound: at once for a new sound, and every 2 s for one
/// that follows the running apps with process loopback (App sound, and the PC's with Exclusions):
/// an excluded app that opens (or restarts with a new PID) leaves the mix, an app that starts
/// playing joins it in include mode, and App sound follows its app by executable, so a relaunch
/// stays on air and the "Couldn't isolate" warning goes once the app runs.
struct Planner {
    sound: Option<Sound>,
    process_loopback: bool,
    planned: Option<Instant>,
}

impl Planner {
    fn new(process_loopback: bool) -> Self {
        Planner { sound: None, process_loopback, planned: None }
    }

    /// The plan at `at`, or `None` when the last one stands. `snapshot` lists the processes and
    /// those playing; it runs only when a plan is made.
    fn next(&mut self, changed: Option<Sound>, at: Instant, snapshot: impl FnOnce() -> (HashMap<u32, Proc>, Vec<u32>)) -> Option<Plan> {
        if let Some(sound) = changed {
            self.sound = Some(sound);
        } else if !self.process_loopback || !self.follows_apps() || self.planned.is_some_and(|p| at.duration_since(p) < Duration::from_secs(2)) {
            return None;
        }
        let sound = self.sound.as_ref()?;
        self.planned = Some(at);
        let (procs, with_audio) = snapshot();
        Some(plan(&procs, &with_audio, sound, self.process_loopback))
    }

    fn follows_apps(&self) -> bool {
        self.sound.as_ref().is_some_and(|s| match s.heard {
            Heard::Pc => !s.exclusions.is_empty(),
            Heard::App { .. } => true,
        })
    }

    fn microphone(&self) -> bool {
        self.sound.as_ref().is_some_and(|s| s.microphone)
    }
}

/// Stops the captures that left the plan and starts the ones that entered it.
fn reconcile<T: Copy + Eq + std::hash::Hash>(
    running: &mut HashMap<T, Arc<AtomicBool>>,
    desired: &[T],
    mut spawn: impl FnMut(T) -> Arc<AtomicBool>,
) {
    running.retain(|t, flag| {
        let keep = desired.contains(t);
        if !keep {
            flag.store(true, Ordering::Relaxed);
        }
        keep
    });
    for &t in desired {
        running.entry(t).or_insert_with(|| spawn(t));
    }
}

pub struct Audio {
    stop: Arc<AtomicBool>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What the stream hears comes as `choice`, which the transmitter changes on the air (FFmpeg only
/// gets the mix). The warnings ("X cannot be separated from Y", "Couldn't isolate X's sound") follow
/// the plan, which is redone every 2 s; a missing chosen microphone's comes from the capture's 1 s check.
pub fn start(
    mut choice: tokio::sync::watch::Receiver<Sound>,
    process_loopback: bool,
    out: tokio::sync::mpsc::Sender<Vec<u8>>,
    t0: T0,
) -> (Audio, tokio::sync::watch::Receiver<Vec<String>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (inputs, new_inputs) = std::sync::mpsc::channel::<SharedQueue>();
    let mut planner = Planner::new(process_loopback);
    let mic = Arc::new(Mic::default());
    let mut last_audio = Vec::new();
    let snapshot = |last_audio: &mut Vec<u32>| (processes(), listed_or_last(list_pids_with_audio(), last_audio));
    let first = choice.borrow_and_update().clone();
    mic.follow(None, &first);
    let p = planner.next(Some(first), Instant::now(), || snapshot(&mut last_audio)).expect("a new sound plans");
    let mut planned_warnings = p.warnings;
    let (warnings, warnings_rx) = tokio::sync::watch::channel(planned_warnings.clone());
    let mut running = HashMap::new();
    reconcile(&mut running, &wanted(&p.mode, planner.microphone()), |t| spawn_capture(t, &inputs, &stop, &mic, t0.qpc));
    let planner_stop = stop.clone();
    std::thread::spawn(move || {
        let stop = planner_stop;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            let changed = choice.has_changed().unwrap_or(false).then(|| choice.borrow_and_update().clone());
            if let Some(sound) = &changed {
                mic.follow(planner.sound.as_ref(), sound);
            }
            if let Some(p) = planner.next(changed, Instant::now(), || snapshot(&mut last_audio)) {
                reconcile(&mut running, &wanted(&p.mode, planner.microphone()), |t| spawn_capture(t, &inputs, &stop, &mic, t0.qpc));
                planned_warnings = p.warnings;
            }
            // Every tick, not only on a new plan: the microphone goes and comes back between plans.
            let all = audio_warnings(&planned_warnings, planner.microphone() && mic.missing.load(Ordering::Relaxed));
            warnings.send_if_modified(|w| {
                let changed = *w != all;
                *w = all;
                changed
            });
        }
    });
    let clock_stop = stop.clone();
    std::thread::spawn(move || mixer::run_clock(Mixer::default(), new_inputs, out, clock_stop, t0.instant));
    (Audio { stop }, warnings_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(running: &mut HashMap<Target, Arc<AtomicBool>>, mode: &Mode, started: &mut Vec<Target>) {
        reconcile(running, &targets(mode), |t| {
            started.push(t);
            Arc::new(AtomicBool::new(false))
        });
    }

    #[test]
    fn process_snapshot_has_names_and_parents() {
        let procs = processes();
        let me = &procs[&std::process::id()];
        assert!(me.exe.to_lowercase().starts_with("screen_share"), "{}", me.exe);
        assert!(me.parent.is_some());
    }

    #[test]
    fn excluded_app_opening_after_start_switches_device_to_exclude() {
        let (mut running, mut started) = (HashMap::new(), Vec::new());
        run(&mut running, &Mode::Device, &mut started);
        let device = running[&Target::Device].clone();
        run(&mut running, &Mode::Exclude(40), &mut started);
        assert!(device.load(Ordering::Relaxed), "device loopback stops");
        assert_eq!(started, vec![Target::Device, Target::Process { pid: 40, include_tree: false }]);
        assert_eq!(running.len(), 1);
    }

    #[test]
    fn a_capture_that_fails_or_panics_is_opened_again_until_it_is_stopped() {
        let mut opened = 0;
        keep_capturing(|| false, Duration::ZERO, || {
            opened += 1;
            match opened {
                1 | 2 => Err("AUDCLNT_E_SERVICE_NOT_RUNNING".into()), // a process loopback's, as a device's
                3 => panic!("ReleaseBuffer"),
                _ => Ok(()),
            }
        });
        assert_eq!(opened, 4, "until one ran to its stop");

        let started = Instant::now();
        let mut opened = 0;
        keep_capturing(|| started.elapsed() >= Duration::from_millis(200), Duration::from_millis(50), || {
            opened += 1;
            Err("the app is gone".into())
        });
        assert!((2..=5).contains(&opened), "a pause between tries, none after the stop: {opened}");
    }

    #[test]
    fn unchanged_plan_starts_nothing_and_new_root_replaces_old() {
        let (mut running, mut started) = (HashMap::new(), Vec::new());
        run(&mut running, &Mode::Exclude(40), &mut started);
        run(&mut running, &Mode::Exclude(40), &mut started);
        assert_eq!(started.len(), 1);
        let old = running[&Target::Process { pid: 40, include_tree: false }].clone();
        run(&mut running, &Mode::Exclude(77), &mut started); // excluded app restarted
        assert!(old.load(Ordering::Relaxed));
        assert_eq!(running.keys().copied().collect::<Vec<_>>(), vec![Target::Process { pid: 77, include_tree: false }]);
    }

    #[test]
    fn mic_follow_clears_the_warning_only_for_a_new_microphone_choice() {
        let mic = Mic::default();
        let base = Sound { microphone: true, microphone_device: Some("a".into()), ..sound(Heard::Pc, &[]) };
        mic.follow(None, &base);
        mic.missing.store(true, Ordering::Relaxed);
        let excluded = Sound { exclusions: vec!["x.exe".into()], ..base.clone() };
        mic.follow(Some(&base), &excluded);
        assert!(mic.missing.load(Ordering::Relaxed), "exclusions don't make the warning blink");
        let other = Sound { microphone_device: Some("b".into()), ..excluded.clone() };
        mic.follow(Some(&excluded), &other);
        assert!(!mic.missing.load(Ordering::Relaxed));
        assert_eq!(*mic.device.lock().unwrap(), Some("b".into()));
        mic.missing.store(true, Ordering::Relaxed);
        let off = Sound { microphone: false, ..other.clone() };
        mic.follow(Some(&other), &off);
        assert!(!mic.missing.load(Ordering::Relaxed));
    }

    #[test]
    fn microphone_joins_and_leaves_without_touching_the_mix() {
        let (mut running, mut started) = (HashMap::new(), Vec::new());
        let mut apply = |running: &mut HashMap<Target, Arc<AtomicBool>>, microphone| {
            reconcile(running, &wanted(&Mode::Device, microphone), |t| {
                started.push(t);
                Arc::new(AtomicBool::new(false))
            })
        };
        apply(&mut running, false);
        let device = running[&Target::Device].clone();
        apply(&mut running, true);
        let mic = running[&Target::Microphone].clone();
        apply(&mut running, false);
        assert!(mic.load(Ordering::Relaxed), "the microphone stops");
        assert!(!device.load(Ordering::Relaxed), "the device loopback keeps going");
        assert_eq!(started, vec![Target::Device, Target::Microphone]);
    }

    #[test]
    fn include_ancestor_entering_replaces_descendant_capture() {
        let (mut running, mut started) = (HashMap::new(), Vec::new());
        run(&mut running, &Mode::Include(vec![31, 60]), &mut started);
        let game = running[&Target::Process { pid: 31, include_tree: true }].clone();
        run(&mut running, &Mode::Include(vec![30, 60]), &mut started); // steam.exe (30) got a session
        assert!(game.load(Ordering::Relaxed), "no double capture of the game");
        assert_eq!(started.len(), 3);
        assert_eq!(running.len(), 2);
    }

    fn tree(list: &[(u32, Option<u32>, &str)]) -> HashMap<u32, Proc> {
        list.iter().map(|&(pid, parent, exe)| (pid, Proc { pid, parent, exe: exe.to_string() })).collect()
    }

    fn sound(heard: Heard, exclusions: &[&str]) -> Sound {
        Sound { heard, exclusions: exclusions.iter().map(|e| e.to_string()).collect(), microphone: false, microphone_device: None }
    }

    #[test]
    fn app_sound_is_replanned_every_2_s_and_its_warning_goes_once_the_app_runs() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let before = || (tree(&[(1, None, "explorer.exe")]), Vec::new());
        let after = || (tree(&[(1, None, "explorer.exe"), (20, Some(1), "notepad.exe")]), vec![20]);
        let mut p = Planner::new(true);
        let first = p.next(Some(sound(Heard::App { exes: vec!["notepad.exe".into()] }, &[])), at(0), before).unwrap();
        assert_eq!(first.mode, Mode::Device, "nothing of the app runs: today's sound");
        assert_eq!(first.warnings, ["Couldn't isolate notepad.exe's sound; the whole PC's sound goes on air"]);
        assert!(p.next(None, at(1900), || panic!("planned before 2 s")).is_none());
        let again = p.next(None, at(2000), after).unwrap();
        assert_eq!((again.mode, again.warnings), (Mode::Include(vec![20]), Vec::new()), "the app started: its sound alone, no warning");
    }

    #[test]
    fn the_pc_s_sound_is_replanned_only_with_exclusions_or_a_new_sound() {
        let t0 = Instant::now();
        let procs = || (tree(&[(1, None, "explorer.exe")]), Vec::new());
        let mut p = Planner::new(true);
        assert!(p.next(Some(sound(Heard::Pc, &[])), t0, procs).is_some(), "a new sound plans at once");
        assert!(p.next(None, t0 + Duration::from_secs(10), || panic!("nothing to follow")).is_none());
        assert!(p.next(Some(sound(Heard::Pc, &["Discord.exe"])), t0 + Duration::from_secs(11), procs).is_some());
        assert!(p.next(None, t0 + Duration::from_secs(13), procs).is_some(), "the Exclusions follow the apps");
        let mut off = Planner::new(false);
        off.next(Some(sound(Heard::App { exes: vec!["notepad.exe".into()] }, &[])), t0, procs);
        assert!(off.next(None, t0 + Duration::from_secs(10), || panic!("no process loopback to follow with")).is_none());
    }

    #[test]
    fn the_process_loopback_is_timed_by_its_arrivals() {
        assert_eq!(clock(Target::Process { pid: 1, include_tree: true }), Clock::Arrivals);
        assert_eq!(clock(Target::Device), Clock::Stamps);
        assert_eq!(clock(Target::Microphone), Clock::Stamps);
        assert_eq!(kind(Target::Microphone), Kind::Microphone);
    }

    #[test]
    fn a_device_whose_sessions_cannot_be_read_leaves_the_others() {
        let listed: Vec<Result<Vec<u32>, AnyError>> = vec![Ok(vec![10]), Err("unplugged".into()), Ok(vec![20, 30])];
        assert_eq!(on_any_device(listed), vec![10, 20, 30]);
    }

    #[test]
    fn a_failed_listing_keeps_the_last_list_instead_of_emptying_the_plan() {
        let mut last = Vec::new();
        assert_eq!(listed_or_last(Ok(vec![10, 60]), &mut last), vec![10, 60]);
        assert_eq!(listed_or_last(Err("device gone".into()), &mut last), vec![10, 60], "the planner keeps what it knew");
        assert_eq!(listed_or_last(Ok(vec![]), &mut last), Vec::<u32>::new(), "an empty list that worked is believed");
        assert_eq!(listed_or_last(Err("device gone".into()), &mut last), Vec::<u32>::new());
    }

    #[test]
    fn the_chosen_microphone_is_opened_while_it_is_there_and_never_replaced() {
        let d = || Some("default".to_string());
        assert_eq!(pick(Some("usb"), true, d()), (Some("usb".into()), false), "chosen and plugged in");
        assert_eq!(pick(Some("usb"), false, d()), (None, true), "chosen, unplugged: nothing opens, with the warning");
        assert_eq!(pick(Some("usb"), false, None), (None, true));
        assert_eq!(pick(None, false, d()), (Some("default".into()), false), "Windows default: no warning");
        assert_eq!(pick(None, false, None), (None, false));
    }

    #[test]
    fn a_missing_microphone_adds_one_warning_to_the_plan_s() {
        let plan = vec!["Discord cannot be separated from Game".to_string()];
        assert_eq!(audio_warnings(&plan, false), plan);
        assert_eq!(audio_warnings(&plan, true), vec![plan[0].clone(), MIC_MISSING.to_string()]);
        assert_eq!(MIC_MISSING, "The chosen microphone isn't connected: nothing from it goes on air.");
    }
}
