//! The local MediaMTX (spec 2026-10-08-direct-mode-design.md 3.1): FFmpeg publishes to it on
//! loopback and viewers read it over WebRTC. Process flags, the Job, orphans and the adapter list
//! come from `P: Platform` (shared-core spec 4).
use crate::platform::{Job, Media, Platform};
use crate::transmitter::policy::StderrTail;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

pub const STUN: &str = "stun:stun.cloudflare.com:3478";
/// MediaMTX's one WebRTC UDP port (spec, "Process layout"): fixed, so the Mapped path can map it
/// and the Firewall rule the Broadcaster allows once keeps holding. MediaMTX's own default.
pub const WEBRTC_UDP: u16 = 8189;
/// Under live-control's 10 s wait for the answer.
const OFFER_TIMEOUT: Duration = Duration::from_secs(8);
const API_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ports {
    pub api: u16,
    pub rtsp: u16,
    pub webrtc: u16,
    pub udp: u16,
}

/// The local MediaMTX config (spec 3.1). Only WebRTC UDP leaves loopback; `loopback` keeps that on
/// 127.0.0.1 too and drops STUN (P1, the e2e). `rtspEncryption` is the string "no": a bare `no`
/// is a YAML boolean and v1.21.1 refuses the file. No anonymous user: publishing takes `token`,
/// reading and the API take `secret` (fresh per start), and no CORS origin is allowed, so neither
/// another local process nor a web page in the browser can use them. Host candidates come only
/// from the adapters `interfaces` names (Platform::lan_interfaces; `None` = unknown, every interface;
/// `Some([])` = none, STUN only); `loopback` ignores it, as its one address is 127.0.0.1. `public`,
/// the address of the Path that holds (`reach::advertised`: the Mapped path's public IPv4, issue
/// #31, or the IPv6 path's global address, issue #32), is offered too, on the UDP port the router
/// maps or opens. `udp`'s `:<port>` takes IPv6 as well as IPv4.
pub fn local_config(p: Ports, token: &str, secret: &str, loopback: bool, interfaces: Option<&[String]>, public: Option<std::net::IpAddr>) -> String {
    let udp = if loopback { format!("127.0.0.1:{}", p.udp) } else { format!(":{}", p.udp) };
    let ips = match interfaces {
        Some([]) if !loopback => "webrtcIPsFromInterfaces: no\n".to_string(),
        Some(names) if !loopback => {
            let quoted: Vec<String> = names.iter().map(|n| format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\""))).collect();
            format!("webrtcIPsFromInterfaces: yes\nwebrtcIPsFromInterfacesList: [{}]\n", quoted.join(", "))
        }
        _ => "webrtcIPsFromInterfaces: yes\n".to_string(),
    };
    let hosts = match public {
        Some(ip) if !loopback => format!("webrtcAdditionalHosts: [\"{ip}\"]\n"),
        _ => String::new(),
    };
    let ice = if loopback { "webrtcICEServers2: []\n".to_string() } else { format!("webrtcICEServers2:\n  - url: {STUN}\n") };
    format!(
        "logLevel: warn
logDestinations: [stdout]
writeQueueSize: 1024
authMethod: internal
authInternalUsers:
  - user: app
    pass: \"{token}\"
    permissions: [{{action: publish}}]
  - user: local
    pass: \"{secret}\"
    ips: [127.0.0.1/32]
    permissions: [{{action: read}}, {{action: api}}]
api: yes
apiAddress: 127.0.0.1:{api}
apiAllowOrigins: []
rtsp: yes
rtspTransports: [tcp]
rtspEncryption: \"no\"
rtspAddress: 127.0.0.1:{rtsp}
rtmp: no
hls: no
srt: no
moq: no
playback: no
metrics: no
pprof: no
webrtc: yes
webrtcAddress: 127.0.0.1:{webrtc}
webrtcEncryption: no
webrtcAllowOrigins: []
webrtcLocalUDPAddress: {udp}
webrtcLocalTCPAddress: ''
{ips}{hosts}{ice}paths:
  all_others:
",
        api = p.api,
        rtsp = p.rtsp,
        webrtc = p.webrtc,
    )
}

/// The answer to a viewer's offer, as `whep_answer` carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub sdp: Option<String>,
    /// The secret at the end of `Location`: DELETE only.
    pub session: Option<String>,
    /// The `ID` header: what the API lists.
    pub id: Option<String>,
}

