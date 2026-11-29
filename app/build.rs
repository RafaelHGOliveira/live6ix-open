fn main() {
    // The exe's own icon (Explorer, shortcuts); the window's comes from `icon` in app-core/ui/main.slint.
    println!("cargo::rerun-if-changed=assets/livesix.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/livesix.ico");
        // A release build always runs elevated, for FFmpeg's REALTIME GPU class (src/priority.rs);
        // builds with debug assertions stay asInvoker so agents and the e2e can start them.
        if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
            res.set_manifest(ELEVATED);
        }
        res.compile().expect("assets/livesix.ico");
    }
    // MEDIAMTX_EMBED=<path to mediamtx.exe> makes a build that carries it (cfg `embed_mediamtx`) and
    // so offers Direct mode; infra/publish-app.ps1 sets it unless -NoDirect.
    println!("cargo::rustc-check-cfg=cfg(embed_mediamtx)");
    println!("cargo::rerun-if-env-changed=MEDIAMTX_EMBED");
    if let Ok(path) = std::env::var("MEDIAMTX_EMBED") {
        println!("cargo::rerun-if-changed={path}");
        println!("cargo::rustc-cfg=embed_mediamtx");
    }
}

const ELEVATED: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;
