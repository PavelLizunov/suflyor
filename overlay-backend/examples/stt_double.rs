//! Historical GigaAM/DirectML diagnostic. Older builds linked sherpa-onnx
//! into the host and crashed on the second GigaAM load. Today TTS runs
//! separately and STT shares a cache. This probe deliberately bypasses it.
//!
//! Run the example with an optional model directory. With no argument it
//! uses the managed GigaAM installation.
//!
//!   CARGO_TARGET_DIR=slint-experiment/target \
//!     cargo run --manifest-path overlay-backend/Cargo.toml --example stt_double

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use overlay_backend::{local_ai, stt};
    use transcribe_rs::onnx::{gigaam::GigaAMModel, Quantization};

    let dir = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| local_ai::gigaam_default_dir(&local_ai::default_root()));
    stt::configure_gigaam_accelerator(true);
    for attempt in 1..=2 {
        eprintln!("[double] loading GigaAM #{attempt}");
        match GigaAMModel::load(&dir, &Quantization::Int8) {
            Ok(model) => drop(model),
            Err(_) => {
                eprintln!("[double] GigaAM load #{attempt} failed");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    eprintln!("[double] SURVIVED both loads");
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() {
    eprintln!("stt_double is a Windows-only GigaAM/DirectML diagnostic");
}
