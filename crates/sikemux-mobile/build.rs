fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }

    // Relative to the workspace root so linker args stay identical across worktrees for kache/sccache.
    let exports_map = "mobile/android/scripts/android-exports.map";
    println!("cargo:rerun-if-changed=../../{exports_map}");
    for arg in [
        "-Wl,--gc-sections",
        "-Wl,--icf=safe",
        "-Wl,--pack-dyn-relocs=android",
        "-Wl,--undefined-version",
        &format!("-Wl,--version-script={exports_map}"),
        "-Wl,-z,max-page-size=16384",
    ] {
        println!("cargo:rustc-cdylib-link-arg={arg}");
    }
}
