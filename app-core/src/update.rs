//! Auto-update (spec 2026-10-07-auto-update-design.md, 4; issue #37, ADR 0004): the OS-neutral
//! part. At launch the App reads the Update manifest on this repo's `updates` branch (issue #64), checks
//! its Ed25519 signature, downloads the Release zip it names from its GitHub release, checks its SHA-256, takes the App,
//! `ffmpeg.exe` and `mediamtx.exe` out of it and swaps all three (`swap`), rolling every one back
//! when one fails. The version, the manifest's OS, restarting, and what the Broadcaster sees come
//! from `P: Platform`.
use crate::platform::{Platform, Ui};
use crate::siblings;
use serde::Deserialize;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// This repo's `updates` branch, which holds the Update manifest (issue #64), and its GitHub releases,
/// which carry the Release zips: the only places the App reads updates from (ADR 0004).
pub const MANIFESTS: &str = "https://raw.githubusercontent.com/RafaelHGOliveira/live6ix-open/updates";
pub const RELEASES: &str = "https://github.com/RafaelHGOliveira/live6ix-open/releases";
pub const DOWNLOAD_PAGE: &str = "https://github.com/RafaelHGOliveira/live6ix-open/releases/latest";
/// A placeholder: a key made for the snapshot of live6ix whose private half was thrown away, so no
/// manifest verifies with it. A release build refuses it (below).
pub const PLACEHOLDER_KEY: &str = "ef81f8e78e0229bf61371baf66e5f4bb6fad6763e854f9d17d29a05bfcceefa7";
/// The Ed25519 public key, in hex, that Update manifests are signed with: made only for Live6ix
/// Local, its private half on Rafael's PC alone (ADR 0004). `LIVE6IX_UPDATE_KEY` at build time
/// replaces it (the release procedure's dry run with a test key).
pub const UPDATE_KEY: &str = match option_env!("LIVE6IX_UPDATE_KEY") {
    Some(key) => key,
    None => "a5d958523040656cba23f150d130850d273709f8b254b666f0b6d0b89ac241bd",
};
/// A release build stops here while UPDATE_KEY is the placeholder or not 32 bytes of hex.
#[cfg(not(debug_assertions))]
const _: () = assert!(
    key_ships(UPDATE_KEY),
    "UPDATE_KEY is the placeholder (or not 64 hex digits): a release build needs the real Live6ix Local update key (#40), or LIVE6IX_UPDATE_KEY=<public key in hex> for a dry run"
);

/// Whether a release build may ship `key`: 64 hex digits, and not the placeholder.
pub const fn key_ships(key: &str) -> bool {
    let (k, p) = (key.as_bytes(), PLACEHOLDER_KEY.as_bytes());
    if k.len() != 64 {
        return false;
    }
    let (mut i, mut same) = (0, true);
    while i < 64 {
        if !k[i].is_ascii_hexdigit() {
            return false;
        }
        same &= k[i].eq_ignore_ascii_case(&p[i]);
        i += 1;
    }
    !same
}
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
    /// The Release zip's, lowercase hex.
    pub sha256: String,
    /// The Release zip's bare file name, an asset of the release `v<version>`.
    pub file: String,
    /// The zip's bytes, when the manifest says: the progress bar's total once the server sends the file compressed
    /// (reqwest then drops Content-Length). Not signed: a tampered size only skews the bar, the sha256 still decides.
    pub size: Option<u64>,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    sha256: String,
    file: String,
    /// Absent in a manifest from before it existed. Not part of `signed_message`.
    size: Option<u64>,
    signature: String,
}

/// What the manifest's signature covers: the OS too, so one platform's manifest never passes for another's.
/// `file` and `sha256` are the Release zip's.
pub fn signed_message(os: &str, version: &str, file: &str, sha256: &str) -> String {
    format!("screen-share-update\n{os}\n{version}\n{file}\n{sha256}")
}

/// The Update manifest, `version-<os>.json`; None for anything that is not a valid manifest signed for
/// `os` by `key`.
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

/// The Update manifest under `base` (MANIFESTS), which `release.mjs announce` commits once its zip
/// is public.
pub fn manifest_url(base: &str, os: &str) -> String {
    format!("{base}/version-{os}.json")
}

