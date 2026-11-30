fn main() {
    // Without it Cargo reruns this script after any change in the crate.
    println!("cargo::rerun-if-changed=build.rs");
    // The window feature: the Card the App shows.
    #[cfg(feature = "window")]
    slint_build::compile("ui/main.slint").expect("ui/main.slint");
}
