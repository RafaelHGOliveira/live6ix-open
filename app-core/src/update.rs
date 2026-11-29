//! Auto-update (spec 2026-10-07-auto-update-design.md, 4): the OS-neutral part. The version, the
//! manifest's OS, swapping the file and restarting, and what the broadcaster sees come from `P: Platform`.
use crate::platform::{Platform, Ui};
use serde::Deserialize;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DOWNLOAD_PAGE: &str = "https://github.com/RafaelHGOliveira/live6ix-local/releases/latest";
/// The Ed25519 key update manifests are signed with (security-hardening spec 3). A placeholder: a key
/// made for this snapshot whose private half was thrown away, so no manifest verifies until Live6ix
/// Local's own key replaces it (ADR 0004).
pub const UPDATE_KEY: &str = "ef81f8e78e0229bf61371baf66e5f4bb6fad6763e854f9d17d29a05bfcceefa7";
/// Set for the restarted process, which then skips the check: one update per open (spec 4.4).
pub const UPDATED_FROM: &str = "SCREEN_SHARE_UPDATED_FROM";
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// `MAJOR.MINOR.PATCH`, compared as a tuple of integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Digits only, three parts, at most 32 chars.
    pub fn parse(text: &str) -> Option<Version> {
        if text.len() > 32 {
            return None;
        }
        let parts: Vec<u32> = text
            .split('.')
            .map(|p| if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) { p.parse().ok() } else { None })
            .collect::<Option<_>>()?;
        match parts[..] {
            [major, minor, patch] => Some(Version(major, minor, patch)),
            _ => None,
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A newer version on the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub version: Version,
    /// Lowercase hex.
    pub sha256: String,
    /// A bare file name in /download/.
    pub file: String,
    /// The file's bytes, when the manifest says: the progress bar's total once the server sends the file compressed
    /// (reqwest then drops Content-Length). Not signed: a tampered size only skews the bar, the sha256 still decides.
    pub size: Option<u64>,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    sha256: String,
    file: String,
    /// Absent in a manifest from before it existed, and in macOS's. Not part of `signed_message`.
    size: Option<u64>,
    signature: String,
}

/// What the manifest's signature covers: the OS too, so one platform's manifest never passes for another's.
pub fn signed_message(os: &str, version: &str, file: &str, sha256: &str) -> String {
    format!("screen-share-update\n{os}\n{version}\n{file}\n{sha256}")
}

/// `version-<os>.json`; None for anything that is not a valid manifest signed for `os` by `key`.
pub fn parse_manifest(text: &str, os: &str, key: &str) -> Option<Offer> {
    let m: Manifest = serde_json::from_str(text).ok()?;
    let version = Version::parse(&m.version)?;
    let hash_ok = m.sha256.len() == 64 && m.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let file_ok = !m.file.is_empty() && !m.file.contains("..") && m.file.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let sha256 = m.sha256.to_ascii_lowercase();
    let signed = match (unhex(key), unhex(&m.signature)) {
        (Some(key), Some(signature)) if signature.len() == 64 => ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(signed_message(os, &m.version, &m.file, &sha256).as_bytes(), &signature)
            .is_ok(),
        _ => false,
    };
    (hash_ok && file_ok && signed).then_some(Offer { version, sha256, file: m.file, size: m.size.filter(|&s| s > 0) })
}

// What `Platform::apply_update` returns when it returns at all: the trait's type.
pub use crate::platform::Failed;

/// The update's HTTP client: a read that stalls 30 s fails the download.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder().read_timeout(READ_TIMEOUT).build().expect("http client")
}

/// A newer, valid manifest on the server; None for anything else (spec 4.2: failures are silent).
pub async fn check(client: &reqwest::Client, base: &str, os: &str, current: Version, key: &str) -> Option<Offer> {
    let response = client.get(format!("{base}/download/version-{os}.json")).timeout(CHECK_TIMEOUT).send().await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let offer = parse_manifest(&response.text().await.ok()?, os, key)?;
    (offer.version > current).then_some(offer)
}