/// The Release zip `offer` names, on its own release `v<version>`.
pub fn zip_url(base: &str, offer: &Offer) -> String {
    format!("{base}/download/v{}/{}", offer.version, offer.file)
}

/// A newer, valid manifest on the server; None for anything else (spec 4.2: failures are silent).
pub async fn check(client: &reqwest::Client, base: &str, os: &str, current: Version, key: &str) -> Option<Offer> {
    let response = client.get(manifest_url(base, os)).timeout(CHECK_TIMEOUT).send().await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let offer = parse_manifest(&response.text().await.ok()?, os, key)?;
    (offer.version > current).then_some(offer)
}

/// An update that failed and changed nothing.
pub fn failed_text(error: &str) -> String {
    format!("Couldn't update ({error}). Download it at {DOWNLOAD_PAGE}")
}

/// An update swapped in whose restart failed.
pub fn no_restart_text(available: &str, error: &str) -> String {
    format!("Updated to {available} but couldn't restart ({error}). Open the app again.")
}

/// The update notice, on the Card and in a terminal.
pub fn ready_text(current: &str, available: &str) -> String {
    format!("A new version is ready: {available} (you have {current}).")
}

/// `[Y/n]`: a line that is empty, y or yes is yes; anything else is no, and so are EOF and a read
/// error (None): nobody pressed Enter.
pub fn answer(line: Option<&str>) -> bool {
    matches!(line.map(|l| l.trim().to_ascii_lowercase()).as_deref(), Some("" | "y" | "yes"))
}