impl Answer {
    fn refused(status: u16) -> Answer {
        Answer { status, sdp: None, session: None, id: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Readers {
    pub ready: bool,
    pub ids: Vec<String>,
    pub bytes_received: u64,
}

#[derive(Deserialize)]
pub struct PathInfo {
    pub name: String,
    pub ready: bool,
    #[serde(rename = "bytesReceived")]
    pub bytes_received: u64,
}

#[derive(Deserialize)]
pub struct PathList {
    pub items: Vec<PathInfo>,
}

#[derive(Deserialize)]
pub struct SessionList {
    pub items: Vec<WebrtcSession>,
}

#[derive(Deserialize)]
pub struct WebrtcSession {
    pub id: String,
    pub state: String,
    pub path: String,
}

/// `readers` from the two API answers; `path` None is a path the list lacks (nobody publishing yet).
pub fn readers_from(path: Option<PathInfo>, sessions: SessionList, name: &str) -> Readers {
    let ids = sessions.items.into_iter().filter(|s| s.path == name && s.state == "read").map(|s| s.id).take(64).collect();
    match path {
        Some(p) => Readers { ready: p.ready, ids, bytes_received: p.bytes_received },
        None => Readers { ready: false, ids, bytes_received: 0 },
    }
}

/// The session secret: the last segment of `Location` (`/<path>/whep/<secret>`).
pub fn session_from_location(location: &str) -> Option<String> {
    location.rsplit('/').next().filter(|s| !s.is_empty() && s.len() <= 64).map(String::from)
}

/// A `whep_delete` session fit for the DELETE URL: `[A-Za-z0-9-]{1,64}` (MediaMTX's are UUIDs).
pub fn valid_session(session: &str) -> bool {
    (1..=64).contains(&session.len()) && session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The user `local_config` gives read and API access.
const LOCAL_USER: &str = "local";

/// HTTP to the local MediaMTX, authenticated as `LOCAL_USER`; cheap to clone into an offer's own task.
#[derive(Clone)]
pub struct Endpoint {
    client: reqwest::Client,
    api: u16,
    webrtc: u16,
    secret: Arc<str>,
}

/// Ports only: the secret never goes into a log line.
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("api", &self.api).field("webrtc", &self.webrtc).finish_non_exhaustive()
    }
}

impl PartialEq for Endpoint {
    fn eq(&self, other: &Endpoint) -> bool {
        (self.api, self.webrtc, &self.secret) == (other.api, other.webrtc, &other.secret)
    }
}

/// Where the network listener sends a Viewer's WHEP (issue #27): the running MediaMTX and the
/// Live's path in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Reader {
    pub endpoint: Endpoint,
    pub path: String,
}

impl Endpoint {
    pub fn new(api: u16, webrtc: u16, secret: &str) -> Endpoint {
        // Loopback only: never through a system proxy.
        let client = reqwest::Client::builder().no_proxy().build().expect("http client");
        Endpoint { client, api, webrtc, secret: secret.into() }
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request.basic_auth(LOCAL_USER, Some(&*self.secret))
    }

    pub async fn offer(&self, path: &str, sdp: String) -> Answer {
        let url = format!("http://127.0.0.1:{}/{path}/whep", self.webrtc);
        let sent = self.auth(self.client.post(url)).header("Content-Type", "application/sdp").body(sdp).timeout(OFFER_TIMEOUT).send().await;
        let Ok(r) = sent else { return Answer::refused(502) };
        let status = r.status().as_u16();
        if status != 201 {
            return Answer::refused(status);
        }
        let session = r.headers().get("location").and_then(|v| v.to_str().ok()).and_then(session_from_location);
        let id = r.headers().get("id").and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty() && v.len() <= 64).map(String::from);
        match (session, id, r.text().await) {
            (Some(session), Some(id), Ok(sdp)) => Answer { status: 201, sdp: Some(sdp), session: Some(session), id: Some(id) },
            _ => Answer::refused(502),
        }
    }

    pub async fn delete(&self, path: &str, session: &str) {
        let url = format!("http://127.0.0.1:{}/{path}/whep/{session}", self.webrtc);
        let _ = self.auth(self.client.delete(url)).timeout(Duration::from_secs(5)).send().await;
    }

