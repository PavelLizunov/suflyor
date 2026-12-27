//! Compile the two audio bridges and process memory reader for macOS.
//! Other targets need no native build step here.

fn main() {
    println!("cargo:rerun-if-changed=native/macos/capture_ring.h");
    println!("cargo:rerun-if-changed=native/macos/mic_capture.m");
    println!("cargo:rerun-if-changed=native/macos/system_capture.m");
    println!("cargo:rerun-if-changed=native/macos/process_memory.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        #[cfg(target_os = "macos")]
        {
            build_mic_capture();
            build_system_capture();
            build_process_memory();
        }
        #[cfg(not(target_os = "macos"))]
        {
            eprintln!("overlay-backend: macOS targets must be built on macOS (mic_capture bridge)");
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "macos")]
fn build_mic_capture() {
    cc::Build::new()
        .file("native/macos/mic_capture.m")
        .flag("-fblocks")
        .compile("mic_capture");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=AVFoundation");
    println!("cargo:rustc-link-lib=framework=AVFAudio");
    println!("cargo:rustc-link-lib=framework=AudioUnit");
}

#[cfg(target_os = "macos")]
fn build_system_capture() {
    cc::Build::new()
        .file("native/macos/system_capture.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("system_capture");
    println!("cargo:rustc-link-lib=framework=CoreAudio");
}

#[cfg(target_os = "macos")]
fn build_process_memory() {
    cc::Build::new()
        .file("native/macos/process_memory.c")
        .compile("process_memory");
}