/// Consent in a terminal (spec 4.3), told through `ui`. Blocking: call through spawn_blocking.
pub fn ask_in_terminal(ui: &dyn Ui, current: &str, available: &str) -> bool {
    let offer = ready_text(current, available);
    if std::env::var("SCREEN_SHARE_UPDATE").as_deref() == Ok("yes") {
        ui.step(&offer);
        return true;
    }
    let stdin = std::io::stdin();
    // Piped, redirected, an agent: never asked, and the prompt would eat a line meant for stdin's commands.
    if !stdin.is_terminal() {
        ui.warn(&format!("{offer} Download it at {DOWNLOAD_PAGE}"));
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

/// The Release zip's download, one per process, beside the exe.
pub fn zip_path(exe: &Path, pid: u32) -> PathBuf {
    with_suffix(exe, &format!(".{pid}.zip"))
}

/// `<exe>.old` and every `<exe>.<pid>.new` and `<exe>.<pid>.zip` left by an earlier run. A file
/// still in use stays and goes next open. A `.old` whose `exe` is gone (a rollback whose own rename
/// failed) goes back to its place instead: it is the only copy left.
pub fn cleanup(exe: &Path) {
    let old = old_path(exe);
    let gone = std::fs::symlink_metadata(exe).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if gone && old.exists() {
        let _ = std::fs::rename(&old, exe);
    } else {
        let _ = std::fs::remove_file(&old);
    }
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else { return };
    let prefix = format!("{}.", name.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let pid = file.strip_prefix(&prefix).and_then(|rest| rest.strip_suffix(".new").or_else(|| rest.strip_suffix(".zip")));
        if pid.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One file of the update: `new` goes in at `target`, and `target` aside to its `.old`.
#[derive(Debug, Clone, PartialEq)]
pub struct Swap {
    pub target: PathBuf,
    pub new: PathBuf,
}

/// The App's entry in the Release zip up to 0.6.1, and the name it takes after (#68). `stage` takes
/// whichever the zip carries into the running exe, which keeps its own file name, so a zip that
/// switches names strands no App.
const EXE: &str = "Live6ix.exe";
const NEXT_EXE: &str = "live6ix-open.exe";

/// What the update replaces: the running exe and its two siblings (ADR 0002), each with the zip
/// entry it comes from and where it is staged (`new_path`).
pub fn swaps(exe: &Path, pid: u32) -> Vec<(&'static str, Swap)> {
    let dir = exe.parent().unwrap_or(Path::new(""));
    [(EXE, exe.to_path_buf()), (siblings::FFMPEG, dir.join(siblings::FFMPEG)), (siblings::MEDIAMTX, dir.join(siblings::MEDIAMTX))]
        .into_iter()
        .map(|(entry, target)| (entry, Swap { new: new_path(&target, pid), target }))
        .collect()
}

/// Each target to its `.old` (Windows renames a running exe but won't overwrite it), then its new
/// file into its place. When any rename fails, every file already swapped goes back (the new one to
/// its staged path, the `.old` to its place) and the error is `Untouched`.
pub fn swap(files: &[Swap]) -> Result<(), Failed> {
    for (i, file) in files.iter().enumerate() {
        let old = old_path(&file.target);
        let step = std::fs::rename(&file.target, &old).and_then(|()| {
            std::fs::rename(&file.new, &file.target).inspect_err(|_| {
                let _ = std::fs::rename(&old, &file.target);
            })
        });
        if let Err(e) = step {
            let mut back = Vec::new();
            for done in files[..i].iter().rev() {
                if let Err(e) = std::fs::rename(&done.target, &done.new).and_then(|()| std::fs::rename(old_path(&done.target), &done.target)) {
                    back.push(format!("{}: {e}", done.target.display()));
                }
            }
            let what = format!("{}: {e}", file.target.display());
            return Err(Failed::Untouched(if back.is_empty() { what } else { format!("{what}; couldn't put back {}", back.join(", ")) }));
        }
    }
    Ok(())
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
/// known: the response's Content-Length, else `size` (the zip's bytes from the manifest; the client decodes gzip and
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
/// update does not return (the process exits). Release builds only.
/// `manifests` (MANIFESTS) serves the manifest, `releases` (RELEASES) the zips.
pub async fn run<P: Platform>(manifests: &str, releases: &str) {
    if cfg!(debug_assertions) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    update::<P>(&client(), manifests, releases, &P::update_target(&exe), std::env::var(UPDATED_FROM).ok(), UPDATE_KEY).await;
}

/// `run` for the exe at `exe`. `updated_from` (UPDATED_FROM): this process is the restart into an
/// update, which says so and checks nothing: one update per launch (spec 4.4).
pub async fn update<P: Platform>(client: &reqwest::Client, manifests: &str, releases: &str, exe: &Path, updated_from: Option<String>, key: &str) {
    let pid = std::process::id();
    for (_, file) in swaps(exe, pid) {
        cleanup(&file.target);
    }
    let ui = P::ui();
    if let Some(from) = updated_from {
        return ui.step(&format!("Updated from {from} to {}", P::VERSION));
    }
    let current = Version::parse(P::VERSION).expect("the crate version is MAJOR.MINOR.PATCH");
    let Some(offer) = check(client, manifests, P::OS, current, key).await else { return };
    let available = offer.version.to_string();
    let asked = available.clone();
    let yes = tokio::task::spawn_blocking(move || P::ui().ask_update(P::VERSION, &asked)).await.unwrap_or(false);
    if !yes {
        return;
    }
    ui.step(&format!("Downloading {available}…"));
    let progress = |percent: u8| ui.download(&available, percent);
    let files = match stage(client, releases, &offer, exe, pid, progress).await {
        Ok(files) => files,
        Err(e) => return ui.warn(&failed_text(&e)),
    };
    match P::apply_update(exe, &files) {
        Failed::Untouched(e) => {
            // The staged files go, and a `.old` a failed rollback left goes back to its place.
            for file in &files {
                cleanup(&file.target);
            }
            ui.warn(&failed_text(&e));
        }
        Failed::Swapped(e) => ui.warn(&no_restart_text(&available, &e)),
    }
}

/// Downloads the Release zip `offer` names beside `exe`, checks its SHA-256, and stages the App and
/// its two siblings from it (`swaps`). The zip is deleted either way; on an error nothing stays.
pub async fn stage(client: &reqwest::Client, base: &str, offer: &Offer, exe: &Path, pid: u32, progress: impl FnMut(u8)) -> Result<Vec<Swap>, String> {
    let zip = zip_path(exe, pid);
    download(client, &zip_url(base, offer), &zip, &offer.sha256, offer.size, progress).await?;
    let files = swaps(exe, pid);
    let mut wanted: Vec<(&str, PathBuf)> = files.iter().map(|(entry, file)| (*entry, file.new.clone())).collect();
    if crate::unzip::has(&zip, NEXT_EXE) {
        wanted[0].0 = NEXT_EXE;
    }
    let extracted = crate::unzip::extract(&zip, &wanted);
    let _ = std::fs::remove_file(&zip);
    extracted.map(|()| files.into_iter().map(|(_, file)| file).collect())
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
        assert_eq!(parse_manifest(&text, "linux", &key), None, "another OS's manifest");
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

    /// The round trip of issue #39: tests/fixtures/manifest-signed.json is scripts/release.mjs's
    /// `signManifest` with a throwaway key (only its public half, manifest-signed.key, was kept), as
    /// server/test/release.test.js says.
    #[test]
    fn a_manifest_from_release_mjs_verifies() {
        let text = include_str!("../tests/fixtures/manifest-signed.json");
        let key = include_str!("../tests/fixtures/manifest-signed.key").trim();
        assert_eq!(parse_manifest(text, "windows", key), Some(Offer { version: Version(0, 2, 0), sha256: "a".repeat(64), file: "Live6ix-0.2.0.zip".into(), size: Some(123_456) }));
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
        for no in ["n\n", "no\n", "nope\n", "{\"type\":\"start\"}\n"] {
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
        assert_eq!(check(&client(), &base, "linux", Version(0, 1, 0), &key).await, None, "signed for another OS");
        let html = serve("200 OK", b"<html>Sign in to Wi-Fi</html>".to_vec(), true, false, None).await;
        assert_eq!(check(&client(), &html, "windows", Version(0, 1, 0), &key).await, None);
        let missing = serve("404 Not Found", manifest.into_bytes(), true, false, None).await;
        assert_eq!(check(&client(), &missing, "windows", Version(0, 1, 0), &key).await, None);
        assert_eq!(check(&client(), "http://127.0.0.1:9", "windows", Version(0, 1, 0), &key).await, None, "nothing listening");
    }

    #[test]
    fn a_release_build_ships_only_a_real_key() {
        assert!(!key_ships(PLACEHOLDER_KEY), "the placeholder");
        assert!(!key_ships(&PLACEHOLDER_KEY.to_ascii_uppercase()), "the placeholder in capitals");
        assert!(key_ships(&"ab".repeat(32)));
        for bad in ["", "ab", &"ab".repeat(33), &"zz".repeat(32)] {
            assert!(!key_ships(bad), "{bad}");
        }
        if option_env!("LIVE6IX_UPDATE_KEY").is_none() {
            assert!(key_ships(UPDATE_KEY), "the shipped update key is valid and not the placeholder");
        }
    }

    #[test]
    fn updates_come_from_this_repo_s_github_releases_only() {
        assert_eq!(manifest_url(MANIFESTS, "windows"), "https://raw.githubusercontent.com/RafaelHGOliveira/live6ix-open/updates/version-windows.json");
        let offer = Offer { version: Version(0, 6, 0), sha256: "a".repeat(64), file: "Live6ix-0.6.0.zip".into(), size: None };
        assert_eq!(zip_url(RELEASES, &offer), "https://github.com/RafaelHGOliveira/live6ix-open/releases/download/v0.6.0/Live6ix-0.6.0.zip");
        assert!(DOWNLOAD_PAGE.starts_with(RELEASES));
    }

    #[test]
    fn the_notice_says_a_new_version_is_ready() {
        assert_eq!(ready_text("0.5.3", "0.6.0"), "A new version is ready: 0.6.0 (you have 0.5.3).");
    }

    /// The App and its siblings in a fresh folder with "old <name>", and each staged as "new <name>".
    fn installed(name: &str) -> (PathBuf, PathBuf, Vec<Swap>) {
        let dir = scratch(name);
        let exe = dir.join("Live6ix.exe");
        let files: Vec<Swap> = swaps(&exe, 42).into_iter().map(|(_, s)| s).collect();
        for f in &files {
            let n = f.target.file_name().unwrap().to_string_lossy().into_owned();
            std::fs::write(&f.target, format!("old {n}")).unwrap();
            std::fs::write(&f.new, format!("new {n}")).unwrap();
        }
        (dir, exe, files)
    }

    fn text(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap_or_else(|_| "(none)".into())
    }

    #[test]
    fn the_update_replaces_the_app_and_both_siblings() {
        let dir = scratch("swaps");
        let exe = dir.join("Live6ix (1).exe");
        let files = swaps(&exe, 42);
        let names: Vec<(&str, PathBuf, PathBuf)> = files.into_iter().map(|(e, s)| (e, s.target, s.new)).collect();
        assert_eq!(names, [
            ("Live6ix.exe", exe.clone(), dir.join("Live6ix (1).exe.42.new")),
            ("ffmpeg.exe", dir.join("ffmpeg.exe"), dir.join("ffmpeg.exe.42.new")),
            ("mediamtx.exe", dir.join("mediamtx.exe"), dir.join("mediamtx.exe.42.new")),
        ], "the running exe keeps its name; the zip's Live6ix.exe goes there");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn swap_puts_all_three_new_files_in_and_the_old_ones_aside() {
        let (dir, _, files) = installed("swap3");
        swap(&files).unwrap();
        for f in &files {
            let n = f.target.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!((text(&f.target), text(&old_path(&f.target))), (format!("new {n}"), format!("old {n}")));
            assert!(!f.new.exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_rename_rolls_every_file_back() {
        // The last one's staged file is gone (another instance's cleanup, a full disk): its rename fails.
        let (dir, _, files) = installed("rollback3");
        std::fs::remove_file(&files[2].new).unwrap();
        let Err(Failed::Untouched(e)) = swap(&files) else { panic!("not rolled back") };
        assert!(e.contains("mediamtx.exe"), "{e}");
        for f in &files {
            let n = f.target.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(text(&f.target), format!("old {n}"), "{n} back in place");
            assert!(!old_path(&f.target).exists(), "{n}: no .old left");
        }
        assert_eq!((text(&files[0].new), text(&files[1].new)), ("new Live6ix.exe".into(), "new ffmpeg.exe".into()), "staged again, for cleanup");
        // The middle one fails: the first goes back, the last was never touched.
        let (dir2, _, files) = installed("rollback-middle");
        std::fs::remove_file(&files[1].target).unwrap();
        assert!(matches!(swap(&files), Err(Failed::Untouched(_))));
        assert_eq!((text(&files[0].target), text(&files[2].target)), ("old Live6ix.exe".into(), "old mediamtx.exe".into()));
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&dir2).unwrap();
    }

    #[test]
    fn cleanup_puts_back_a_old_whose_file_is_gone() {
        // A rollback whose own rename failed: ffmpeg.exe only at its .old, its staged file still there.
        let (dir, _, files) = installed("put-back");
        std::fs::rename(&files[1].target, old_path(&files[1].target)).unwrap();
        cleanup(&files[1].target);
        assert_eq!(text(&files[1].target), "old ffmpeg.exe");
        assert!(!old_path(&files[1].target).exists() && !files[1].new.exists());
        // Beside its file, a .old is only stale and goes.
        std::fs::write(old_path(&files[2].target), "stale").unwrap();
        cleanup(&files[2].target);
        assert_eq!(text(&files[2].target), "old mediamtx.exe");
        assert!(!old_path(&files[2].target).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cleanup_takes_a_zip_left_by_an_earlier_run() {
        let dir = scratch("zip-cleanup");
        let exe = dir.join("Live6ix.exe");
        std::fs::write(zip_path(&exe, 7), b"half a zip").unwrap();
        std::fs::write(dir.join("Live6ix.exe.notes.zip"), b"not ours").unwrap();
        cleanup(&exe);
        assert!(!zip_path(&exe, 7).exists());
        assert!(dir.join("Live6ix.exe.notes.zip").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn release_zip() -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release.zip")).unwrap()
    }

    fn offer_for(zip: &[u8]) -> Offer {
        Offer { version: Version(0, 2, 0), sha256: sha(zip), file: "Live6ix-0.2.0.zip".into(), size: None }
    }

    /// Nothing of the update left in `dir` but `keep`.
    fn only(dir: &Path, keep: &[&str]) {
        let mut left: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut keep: Vec<String> = keep.iter().map(|s| s.to_string()).collect();
        keep.sort();
        assert_eq!(left, keep);
    }

    #[tokio::test]
    async fn stage_downloads_the_zip_checks_it_and_takes_the_three_exes_out() {
        let zip = release_zip();
        let base = serve("200 OK", zip.clone(), true, false, None).await;
        let dir = scratch("stage");
        let exe = dir.join("Live6ix.exe");
        let files = stage(&client(), &base, &offer_for(&zip), &exe, 42, |_| {}).await.unwrap();
        assert_eq!(files.iter().map(|f| f.new.clone()).collect::<Vec<_>>(), [dir.join("Live6ix.exe.42.new"), dir.join("ffmpeg.exe.42.new"), dir.join("mediamtx.exe.42.new")]);
        assert_eq!(text(&files[1].new), "ffmpeg.exe of the fixture\n");
        assert_eq!(text(&files[2].new), "mediamtx.exe of the fixture\n");
        assert_eq!(text(&files[0].new), "Live6ix.exe of the fixture\n".repeat(100));
        only(&dir, &["Live6ix.exe.42.new", "ffmpeg.exe.42.new", "mediamtx.exe.42.new"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn stage_takes_a_renamed_exe_into_the_running_one() {
        let zip = crate::unzip::tests::zip_of(&[("live6ix-open.exe", b"renamed"), ("ffmpeg.exe", b"f"), ("mediamtx.exe", b"m")]);
        let base = serve("200 OK", zip.clone(), true, false, None).await;
        let dir = scratch("stage-renamed");
        let exe = dir.join("Live6ix.exe");
        let files = stage(&client(), &base, &offer_for(&zip), &exe, 42, |_| {}).await.unwrap();
        assert_eq!(files[0].target, exe, "the running exe keeps its name");
        assert_eq!(text(&files[0].new), "renamed");
        only(&dir, &["Live6ix.exe.42.new", "ffmpeg.exe.42.new", "mediamtx.exe.42.new"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn stage_refuses_a_zip_with_the_wrong_hash() {
        let zip = release_zip();
        let base = serve("200 OK", zip.clone(), true, false, None).await;
        let dir = scratch("stage-hash");
        let mut offer = offer_for(&zip);
        offer.sha256 = sha(b"another zip");
        assert_eq!(stage(&client(), &base, &offer, &dir.join("Live6ix.exe"), 42, |_| {}).await.unwrap_err(), "checksum mismatch");
        only(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn stage_refuses_a_truncated_download() {
        let zip = release_zip();
        let base = serve_truncated(zip.clone()).await;
        let dir = scratch("stage-truncated");
        assert!(stage(&client(), &base, &offer_for(&zip), &dir.join("Live6ix.exe"), 42, |_| {}).await.is_err());
        only(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn stage_refuses_a_zip_without_one_of_the_exes() {
        // The fixture with mediamtx.exe's name changed in both headers: signed and hashed, but incomplete.
        let zip: Vec<u8> = {
            let mut z = release_zip();
            while let Some(at) = z.windows(12).position(|w| w == b"mediamtx.exe") {
                z[at..at + 12].copy_from_slice(b"mediamtx.txt");
            }
            z
        };
        let base = serve("200 OK", zip.clone(), true, false, None).await;
        let dir = scratch("stage-incomplete");
        assert_eq!(stage(&client(), &base, &offer_for(&zip), &dir.join("Live6ix.exe"), 42, |_| {}).await.unwrap_err(), "mediamtx.exe is not in the zip");
        only(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The headers with the whole body's Content-Length, half the body, then the connection closed.
    async fn serve_truncated(body: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                let _ = socket.write_all(&body[..body.len() / 2]).await;
            }
        });
        base
    }

    /// A server that answers every request with `body` and counts them.
    async fn counting(body: Vec<u8>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (base, count)
    }

    #[tokio::test]
    async fn the_restarted_process_checks_nothing_and_a_fresh_one_asks() {
        use crate::platform::testing::{TestPlatform, TEST_UI};
        use std::sync::atomic::Ordering;
        let (manifest, key) = signed("test", "8.0.0", &"a".repeat(64), "Live6ix-8.0.0.zip");
        let (base, requests) = counting(manifest.into_bytes()).await;
        let dir = scratch("once");
        let exe = dir.join("Live6ix.exe");
        update::<TestPlatform>(&client(), &base, &base, &exe, Some("7.6.0".into()), &key).await;
        assert_eq!(requests.load(Ordering::SeqCst), 0, "no check after the restart");
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l == "step: Updated from 7.6.0 to 7.7.7"));
        update::<TestPlatform>(&client(), &base, &base, &exe, None, &key).await;
        assert_eq!(requests.load(Ordering::SeqCst), 1, "a fresh launch reads the manifest");
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l == "ask_update: 7.7.7 8.0.0"), "and asks (the test UI says no)");
        only(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
