fn main() {
    // Without it Cargo reruns this script after any change in the crate.
    println!("cargo::rerun-if-changed=build.rs");
    // The window feature (spec 2026-10-16-macos-app-window 3): the card both apps show.
    #[cfg(feature = "window")]
    slint_build::compile("ui/main.slint").expect("ui/main.slint");
}