    pub async fn poll(&self, path: &str) -> Option<Readers> {
        let base = format!("http://127.0.0.1:{}", self.api);
        // paths/list, not paths/get: the 404 for a path nobody publishes yet is logged by MediaMTX.
        let paths = self.auth(self.client.get(format!("{base}/v3/paths/list?itemsPerPage=1000"))).timeout(Duration::from_secs(2)).send().await.ok()?;
        let info = paths.error_for_status().ok()?.json::<PathList>().await.ok()?.items.into_iter().find(|p| p.name == path);
        let list = self.auth(self.client.get(format!("{base}/v3/webrtcsessions/list?itemsPerPage=1000"))).timeout(Duration::from_secs(2)).send().await.ok()?;
        Some(readers_from(info, list.error_for_status().ok()?.json::<SessionList>().await.ok()?, path))
    }

    async fn api_up(&self) -> bool {
        let url = format!("http://127.0.0.1:{}/v3/paths/list", self.api);
        self.auth(self.client.get(url)).timeout(Duration::from_millis(500)).send().await.is_ok_and(|r| r.status().is_success())
    }
}

/// Deletes the config (it holds the publish token and the local secret) and the pid file.
struct Files(Vec<PathBuf>);

impl Drop for Files {
    fn drop(&mut self) {
        for f in &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// How long to wait for the drain tasks to read what MediaMTX wrote before it exited.
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// The host page's error stays under live-control's 2000-character `state.message`, as FFmpeg's does.
const MESSAGE_MAX: usize = 1500;

/// The Stream's errors when MediaMTX fails, each before ": <its output or the reason>" (the README
/// quotes them, `ui_text::documented`).
pub const FAILED: &str = "MediaMTX failed";
pub const SILENT: &str = "MediaMTX did not answer in 5 s";
pub const NO_PORT: &str = "No free port for MediaMTX";
pub const NOT_STARTED: &str = "MediaMTX did not start";
/// The Stream's error when MediaMTX exits before its API answers and prints nothing.
pub const NO_OUTPUT: &str = "MediaMTX exited without any output.";

/// MediaMTX's output in an error for the host page, cut to `MESSAGE_MAX`.
pub fn failed(tail: &str) -> String {
    format!("{FAILED}: {tail}").chars().take(MESSAGE_MAX).collect()
}

/// Why a start attempt failed.
enum Failure {
    /// MediaMTX exited before its API answered, with its last output.
    Exited(String),
    /// Still running, its API silent, at the deadline.
    Silent(String),
    Other(String),
}

impl Failure {
    fn message(self) -> String {
        match self {
            Failure::Exited(tail) if tail.is_empty() => NO_OUTPUT.into(),
            Failure::Exited(tail) => failed(&tail),
            Failure::Silent(tail) if tail.is_empty() => format!("{SILENT}."),
            Failure::Silent(tail) => format!("{SILENT}: {tail}").chars().take(MESSAGE_MAX).collect(),
            Failure::Other(m) => m,
        }
    }
}

/// The running MediaMTX. Dropping it kills the process and deletes its files.
pub struct Direct {
    child: Child,
    ports: Ports,
    endpoint: Endpoint,
    output: Arc<Mutex<StderrTail>>,
    drains: Vec<JoinHandle<()>>,
    /// The publish token and the local secret: never shown in `output()`.
    secrets: Vec<String>,
    _files: Files,
}

impl Direct {
    /// Writes a fresh config to `dir` (`mediamtx-<app pid>.yml`, with MediaMTX's pid next to it),
    /// starts MediaMTX and waits for its API (≤ 5 s). The error is for the host page.
    pub async fn start<P: Platform>(binary: &Path, dir: &Path, token: &str, loopback: bool, job: &P::Job) -> Result<Direct, String> {
        Direct::start_with::<P>(binary, dir, token, loopback, job, || free_ports(WEBRTC_UDP)).await
    }

    /// `start` with the ports from `ports`. A MediaMTX that exits before its API answers (a port
    /// taken between `ports` and its bind) is started once more, on fresh ports.
    async fn start_with<P: Platform>(binary: &Path, dir: &Path, token: &str, loopback: bool, job: &P::Job, mut ports: impl FnMut() -> std::io::Result<Ports>) -> Result<Direct, String> {
        clean_orphans::<P::Job>(dir);
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        match Direct::start_once::<P>(binary, dir, token, loopback, job, &mut ports).await {
            Err(Failure::Exited(_)) => Direct::start_once::<P>(binary, dir, token, loopback, job, &mut ports).await,
            other => other,
        }
        .map_err(Failure::message)
    }

    async fn start_once<P: Platform>(binary: &Path, dir: &Path, token: &str, loopback: bool, job: &P::Job, ports: &mut impl FnMut() -> std::io::Result<Ports>) -> Result<Direct, Failure> {
        let ports = ports().map_err(|e| Failure::Other(format!("{NO_PORT}: {e}")))?;
        let secret = random_secret().map_err(Failure::Other)?;
        let me = std::process::id();
        let config = dir.join(format!("mediamtx-{me}.yml"));
        let pid_file = dir.join(format!("mediamtx-{me}.pid"));
        // From here on, every way out removes the files.
        let files = Files(vec![config.clone(), pid_file.clone()]);
        // Read when MediaMTX starts: once per live (`ensure_direct` in app.rs reuses the running MediaMTX until
        // stop_stream or a switch to Replay only) or after it dies, not per viewer; `local_config` ignores it in loopback.
        let interfaces = P::lan_interfaces();
        std::fs::write(&config, local_config(ports, token, &secret, loopback, interfaces.as_deref(), crate::reach::advertised())).map_err(|e| Failure::Other(e.to_string()))?;
        let mut command = Command::new(binary);
        command.arg(&config).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        // Windows: no console window (`app/src/platform.rs`).
        <P::Job as Job>::prepare(&mut command);
        let mut child = command.spawn().map_err(|e| Failure::Other(format!("{NOT_STARTED}: {e}")))?;
        // Windows: into the Job Object, which kills it with the app.
        job.assign(&child).map_err(|e| Failure::Other(format!("{NOT_STARTED}: {e}")))?;
        if let Some(pid) = child.id() {
            let _ = std::fs::write(&pid_file, pid.to_string());
        }
        let output = Arc::new(Mutex::new(StderrTail::default()));
        let drains = vec![drain(child.stdout.take(), output.clone()), drain(child.stderr.take(), output.clone())];
        let endpoint = Endpoint::new(ports.api, ports.webrtc, &secret);
        let mut direct = Direct { child, ports, endpoint, output, drains, secrets: vec![token.to_string(), secret], _files: files };
        let deadline = Instant::now() + API_WAIT;
        while Instant::now() < deadline {
            if direct.endpoint.api_up().await {
                return Ok(direct);
            }
            if let Ok(Some(_)) = direct.child.try_wait() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let exited = matches!(direct.child.try_wait(), Ok(Some(_)));
        let tail = direct.settled_output().await;
        Err(if exited { Failure::Exited(tail) } else { Failure::Silent(tail) })
    }

    pub fn endpoint(&self) -> Endpoint {
        self.endpoint.clone()
    }

    pub fn rtsp_port(&self) -> u16 {
        self.ports.rtsp
    }

    /// MediaMTX's last output lines (stdout and stderr), without the token and the secret.
    pub fn output(&self) -> String {
        let mut text = self.output.lock().unwrap().text();
        for secret in self.secrets.iter().filter(|s| !s.is_empty()) {
            text = text.replace(secret.as_str(), "***");
        }
        text
    }

    /// `output()` once the drain tasks have read what MediaMTX wrote before it exited (they end
    /// when its pipes close; a MediaMTX still running just costs `DRAIN_WAIT`).
    async fn settled_output(&mut self) -> String {
        let drains = std::mem::take(&mut self.drains);
        let _ = tokio::time::timeout(DRAIN_WAIT, futures_util::future::join_all(drains)).await;
        self.output()
    }

    /// Resolves when MediaMTX exits by itself, with its last output lines.
    pub async fn exited(&mut self) -> String {
        let _ = self.child.wait().await;
        self.settled_output().await
    }

    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

impl<P: Platform> Media<P> for Direct {
    fn start(binary: &Path, dir: &Path, token: &str, loopback: bool, job: &P::Job) -> impl Future<Output = Result<Direct, String>> + Send {
        Direct::start::<P>(binary, dir, token, loopback, job)
    }

    fn rtsp_port(&self) -> u16 {
        Direct::rtsp_port(self)
    }

    fn endpoint(&self) -> Endpoint {
        Direct::endpoint(self)
    }

    fn exited(&mut self) -> impl Future<Output = String> + Send {
        Direct::exited(self)
    }

    fn stop(self) -> impl Future<Output = ()> + Send {
        Direct::stop(self)
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

pub fn drain<R: AsyncRead + Unpin + Send + 'static>(pipe: Option<R>, tail: Arc<Mutex<StderrTail>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(pipe) = pipe else { return };
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            tail.lock().unwrap().push(String::from_utf8_lossy(&line).trim_end().to_string());
            line.clear();
        }
    })
}

/// 256 random bits from the OS, hex: the password of the `local` user for this start.
fn random_secret() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| "No random numbers for MediaMTX's secret.".to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Three free loopback TCP ports at once (held together, so none repeats), released for MediaMTX
/// to bind, and `udp` for WebRTC: `WEBRTC_UDP`, or 0 for a free one (the tests' MediaMTXs, which
/// run side by side).
fn free_ports(udp: u16) -> std::io::Result<Ports> {
    let (a, b, c) = (std::net::TcpListener::bind("127.0.0.1:0")?, std::net::TcpListener::bind("127.0.0.1:0")?, std::net::TcpListener::bind("127.0.0.1:0")?);
    let udp = if udp == 0 { std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()?.port() } else { udp };
    Ok(Ports { api: a.local_addr()?.port(), rtsp: b.local_addr()?.port(), webrtc: c.local_addr()?.port(), udp })
}

/// `(app pid, MediaMTX pid)` of every `mediamtx-<app pid>.yml` in `dir` whose app is gone.
pub fn orphans(dir: &Path, alive: impl Fn(u32) -> bool) -> Vec<(u32, Option<u32>)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let me = std::process::id();
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let app: u32 = name.strip_prefix("mediamtx-")?.strip_suffix(".yml")?.parse().ok()?;
            if app == me || alive(app) {
                return None;
            }
            let child = std::fs::read_to_string(dir.join(format!("mediamtx-{app}.pid"))).ok().and_then(|t| t.trim().parse().ok());
            Some((app, child))
        })
        .collect()
}