/// `[Y/n]`: a line that is empty, y or yes is yes; anything else is no, and so are EOF and a read
/// error (None): nobody pressed Enter.
pub fn answer(line: Option<&str>) -> bool {
    matches!(line.map(|l| l.trim().to_ascii_lowercase()).as_deref(), Some("" | "y" | "yes"))
}

/// Consent in a terminal (spec 4.3), told through `ui`. Blocking: call through spawn_blocking.
pub fn ask_in_terminal(ui: &dyn Ui, current: &str, available: &str) -> bool {
    let offer = format!("Version {available} is available (you have {current}).");
    if std::env::var("SCREEN_SHARE_UPDATE").as_deref() == Ok("yes") {
        ui.step(&offer);
        return true;
    }
    let stdin = std::io::stdin();
    // Piped, redirected, an agent: never asked, and the prompt would eat a line meant for Invite:.
    if !stdin.is_terminal() {
        ui.warn(&format!("Version {available} is available (you have {current}); download it at {DOWNLOAD_PAGE}"));
        return false;
    }
    ui.prompt(&format!("{offer} Update now? [Y/n]"));
    let mut line = String::new();
    match stdin.read_line(&mut line) {
        Ok(0) | Err(_) => answer(None),
        Ok(_) => answer(Some(&line)),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Where the running exe goes during the Windows swap.
pub fn old_path(exe: &Path) -> PathBuf {
    with_suffix(exe, ".old")
}

/// The download, one per process: two instances opened together never write the same file.
pub fn new_path(exe: &Path, pid: u32) -> PathBuf {
    with_suffix(exe, &format!(".{pid}.new"))
}

/// `<exe>.old` and every `<exe>.<pid>.new` left by an earlier run. A file still in use stays and
/// goes next open.
pub fn cleanup(exe: &Path) {
    let _ = std::fs::remove_file(old_path(exe));
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else { return };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let pid = file.strip_prefix(&prefix).and_then(|rest| rest.strip_suffix(".new"));
        if pid.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The download's line in a terminal: "Downloading 0.2.0…  ████████░░░░░░░░░░░░  40%".
pub fn download_line(version: &str, percent: u8) -> String {
    let full = (percent.min(100) / 5) as usize;
    format!("Downloading {version}…  {}{}  {percent}%", "█".repeat(full), "░".repeat(20 - full))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Bytes from hex; None for an odd length or a non-hex character.
fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// Streams `url` into `dest`, hashing as it goes; `progress` gets each new whole percent up to 100 when the size is
/// known: the response's Content-Length, else `size` (the exe's bytes from the manifest; the client decodes gzip and
/// zstd, which leaves no length). The hash is of the decoded bytes. On any error `dest` is deleted.
pub async fn download(client: &reqwest::Client, url: &str, dest: &Path, sha256: &str, size: Option<u64>, progress: impl FnMut(u8)) -> Result<(), String> {
    let result = fetch(client, url, dest, sha256, size, progress).await;
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

async fn fetch(client: &reqwest::Client, url: &str, dest: &Path, sha256: &str, size: Option<u64>, mut progress: impl FnMut(u8)) -> Result<(), String> {
    let mut response = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let total = response.content_length().filter(|&t| t > 0).or(size);
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let (mut done, mut shown) = (0u64, 0u8);
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        hash.update(&chunk);
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        done += chunk.len() as u64;
        if let Some(total) = total {
            let percent = (done * 100 / total).min(100) as u8;
            if percent > shown {
                shown = percent;
                progress(percent);
            }
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if hex(hash.finish().as_ref()) != sha256.to_ascii_lowercase() {
        return Err("checksum mismatch".into());
    }
    Ok(())
}

/// Spec 4: on open, before anything else. Returns when the app goes on as it is; a successful
/// update does not return (the process exits; on macOS the bundle relaunches with `open -n` and this process exits).
pub async fn run<P: Platform>(base: &str) {
    if cfg!(debug_assertions) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    // The exe on Windows; the `.app` around it on macOS (spec 2026-10-16-macos-app-window 5).
    let target = P::update_target(&exe);
    cleanup(&target);
    let ui = P::ui();
    if let Ok(from) = std::env::var(UPDATED_FROM) {
        return ui.step(&format!("Updated from {from} to {}", P::VERSION));
    }
    let client = client();
    let current = Version::parse(P::VERSION).expect("the crate version is MAJOR.MINOR.PATCH");
    let Some(offer) = check(&client, base, P::OS, current, UPDATE_KEY).await else { return };
    let available = offer.version.to_string();
    let asked = available.clone();
    let yes = tokio::task::spawn_blocking(move || P::ui().ask_update(P::VERSION, &asked)).await.unwrap_or(false);
    if !yes {
        return;
    }
    let new = new_path(&target, std::process::id());
    ui.step(&format!("Downloading {available}…"));
    let progress = |percent: u8| ui.download(&available, percent);
    if let Err(e) = download(&client, &format!("{base}/download/{}", offer.file), &new, &offer.sha256, offer.size, progress).await {
        return ui.warn(&format!("Couldn't update ({e}). Download it at {DOWNLOAD_PAGE}"));
    }
    match P::apply_update(&target, &new) {
        Failed::Untouched(e) => {
            let _ = std::fs::remove_file(&new);
            ui.warn(&format!("Couldn't update ({e}). Download it at {DOWNLOAD_PAGE}"));
        }
        Failed::Swapped(e) => ui.warn(&format!("Updated to {available} but couldn't restart ({e}). Open the app again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn the_test_platform_updates_the_exe_itself() {
        use crate::platform::{testing::TestPlatform, Platform};
        assert_eq!(TestPlatform::update_target(Path::new("/x/Live6ix.exe")), PathBuf::from("/x/Live6ix.exe"));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("screen-share-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha(bytes: &[u8]) -> String {
        hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
    }

    /// One canned response for every request. `length`: send Content-Length. `stall`: half the
    /// body, then silence. `encoding`: the body is already encoded that way (so `body` is the
    /// compressed bytes and Content-Length theirs); sent with Content-Encoding to a client that
    /// accepts it, 400 to one that doesn't.
    async fn serve(status: &'static str, body: Vec<u8>, length: bool, stall: bool, encoding: Option<&'static str>) -> String {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let body = body.clone();
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let n = socket.read(&mut request).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&request[..n]).to_ascii_lowercase();
                    let accepted = encoding.is_none_or(|e| head.lines().any(|l| l.starts_with("accept-encoding:") && l.contains(e)));
                    if !accepted {
                        let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    }
                    let length = if length { format!("Content-Length: {}\r\n", body.len()) } else { String::new() };
                    let encoding = encoding.map(|e| format!("Content-Encoding: {e}\r\n")).unwrap_or_default();
                    let _ = socket.write_all(format!("HTTP/1.1 {status}\r\n{encoding}{length}Connection: close\r\n\r\n").as_bytes()).await;
                    if stall {
                        let _ = socket.write_all(&body[..body.len() / 2]).await;
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    } else {
                        let _ = socket.write_all(&body).await;
                    }
                });
            }
        });
        base
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(Version::parse("0.10.0"), Some(Version(0, 10, 0)));
        assert!(Version::parse("0.10.0").unwrap() > Version::parse("0.9.0").unwrap());
        assert!(Version::parse("1.0.0").unwrap() > Version::parse("0.99.99").unwrap());
        assert_eq!(Version(0, 2, 0).to_string(), "0.2.0");
    }

    #[test]
    fn garbage_versions_are_rejected() {
        for bad in ["", "1.2", "1.2.3.4", "v1.2.3", "1.2.3-beta", " 1.2.3", "+1.2.3", "1..3", "1.2.x", "1.2.99999999999999999999999999999"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    /// A manifest signed by a fresh key, and that key's public half in hex. `file` is the decoded
    /// name (what the signature covers); only the JSON text escapes it.
    fn signed(os: &str, version: &str, sha256: &str, file: &str) -> (String, String) {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let signature = hex(pair.sign(signed_message(os, version, file, &sha256.to_ascii_lowercase()).as_bytes()).as_ref());
        let file_json = serde_json::to_string(file).unwrap();
        let text = format!(r#"{{ "version": "{version}", "sha256": "{sha256}", "file": {file_json}, "signature": "{signature}" }}"#);
        (text, hex(pair.public_key().as_ref()))
    }

    #[test]
    fn manifest_parse() {
        let hash = "A".repeat(64);
        let (ok, key) = signed("windows", "0.2.0", &hash, "screen-share.exe");
        assert_eq!(parse_manifest(&ok, "windows", &key), Some(Offer { version: Version(0, 2, 0), sha256: "a".repeat(64), file: "screen-share.exe".into(), size: None }));
        for file in ["", "../x", "..", "a/b", r"a\b", "https://evil/x", "a?b", "a#b", "a%2fb"] {
            let (text, key) = signed("windows", "0.2.0", &hash, file);
            assert_eq!(parse_manifest(&text, "windows", &key), None, "file {file}");
        }
        for sha256 in [String::new(), "abc".into(), "g".repeat(64), "a".repeat(65)] {
            let (text, key) = signed("windows", "0.2.0", &sha256, "x");
            assert_eq!(parse_manifest(&text, "windows", &key), None, "sha256 {sha256}");
        }
        assert_eq!(parse_manifest(&ok.replace("0.2.0", "0.2"), "windows", &key), None);
        assert_eq!(parse_manifest("<html>captive portal</html>", "windows", &key), None);
    }

    #[test]
    fn only_a_manifest_signed_for_this_os_by_this_key_passes() {
        let (text, key) = signed("windows", "0.2.0", &"a".repeat(64), "screen-share.exe");
        let offer = Offer { version: Version(0, 2, 0), sha256: "a".repeat(64), file: "screen-share.exe".into(), size: None };
        assert_eq!(parse_manifest(&text, "windows", &key), Some(offer.clone()));
        assert_eq!(parse_manifest(&text, "macos", &key), None, "another OS's manifest");
        let (_, other) = signed("windows", "0.2.0", &"a".repeat(64), "screen-share.exe");
        assert_eq!(parse_manifest(&text, "windows", &other), None, "another key");
        for (from, to) in [("0.2.0", "0.2.1"), ("screen-share.exe", "screen-share2.exe"), (&"a".repeat(64)[..], &"b".repeat(64)[..])] {
            assert_eq!(parse_manifest(&text.replace(from, to), "windows", &key), None, "{from} changed");
        }
        let unsigned = format!(r#"{{ "version": "0.2.0", "sha256": "{}", "file": "screen-share.exe" }}"#, "a".repeat(64));
        assert_eq!(parse_manifest(&unsigned, "windows", &key), None, "no signature");
        let signature = text.rsplit('"').nth(1).unwrap().to_string();
        for bad in ["", "zz", &signature[..126], &format!("{signature}00")] {
            assert_eq!(parse_manifest(&text.replace(&signature, bad), "windows", &key), None, "signature {bad:?}");
        }
        let (upper, key) = signed("windows", "0.2.0", &"A".repeat(64), "screen-share.exe");
        assert_eq!(parse_manifest(&upper, "windows", &key), Some(offer), "uppercase hash in the JSON, signed lowercase");
    }

    #[test]
    fn the_size_is_optional_unsigned_and_unknown_fields_are_ignored() {
        let (text, key) = signed("windows", "0.2.0", &"a".repeat(64), "screen-share.exe");
        let with = |extra: &str| text.replace(r#""signature""#, &format!(r#"{extra}, "signature""#));
        let size = |text: &str| parse_manifest(text, "windows", &key).map(|o| o.size);
        assert_eq!(size(&text), Some(None), "a manifest from before the field");
        assert_eq!(size(&with(r#""size": 240900000"#)), Some(Some(240_900_000)), "signed without it, still verifies");
        assert_eq!(size(&with(r#""size": 0"#)), Some(None), "no total from a zero");
        assert_eq!(size(&with(r#""size": -5"#)), None, "not a size: not a manifest");
        assert_eq!(size(&with(r#""later": [1, 2]"#)), Some(None), "a field this app doesn't know");
    }

    #[test]
    fn a_manifest_from_sign_manifest_mjs_verifies() {
        let text = include_str!("../tests/fixtures/manifest-signed.json");
        let key = include_str!("../tests/fixtures/manifest-signed.key").trim();
        assert_eq!(parse_manifest(text, "windows", key), Some(Offer { version: Version(0, 2, 0), sha256: "a".repeat(64), file: "screen-share.exe".into(), size: None }));
    }

    #[test]
    fn the_embedded_key_is_32_bytes_of_hex() {
        assert_eq!(unhex(UPDATE_KEY).map(|k| k.len()), Some(32));
    }

    #[test]
    fn download_line_fills_a_cell_every_5_percent() {
        assert_eq!(download_line("0.2.0", 0), format!("Downloading 0.2.0…  {}  0%", "░".repeat(20)));
        assert_eq!(download_line("0.2.0", 42), format!("Downloading 0.2.0…  {}{}  42%", "█".repeat(8), "░".repeat(12)));
        assert_eq!(download_line("0.2.0", 100), format!("Downloading 0.2.0…  {}  100%", "█".repeat(20)));
    }

    #[test]
    fn answers() {
        for yes in ["\n", "", "y\n", "Y\r\n", "yes\n", " YES \n"] {
            assert!(answer(Some(yes)), "{yes:?}");
        }
        for no in ["n\n", "no\n", "nope\n", "devinvitedevinvitedevinvit\n"] {
            assert!(!answer(Some(no)), "{no:?}");
        }
        assert!(!answer(None), "EOF or a read error is no: nobody pressed Enter");
    }

    #[test]
    fn paths_and_cleanup() {
        let dir = scratch("cleanup");
        let exe = dir.join("screen-share.exe");
        assert_eq!(old_path(&exe), dir.join("screen-share.exe.old"));
        assert_eq!(new_path(&exe, 42), dir.join("screen-share.exe.42.new"));
        for name in ["screen-share.exe", "screen-share.exe.old", "screen-share.exe.42.new", "screen-share.exe.7.new", "screen-share.exe.x.new", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        cleanup(&exe);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "screen-share.exe", "screen-share.exe.x.new"]);
        cleanup(&dir.join("missing").join("screen-share.exe")); // a folder it cannot read is no error
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_right_hash_writes_the_file() {
        let body: Vec<u8> = (0..1_000_000u32).map(|i| i as u8).collect();
        let base = serve("200 OK", body.clone(), true, false, None).await;
        let dir = scratch("right");
        let dest = dir.join("a.exe.1.new");
        let mut shown = Vec::new();
        download(&client(), &format!("{base}/download/a.exe"), &dest, &sha(&body), None, |p| shown.push(p)).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert_eq!(shown.last(), Some(&100));
        assert!(shown.windows(2).all(|w| w[0] < w[1]) && shown.iter().any(|p| p % 10 != 0), "{shown:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_decodes_zstd_and_reports_progress_against_the_manifest_size() {
        let body: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
        let encoded = zstd::stream::encode_all(&body[..], 3).unwrap();
        assert!(encoded.len() < body.len() / 2, "the body must compress for the test to mean anything");
        let base = serve("200 OK", encoded, true, false, Some("zstd")).await;
        let dir = scratch("zstd");
        let dest = dir.join("a.exe.1.new");
        let mut shown = Vec::new();
        // reqwest drops the compressed Content-Length: only `size` gives a total.
        download(&client(), &format!("{base}/download/a.exe"), &dest, &sha(&body), Some(body.len() as u64), |p| shown.push(p)).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body, "the file on disk is the decoded exe");
        assert_eq!(shown.last(), Some(&100));
        assert!(shown.windows(2).all(|w| w[0] < w[1]) && shown.len() > 20, "{shown:?}");
        let mut none = Vec::new();
        download(&client(), &format!("{base}/download/a.exe"), &dest, &sha(&body), None, |p| none.push(p)).await.unwrap();
        assert!(none.is_empty(), "decoded and no manifest size: no total, no percentage");
        let e = download(&client(), &format!("{base}/download/a.exe"), &dest, &sha(b"other"), Some(body.len() as u64), |_| {}).await.unwrap_err();
        assert_eq!(e, "checksum mismatch", "the hash is of the decoded bytes");
        assert!(!dest.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_without_content_length_works() {
        let body = b"no length here".to_vec();
        let base = serve("200 OK", body.clone(), false, false, None).await;
        let dir = scratch("nolength");
        let dest = dir.join("a.exe.1.new");
        let mut shown = Vec::new();
        download(&client(), &format!("{base}/x"), &dest, &sha(&body), None, |p| shown.push(p)).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert!(shown.is_empty(), "no total, no percentage");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_wrong_hash_leaves_nothing() {
        let base = serve("200 OK", b"tampered".to_vec(), true, false, None).await;
        let dir = scratch("wrong");
        let dest = dir.join("a.exe.1.new");
        let e = download(&client(), &format!("{base}/x"), &dest, &sha(b"original"), None, |_| {}).await.unwrap_err();
        assert_eq!(e, "checksum mismatch");
        assert!(!dest.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_404_is_an_error() {
        let base = serve("404 Not Found", b"nope".to_vec(), true, false, None).await;
        let dir = scratch("404");
        let dest = dir.join("a.exe.1.new");
        assert_eq!(download(&client(), &format!("{base}/x"), &dest, &sha(b"nope"), None, |_| {}).await.unwrap_err(), "HTTP 404");
        assert!(!dest.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_stalled_read_fails() {
        let body = vec![7u8; 100_000];
        let base = serve("200 OK", body.clone(), true, true, None).await;
        let dir = scratch("stall");
        let dest = dir.join("a.exe.1.new");
        let quick = reqwest::Client::builder().read_timeout(Duration::from_millis(300)).build().unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), download(&quick, &format!("{base}/x"), &dest, &sha(&body), None, |_| {})).await;
        assert!(result.expect("the read timeout ends it, not the test's").is_err());
        assert!(!dest.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn download_into_a_missing_folder_fails() {
        let base = serve("200 OK", b"bytes".to_vec(), true, false, None).await;
        let dest = std::env::temp_dir().join("screen-share-update-no-such-folder").join("a.exe.1.new");
        assert!(download(&client(), &format!("{base}/x"), &dest, &sha(b"bytes"), None, |_| {}).await.is_err());
    }

    #[tokio::test]
    async fn check_offers_only_a_newer_valid_manifest() {
        let (manifest, key) = signed("windows", "0.2.0", &"a".repeat(64), "screen-share.exe");
        let base = serve("200 OK", manifest.clone().into_bytes(), true, false, None).await;
        let offer = check(&client(), &base, "windows", Version(0, 1, 0), &key).await.expect("newer");
        assert_eq!(offer.version, Version(0, 2, 0));
        assert_eq!(check(&client(), &base, "windows", Version(0, 2, 0), &key).await, None, "same version");
        assert_eq!(check(&client(), &base, "windows", Version(0, 3, 0), &key).await, None, "older on the server");
        assert_eq!(check(&client(), &base, "macos", Version(0, 1, 0), &key).await, None, "signed for another OS");
        let html = serve("200 OK", b"<html>Sign in to Wi-Fi</html>".to_vec(), true, false, None).await;
        assert_eq!(check(&client(), &html, "windows", Version(0, 1, 0), &key).await, None);
        let missing = serve("404 Not Found", manifest.into_bytes(), true, false, None).await;
        assert_eq!(check(&client(), &missing, "windows", Version(0, 1, 0), &key).await, None);
        assert_eq!(check(&client(), "http://127.0.0.1:9", "windows", Version(0, 1, 0), &key).await, None, "nothing listening");
    }
}
