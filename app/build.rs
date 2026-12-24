use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    // The exe's own icon (Explorer, shortcuts); the window's comes from `icon` in app-core/ui/main.slint.
    println!("cargo::rerun-if-changed=assets/livesix.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/livesix.ico");
        // A release build runs elevated, for FFmpeg's REALTIME GPU class (src/priority.rs, ADR 0009);
        // builds with debug assertions stay asInvoker so agents and the e2e can start them.
        if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
            res.set_manifest(ELEVATED);
        }
        res.compile().expect("assets/livesix.ico");
    }
    bundle();
}

/// The `ffmpeg.exe` a release build carries (issue #77, src/bundled.rs): with LIVE6IX_EMBED_FFMPEG
/// naming the `ffmpeg.exe` of the ffmpeg-exe artifact, beside its LICENSE.txt, a release build
/// checks both against app/ffmpeg/ffmpeg.exe.sha256 and app/ffmpeg/LICENSE.txt (refusing any other), and deflates it and
/// the notices that go with it into OUT_DIR, which `bundled::BUNDLE` includes. Without it, or in a
/// debug build, nothing is embedded: FFmpeg is SCREEN_SHARE_FFMPEG or the sibling `ffmpeg.exe`. A
/// release goes out only with it embedded (scripts/release.mjs checks the exe for the pin).
fn bundle() {
    println!("cargo::rerun-if-env-changed=LIVE6IX_EMBED_FFMPEG");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ffmpeg = std::env::var_os("LIVE6IX_EMBED_FFMPEG").map(PathBuf::from);
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let code = match ffmpeg {
        Some(ffmpeg) if release => embed(&ffmpeg, &out),
        Some(_) => {
            println!("cargo::warning=LIVE6IX_EMBED_FFMPEG is ignored outside a release build: nothing embedded");
            "None".to_string()
        }
        None => "None".to_string(),
    };
    std::fs::write(out.join("bundled.rs"), format!("pub const BUNDLE: Option<Bundle> = {code};\n")).unwrap();
}

/// The `Some(Bundle { .. })` that includes what it deflated into `out`.
fn embed(ffmpeg: &Path, out: &Path) -> String {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("..");
    let pins = manifest.join("ffmpeg");
    for path in [ffmpeg.to_path_buf(), license_of(ffmpeg), pins.join("LICENSE.txt"), pins.join("ffmpeg.exe.sha256"), pins.join("ffmpeg-source.tar.sha256"), pins.join("release.txt")] {
        println!("cargo::rerun-if-changed={}", path.display());
    }
    let bytes = std::fs::read(ffmpeg).unwrap_or_else(|e| panic!("LIVE6IX_EMBED_FFMPEG {}: {e}", ffmpeg.display()));
    let sha256 = hex(ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref());
    let pinned = pin(&pins.join("ffmpeg.exe.sha256"));
    assert_eq!(sha256, pinned, "LIVE6IX_EMBED_FFMPEG {} is not the ffmpeg.exe pinned in app/ffmpeg/ffmpeg.exe.sha256: not embedding it", ffmpeg.display());
    let source = pin(&pins.join("ffmpeg-source.tar.sha256"));
    assert!(source.len() == 64 && source.bytes().all(|b| b.is_ascii_hexdigit()), "app/ffmpeg/ffmpeg-source.tar.sha256 is not a SHA-256: pin the tar of the FFmpeg run first (docs/release.md, step 2)");
    let version = std::fs::read_to_string(pins.join("release.txt")).unwrap().trim().to_string();
    let license = std::fs::read(license_of(ffmpeg)).unwrap_or_else(|e| panic!("FFmpeg's LICENSE.txt, beside LIVE6IX_EMBED_FFMPEG ({}): {e}", license_of(ffmpeg).display()));
    assert!(license == std::fs::read(pins.join("LICENSE.txt")).unwrap(), "{} is not app/ffmpeg/LICENSE.txt: not embedding it (a new FFmpeg build that changes it changes both, docs/release.md, step 2)", license_of(ffmpeg).display());
    let mut notices = Vec::new();
    for name in ["LICENSE.md", "ADDITIONAL-PERMISSION.md", "THIRD-PARTY-NOTICES.md"] {
        println!("cargo::rerun-if-changed={}", root.join(name).display());
        notices.push((name, std::fs::read(root.join(name)).unwrap()));
    }
    notices.push(("FFMPEG-LICENSE.txt", license));
    notices.push(("FFMPEG-SOURCE.txt", source_pointer(&version, &source).into_bytes()));
    let files: Vec<String> = notices
        .iter()
        .map(|(name, bytes)| format!("File {{ name: {name:?}, deflated: include_bytes!({:?}) }}", deflate(out, name, bytes).display().to_string()))
        .collect();
    format!("Some(Bundle {{ ffmpeg: include_bytes!({:?}), sha256: {sha256:?}, notices: &[{}] }})", deflate(out, "ffmpeg.exe", &bytes).display().to_string(), files.join(", "))
}

/// The artifact's LICENSE.txt, beside its ffmpeg.exe.
fn license_of(ffmpeg: &Path) -> PathBuf {
    ffmpeg.with_file_name("LICENSE.txt")
}

/// The hash a `sha256sum` line gives.
fn pin(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap().split_whitespace().next().unwrap_or_default().to_ascii_lowercase()
}

/// `bytes` deflated into `out`, as `<name>.deflate`.
fn deflate(out: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes).unwrap();
    let path = out.join(format!("{name}.deflate"));
    std::fs::write(&path, encoder.finish().unwrap()).unwrap();
    path
}

/// FFMPEG-SOURCE.txt: where FFmpeg's Corresponding Source is, on the release whose tag
/// scripts/release-zip.mjs's `sourceTag` gives (server/test/release-zip.test.js compares them).
fn source_pointer(version: &str, sha256: &str) -> String {
    const REPO: &str = "https://github.com/RafaelHGOliveira/live6ix-open";
    let tag = format!("ffmpeg-{version}-{}", &sha256[..12]);
    [
        "Corresponding Source of the ffmpeg.exe inside live6ix-open.exe",
        "",
        "live6ix-open.exe carries ffmpeg.exe inside itself and unpacks it to %LOCALAPPDATA%\\Live6ix\\bin. It is FFmpeg,",
        "licensed under the GNU LGPL version 2.1 or later (FFMPEG-LICENSE.txt). Its complete Corresponding Source, with",
        "the patches and build scripts that made it, is ffmpeg-source.tar, on its own release of this repository:",
        "",
        &format!("  {REPO}/releases/tag/{tag}"),
        &format!("  {REPO}/releases/download/{tag}/ffmpeg-source.tar"),
        &format!("  SHA-256 {sha256}"),
        "",
        "Its README.md says how to rebuild ffmpeg.exe from it, and Live6ix's README (Your own FFmpeg) how to run yours.",
        "",
    ]
    .join("\r\n")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// scripts/release.mjs refuses to sign an exe without it.
const ELEVATED: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;