/// What a dead app left: its config (it holds the publish token) and its pid file. Its MediaMTX
/// ended with it: the Job Object kills it with the app.
pub fn clean_orphans<J: Job>(dir: &Path) {
    for (app, _) in orphans(dir, J::alive) {
        let _ = std::fs::remove_file(dir.join(format!("mediamtx-{app}.yml")));
        let _ = std::fs::remove_file(dir.join(format!("mediamtx-{app}.pid")));
    }
}

/// The real MediaMTX of tools/mediamtx for the tests (always in loopback mode); None, with a note,
/// on a machine without it, and the test is skipped.
#[cfg(test)]
pub fn test_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) { "mediamtx.exe" } else { "mediamtx" };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/mediamtx").join(name);
    if !path.exists() {
        eprintln!("skipped: no {}", path.display());
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use crate::platform::testing::{TestJob, TestPlatform};

    const PORTS: Ports = Ports { api: 41001, rtsp: 41002, webrtc: 41003, udp: 41004 };
    const SECRET: &str = "SEC-ret_9";

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn config_has_the_ports_the_token_and_stun() {
        let c = local_config(PORTS, "TOK-en_1", SECRET, false, None, None);
        for line in [
            "apiAddress: 127.0.0.1:41001",
            "rtspAddress: 127.0.0.1:41002",
            "webrtcAddress: 127.0.0.1:41003",
            "webrtcLocalUDPAddress: :41004",
            "    pass: \"TOK-en_1\"",
            "  - user: local",
            "    pass: \"SEC-ret_9\"",
            "    ips: [127.0.0.1/32]",
            "    permissions: [{action: read}, {action: api}]",
            "apiAllowOrigins: []",
            "webrtcAllowOrigins: []",
            "rtspEncryption: \"no\"",
            "  - url: stun:stun.cloudflare.com:3478",
        ] {
            assert!(c.lines().any(|l| l == line), "missing {line:?} in\n{c}");
        }
    }

    /// What a start writes (issue #26): FFmpeg's RTSP ingest, the API and WHEP on loopback, and
    /// the one fixed WebRTC UDP port, the only thing open beyond it.
    #[test]
    fn a_start_s_config_keeps_api_whep_and_rtsp_on_loopback_and_the_fixed_udp_port() {
        let ports = free_ports(WEBRTC_UDP).unwrap();
        assert_eq!(ports.udp, 8189);
        let c = local_config(ports, "tok", SECRET, false, None, None);
        for line in [
            format!("apiAddress: 127.0.0.1:{}", ports.api),
            format!("webrtcAddress: 127.0.0.1:{}", ports.webrtc),
            format!("rtspAddress: 127.0.0.1:{}", ports.rtsp),
            "webrtcLocalUDPAddress: :8189".to_string(),
            "webrtcLocalTCPAddress: ''".to_string(),
        ] {
            assert!(c.lines().any(|l| l == line), "missing {line:?} in\n{c}");
        }
        let listening: Vec<&str> = c.lines().filter(|l| l.contains("Address: ") && !l.ends_with("''")).collect();
        assert_eq!(listening.iter().filter(|l| !l.contains("127.0.0.1:")).copied().collect::<Vec<_>>(), ["webrtcLocalUDPAddress: :8189"], "nothing else leaves loopback");
        assert!(local_config(ports, "tok", SECRET, true, None, None).lines().any(|l| l == "webrtcLocalUDPAddress: 127.0.0.1:8189"), "loopback mode keeps the port");
    }

    /// The one place the MediaMTX release is pinned (issue #26): the notices, the zip and the
    /// release read `app/mediamtx.json`.
    #[test]
    fn the_mediamtx_pin_names_the_official_windows_asset_and_its_hash() {
        let pin: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/../app/mediamtx.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        let version = pin["version"].as_str().unwrap();
        assert!(version.starts_with('v') && version[1..].split('.').count() == 3 && version[1..].split('.').all(|n| n.parse::<u32>().is_ok()), "{version}");
        let asset = format!("mediamtx_{version}_windows_amd64.zip");
        assert_eq!(pin["asset"], asset.as_str());
        assert_eq!(pin["url"], format!("https://github.com/bluenviron/mediamtx/releases/download/{version}/{asset}").as_str());
        let hash = pin["sha256"].as_str().unwrap();
        assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{hash}");
    }

    #[test]
    fn nobody_is_anonymous() {
        let c = local_config(PORTS, "t", SECRET, false, None, None);
        assert!(!c.contains("user: any"), "no anonymous user:\n{c}");
        assert_eq!(c.matches("- user:").count(), 2, "only app (publish) and local (read, api):\n{c}");
    }

    #[test]
    fn the_holding_path_s_address_is_offered_outside_loopback_mode() {
        let public = Some(std::net::IpAddr::from([203, 0, 113, 7]));
        let c = local_config(PORTS, "t", SECRET, false, None, public);
        assert!(c.lines().any(|l| l == "webrtcAdditionalHosts: [\"203.0.113.7\"]"), "{c}");
        let ipv6 = Some(std::net::IpAddr::V6("2804:14c:5b80::1a2b".parse().unwrap()));
        assert!(local_config(PORTS, "t", SECRET, false, None, ipv6).lines().any(|l| l == "webrtcAdditionalHosts: [\"2804:14c:5b80::1a2b\"]"), "the IPv6 path's");
        assert!(!local_config(PORTS, "t", SECRET, false, None, None).contains("webrtcAdditionalHosts"));
        assert!(!local_config(PORTS, "t", SECRET, true, None, public).contains("webrtcAdditionalHosts"), "loopback mode has no outside");
    }

    #[test]
    fn loopback_mode_keeps_udp_on_loopback_without_stun() {
        let c = local_config(PORTS, "t", SECRET, true, None, None);
        assert!(c.lines().any(|l| l == "webrtcLocalUDPAddress: 127.0.0.1:41004"));
        assert!(c.lines().any(|l| l == "webrtcICEServers2: []"));
        assert!(!c.contains("stun:"));
    }

    #[test]
    fn config_names_the_lan_adapters() {
        let c = local_config(PORTS, "t", SECRET, false, Some(&["Ethernet".into(), "Wi-Fi".into()]), None);
        for line in ["webrtcIPsFromInterfaces: yes", "webrtcIPsFromInterfacesList: [\"Ethernet\", \"Wi-Fi\"]"] {
            assert!(c.lines().any(|l| l == line), "missing {line:?} in\n{c}");
        }
    }

    #[test]
    fn no_lan_adapter_offers_no_host_candidate() {
        let c = local_config(PORTS, "t", SECRET, false, Some(&[]), None);
        assert!(c.lines().any(|l| l == "webrtcIPsFromInterfaces: no"), "{c}");
        assert!(!c.contains("webrtcIPsFromInterfacesList"), "{c}");
    }

    #[test]
    fn unknown_adapters_keep_every_interface() {
        let c = local_config(PORTS, "t", SECRET, false, None, None);
        assert!(c.lines().any(|l| l == "webrtcIPsFromInterfaces: yes"), "{c}");
        assert!(!c.contains("webrtcIPsFromInterfacesList"), "{c}");
    }

    #[test]
    fn loopback_mode_ignores_the_adapter_list() {
        let c = local_config(PORTS, "t", SECRET, true, Some(&["Ethernet".into()]), None);
        assert!(c.lines().any(|l| l == "webrtcIPsFromInterfaces: yes"), "{c}");
        assert!(!c.contains("webrtcIPsFromInterfacesList"), "{c}");
    }

    #[test]
    fn adapter_names_are_quoted() {
        let c = local_config(PORTS, "t", SECRET, false, Some(&["a\"b\\c".into()]), None);
        assert!(c.lines().any(|l| l == r#"webrtcIPsFromInterfacesList: ["a\"b\\c"]"#), "{c}");
    }

    #[test]
    fn readers_come_from_the_real_api_answers() {
        // paths/list is what `poll` reads: the path is found by name among the items.
        let paths: PathList = serde_json::from_str(&fixture("mediamtx-paths")).unwrap();
        let path = paths.items.into_iter().find(|p| p.name == "test");
        let list: SessionList = serde_json::from_str(&fixture("mediamtx-webrtc")).unwrap();
        assert_eq!(
            readers_from(path, list, "test"),
            Readers { ready: true, ids: vec!["454117fe-8304-46ee-88dc-e86bb6e035eb".into()], bytes_received: 14044895 }
        );
        let list: SessionList = serde_json::from_str(&fixture("mediamtx-webrtc")).unwrap();
        assert_eq!(readers_from(None, list, "other"), Readers { ready: false, ids: vec![], bytes_received: 0 });
    }

    /// Answers one connection with `response` and returns what it read.
    async fn serve_once(response: String) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(response.as_bytes()).await.unwrap();
            let _ = s.shutdown().await;
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        (port, task)
    }

    fn response(status: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut r = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for (k, v) in headers {
            r += &format!("{k}: {v}\r\n");
        }
        r + "\r\n" + body
    }

    #[tokio::test]
    async fn offer_takes_the_secret_from_location_and_the_id_from_its_header() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let capture: serde_json::Value = serde_json::from_str(&fixture("mediamtx-whep-201")).unwrap();
        let (location, id, body) = (capture["headers"]["location"].as_str().unwrap(), capture["headers"]["id"].as_str().unwrap(), capture["body"].as_str().unwrap());
        let (port, request) = serve_once(response("201 Created", &[("Content-Type", "application/sdp"), ("Location", location), ("ID", id)], body)).await;
        let a = Endpoint::new(1, port, SECRET).offer("abcdefghij", "v=0".into()).await;
        assert_eq!(a.status, 201);
        assert_eq!(a.session.as_deref(), location.rsplit('/').next());
        assert_eq!(a.id.as_deref(), Some(id));
        assert_ne!(a.session, a.id, "MediaMTX's secret is not its id");
        assert_eq!(a.sdp.as_deref(), Some(body));
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /abcdefghij/whep HTTP/1.1"));
        // Basic auth as local:SEC-ret_9.
        assert!(request.contains("authorization: Basic bG9jYWw6U0VDLXJldF85"), "no local credentials in\n{request}");
    }

    #[tokio::test]
    async fn a_refusal_keeps_its_status_and_nothing_else() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (port, _) = serve_once(response("400 Bad Request", &[], "codecs not supported by client")).await;
        assert_eq!(Endpoint::new(1, port, SECRET).offer("abcdefghij", "v=0".into()).await, Answer::refused(400));
    }

    #[tokio::test]
    async fn no_mediamtx_is_502() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // closed when dropped
        assert_eq!(Endpoint::new(1, port, SECRET).offer("abcdefghij", "v=0".into()).await, Answer::refused(502));
    }

    #[test]
    fn orphans_are_the_configs_of_apps_that_are_gone() {
        let dir = std::env::temp_dir().join(format!("ss-direct-orphans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["mediamtx-111.yml", "mediamtx-222.yml", "mediamtx-333.yml", "mediamtx-12.exe", "ffmpeg-1.exe"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::fs::write(dir.join("mediamtx-111.pid"), "9001").unwrap();
        std::fs::write(dir.join(format!("mediamtx-{}.yml", std::process::id())), "").unwrap();
        let mut found = orphans(&dir, |pid| pid == 222);
        found.sort();
        assert_eq!(found, vec![(111, Some(9001)), (333, None)], "222 is alive, ours is ours, the .exe is no config");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_failed_spawn_leaves_no_files() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join(format!("ss-direct-nospawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let job = TestJob::default();
        let error = Direct::start::<TestPlatform>(&dir.join("no-such-mediamtx.exe"), &dir, "tok", true, &job).await.err().unwrap();
        assert!(error.starts_with("MediaMTX did not start"), "{error}");
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "the config with the token is gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// cmd.exe stands in for a MediaMTX that exits at once, printing its banner (stdin is null).
    #[cfg(windows)]
    #[tokio::test]
    async fn a_quick_exit_reports_what_it_printed() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = std::env::temp_dir().join(format!("ss-direct-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let job = TestJob::default();
        let error = Direct::start::<TestPlatform>(Path::new("cmd.exe"), &dir, "tok", true, &job).await.err().unwrap();
        assert!(error.starts_with("MediaMTX failed:") && error.contains("Microsoft Corporation"), "{error}");
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "files removed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failures_fit_the_servers_message_limit() {
        let long = "x".repeat(3000);
        for m in [Failure::Exited(long.clone()).message(), Failure::Silent(long.clone()).message(), failed(&long)] {
            assert_eq!(m.chars().count(), 1500, "{}", &m[..40]);
        }
        assert!(Failure::Exited(long.clone()).message().starts_with("MediaMTX failed: xx"));
        assert!(Failure::Silent(long).message().starts_with("MediaMTX did not answer in 5 s: xx"), "still running at the deadline");
        assert_eq!(Failure::Silent(String::new()).message(), "MediaMTX did not answer in 5 s.");
        assert_eq!(Failure::Exited(String::new()).message(), "MediaMTX exited without any output.");
    }

    #[test]
    fn only_a_plain_session_reaches_the_delete_url() {
        let capture: serde_json::Value = serde_json::from_str(&fixture("mediamtx-whep-201")).unwrap();
        let session = session_from_location(capture["headers"]["location"].as_str().unwrap()).unwrap();
        assert!(valid_session(&session), "{session}");
        assert!(valid_session("abc-DEF-123"));
        for bad in ["", "../../v3/config/global/patch", "a/b", "a?b", "a%2Fb", "a b", &"a".repeat(65)] {
            assert!(!valid_session(bad), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn a_port_taken_before_mediamtx_binds_it_is_retried_on_fresh_ports() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let Some(bin) = test_binary() else { return };
        let dir = std::env::temp_dir().join(format!("ss-direct-retry-{}", std::process::id()));
        let job = TestJob::default();
        // Another program takes the API port between the probe and MediaMTX's bind.
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken_port = taken.local_addr().unwrap().port();
        let mut calls = 0;
        let ports = || {
            calls += 1;
            let mut p = free_ports(0)?;
            if calls == 1 {
                p.api = taken_port;
            }
            Ok(p)
        };
        let d = Direct::start_with::<TestPlatform>(&bin, &dir, "tok", true, &job, ports).await.unwrap();
        assert_eq!(calls, 2, "started once more");
        assert_ne!(d.ports.api, taken_port);
        assert!(d.endpoint().poll("abcdefghij").await.is_some(), "the second one answers");
        d.stop().await;
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "config and pid file removed");
        drop(taken);
    }

    #[tokio::test]
    async fn starts_the_real_mediamtx_in_loopback_mode() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let Some(bin) = test_binary() else { return };
        let dir = std::env::temp_dir().join(format!("ss-direct-real-{}", std::process::id()));
        let job = TestJob::default();
        let d = Direct::start::<TestPlatform>(&bin, &dir, "tok", true, &job).await.unwrap();
        assert_eq!(d.endpoint().poll("abcdefghij").await, Some(Readers { ready: false, ids: vec![], bytes_received: 0 }), "poll works with the local credentials");
        let anonymous = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let refused = anonymous.get(format!("http://127.0.0.1:{}/v3/paths/list", d.ports.api)).send().await.unwrap();
        assert_eq!(refused.status().as_u16(), 401, "no anonymous API");
        let patched = anonymous.patch(format!("http://127.0.0.1:{}/v3/config/global/patch", d.ports.api)).body("{}").send().await.unwrap();
        assert_eq!(patched.status().as_u16(), 401, "no anonymous config change");
        let offer = anonymous.post(format!("http://127.0.0.1:{}/abcdefghij/whep", d.ports.webrtc)).header("Content-Type", "application/sdp").body("v=0").send().await.unwrap();
        assert_eq!(offer.status().as_u16(), 401, "no anonymous WHEP");
        let authed = d.endpoint().offer("abcdefghij", "v=0".into()).await;
        assert!(authed.status != 401 && authed.status != 502, "the local user may read: {}", authed.status);
        d.stop().await;
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "config and pid file removed");
    }
}
