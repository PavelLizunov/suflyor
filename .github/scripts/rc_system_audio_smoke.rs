use overlay_backend::audio::{self, OutputProbe, SystemOutputProbeError as ProbeError};
use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    fn NSApplicationLoad() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
}

fn probe(route: Option<&str>) -> Result<OutputProbe, ProbeError> {
    let deadline = Instant::now() + Duration::from_secs(12);
    audio::verify_system_output(
        route,
        &AtomicBool::new(false),
        deadline,
        |pcm, rate, playback_failed| {
            let dir = tempfile::tempdir().map_err(|_| ProbeError::PlaybackUnavailable)?;
            let cue = dir.path().join("cue.wav");
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&cue, spec)
                .map_err(|_| ProbeError::PlaybackUnavailable)?;
            for sample in pcm {
                writer
                    .write_sample(sample)
                    .map_err(|_| ProbeError::PlaybackUnavailable)?;
            }
            writer
                .finalize()
                .map_err(|_| ProbeError::PlaybackUnavailable)?;
            Ok(move || {
                let mut child = Command::new("/usr/bin/afplay")
                    .arg(cue)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok();
                if child.is_none() {
                    playback_failed.store(true, Ordering::Release);
                }
                move || {
                    let _dir = dir;
                    let Some(child) = &mut child else {
                        return false;
                    };
                    if let Ok(Some(status)) = child.try_wait() {
                        return status.success();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    false
                }
            })
        },
    )
}

fn confirmed(label: &str, route: Option<&str>) -> Result<(), &'static str> {
    println!("{label}: opening CoreAudio tap");
    let result = probe(route);
    println!("{label}: {result:?}");
    if result == Ok(OutputProbe::Confirmed) {
        Ok(())
    } else {
        Err("The real system tap did not capture the playback cue.")
    }
}

fn run_audio_checks() -> Result<(), &'static str> {
    let nonexistent = probe(Some("com.ninitux.suflyor.audio-smoke.nonexistent"));
    println!("Unavailable explicit route: {nonexistent:?}");
    if nonexistent != Err(ProbeError::SelectedOutputUnavailable) {
        return Err("An unavailable explicit route was not rejected.");
    }

    let devices = audio::list_devices().map_err(|_| "Cannot read default audio output.")?;
    let [default_name] = devices.outputs.as_slice() else {
        return Err("No default audio output on this runner; capture was not tested.");
    };
    confirmed("System tap, default output", None)?;

    let outputs = audio::list_system_capture_outputs().map_err(|_| "Cannot read audio routes.")?;
    let mut matches = outputs.iter().filter(|(_, name)| name == default_name);
    let (uid, _) = matches
        .next()
        .ok_or("Default output has no selectable route.")?;
    if matches.next().is_some() {
        return Err("Default output name is ambiguous; no explicit route was tested.");
    }
    confirmed("System tap, explicit UID of the default output", Some(uid))
}

fn main() -> Result<(), &'static str> {
    let pid_file = std::env::args_os()
        .nth(1)
        .ok_or("Missing PID file argument.")?;
    std::fs::write(pid_file, std::process::id().to_string())
        .map_err(|_| "Could not record the probe PID.")?;
    if !unsafe { NSApplicationLoad() } {
        return Err("Could not initialize the app's macOS session.");
    }

    let (finished, outcome) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = finished.send(run_audio_checks());
    });
    loop {
        unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) };
        match outcome.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => {
                result?;
                println!("CoreAudio cue capture: PASS");
                return Ok(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Audio probe worker exited."),
        }
    }
}
