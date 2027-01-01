//! Wayland screen and region capture via `grim`, `slurp`, and `hyprctl`.
//!
//! Captures display monitors or user-selected regions at scale 1 into TOP-DOWN
//! BGRA frames, with strict PPM parsing and bounded resource limits.

use std::error::Error;
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output, Stdio};

use crate::capture::CapturedBgra;

const MAX_OUTPUT_BYTES: usize = 256 * 1024 * 1024; // 256 MiB output cap
const MAX_DIMENSION: u32 = 32768;
const MAX_PIXELS: u64 = 64_000_000;

fn timed_out(status: std::process::ExitStatus) -> bool {
    // GNU timeout --signal=KILL can itself be killed with the process group.
    matches!(status.code(), Some(124 | 137)) || status.signal() == Some(9)
}

/// Capture the monitor currently under the cursor (or focused) on Hyprland.
///
/// Returns the captured BGRA frame and the monitor's global origin `(x, y)`.
pub fn capture_display() -> Result<(CapturedBgra, i32, i32), Box<dyn Error>> {
    let mon_out = run_cmd("10s", "hyprctl", &["-j", "monitors"])?;
    if !mon_out.status.success() {
        if timed_out(mon_out.status) {
            return Err("hyprctl monitors timed out after 10s".into());
        }
        return Err(format!("hyprctl monitors failed: exit {:?}", mon_out.status.code()).into());
    }

    let monitors = parse_monitors_json(&mon_out.stdout)?;
    if monitors.is_empty() {
        return Err("no monitors found".into());
    }

    let cursor = run_cmd("10s", "hyprctl", &["-j", "cursorpos"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_cursorpos_output(&o.stdout))
        .or_else(|| {
            run_cmd("10s", "hyprctl", &["cursorpos"])
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| parse_cursorpos_output(&o.stdout))
        });

    let mon = select_monitor(&monitors, cursor)?;
    let grim_out = run_cmd(
        "10s",
        "grim",
        &["-s", "1", "-o", &mon.name, "-t", "ppm", "-"],
    )?;
    if !grim_out.status.success() {
        if timed_out(grim_out.status) {
            return Err(RegionSelectionError::CaptureTimedOut.into());
        }
        let err = String::from_utf8_lossy(&grim_out.stderr);
        return Err(format!(
            "grim failed to capture monitor {}: {}",
            mon.name,
            err.trim()
        )
        .into());
    }

    let bgra = parse_ppm(&grim_out.stdout)?;
    Ok((bgra, mon.x, mon.y))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionSelectionError {
    Cancelled,
    SlurpMissing,
    SlurpFailed,
    TimedOut,
    CaptureTimedOut,
}
impl std::fmt::Display for RegionSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "selection cancelled",
            Self::SlurpMissing => "slurp is not installed",
            Self::SlurpFailed => "slurp failed to select a Wayland region",
            Self::TimedOut => "slurp timed out after 120s",
            Self::CaptureTimedOut => "grim timed out after 10s",
        })
    }
}
impl Error for RegionSelectionError {}

fn check_slurp_status(output: &Output) -> Result<(), RegionSelectionError> {
    if output.status.success() {
        return Ok(());
    }
    Err(match output.status.code() {
        _ if timed_out(output.status) => RegionSelectionError::TimedOut,
        Some(127) => RegionSelectionError::SlurpMissing,
        // Esc / right click: slurp exits 1 and prints "selection cancelled".
        Some(1)
            if output.stdout.iter().all(u8::is_ascii_whitespace)
                && (output.stderr.iter().all(u8::is_ascii_whitespace)
                    || String::from_utf8_lossy(&output.stderr).contains("selection cancelled")) =>
        {
            RegionSelectionError::Cancelled
        }
        _ => RegionSelectionError::SlurpFailed,
    })
}

// Use slurp's own outline and dimensions. No identifying text, desktop
// notification or additional surface can leak into the selected image.
fn region_options(mode: overlay_backend::vision::VisionMode) -> [&'static str; 5] {
    use overlay_backend::vision::VisionMode;
    let (color, weight) = match mode {
        VisionMode::Describe | VisionMode::TestPractice => ("#65DBFF", "2"),
        VisionMode::Translate => ("#FFD46B", "3"),
        VisionMode::Ocr => ("#96FFAC", "4"),
    };
    ["-d", "-c", color, "-w", weight]
}

/// Prompt the user to select a screen region via `slurp`, then capture it via `grim`.
///
/// Runs `before_capture` after selection, immediately before starting `grim`.
/// Returns the captured BGRA frame and the region's global origin `(x, y)`.
pub fn capture_region(
    mode: overlay_backend::vision::VisionMode,
    before_capture: impl FnOnce(),
) -> Result<(CapturedBgra, i32, i32), Box<dyn Error>> {
    let slurp_out = run_cmd("120s", "slurp", &region_options(mode))?;
    check_slurp_status(&slurp_out)?;

    let slurp_str =
        std::str::from_utf8(&slurp_out.stdout).map_err(|_| "invalid UTF-8 in slurp output")?;
    let (x, y, w, h) = parse_slurp_output(slurp_str)?;
    let geom = format!("{x},{y} {w}x{h}");

    before_capture();
    let grim_out = run_cmd("10s", "grim", &["-s", "1", "-g", &geom, "-t", "ppm", "-"])?;
    if !grim_out.status.success() {
        if timed_out(grim_out.status) {
            return Err(RegionSelectionError::CaptureTimedOut.into());
        }
        let err = String::from_utf8_lossy(&grim_out.stderr);
        return Err(format!("grim failed to capture region: {}", err.trim()).into());
    }

    let bgra = parse_ppm(&grim_out.stdout)?;
    Ok((bgra, x, y))
}

fn run_cmd(timeout_sec: &str, program: &str, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    let mut child = Command::new("timeout")
        .args(["--signal=KILL", timeout_sec, program])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or("capture error pipe unavailable")?;
    let stderr = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        (&mut stderr).take(16 * 1024).read_to_end(&mut bytes)?;
        std::io::copy(&mut stderr, &mut std::io::sink())?;
        Ok(bytes)
    });
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .ok_or("capture pipe unavailable")?
        .take(MAX_OUTPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > MAX_OUTPUT_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr.join();
        return Err("capture output exceeded its limit or could not be read".into());
    }
    Ok(Output {
        status: child.wait()?,
        stdout: bytes,
        stderr: stderr
            .join()
            .map_err(|_| "capture error reader stopped")??,
    })
}

struct MonitorInfo {
    name: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    focused: bool,
}

fn parse_monitors_json(json_bytes: &[u8]) -> Result<Vec<MonitorInfo>, Box<dyn Error>> {
    let val: serde_json::Value = serde_json::from_slice(json_bytes)?;
    let arr = val
        .as_array()
        .ok_or("expected json array from hyprctl monitors")?;
    let mut monitors = Vec::with_capacity(arr.len());
    for item in arr {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or("missing monitor name")?
            .to_string();
        let x = item
            .get("x")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .ok_or("missing monitor x")? as i32;
        let y = item
            .get("y")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .ok_or("missing monitor y")? as i32;
        let width = item
            .get("width")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .ok_or("missing monitor width")? as i32;
        let height = item
            .get("height")
            .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
            .ok_or("missing monitor height")? as i32;
        let scale = item
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|s| *s > 0.0)
            .ok_or("invalid display scale")?;
        let (width, height) =
            if item.get("transform").and_then(|v| v.as_u64()).unwrap_or(0) % 2 == 1 {
                (height, width)
            } else {
                (width, height)
            };
        let width = (f64::from(width) / scale).round() as i32;
        let height = (f64::from(height) / scale).round() as i32;
        let focused = item
            .get("focused")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        monitors.push(MonitorInfo {
            name,
            x,
            y,
            width,
            height,
            focused,
        });
    }
    Ok(monitors)
}

fn parse_cursorpos_output(output: &[u8]) -> Option<(i32, i32)> {
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(output) {
        if let (Some(x), Some(y)) = (
            val.get("x")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))),
            val.get("y")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))),
        ) {
            return Some((x as i32, y as i32));
        }
    }
    let text = std::str::from_utf8(output).ok()?;
    let parts: Vec<&str> = text.trim().split(',').collect();
    if parts.len() == 2 {
        if let (Ok(x), Ok(y)) = (
            parts[0].trim().parse::<i32>(),
            parts[1].trim().parse::<i32>(),
        ) {
            return Some((x, y));
        }
    }
    None
}

fn select_monitor<'a>(
    monitors: &'a [MonitorInfo],
    cursor: Option<(i32, i32)>,
) -> Result<&'a MonitorInfo, Box<dyn Error>> {
    if let Some((cx, cy)) = cursor {
        if let Some(m) = monitors
            .iter()
            .find(|m| cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height)
        {
            return Ok(m);
        }
    }
    if let Some(m) = monitors.iter().find(|m| m.focused) {
        return Ok(m);
    }
    monitors
        .first()
        .ok_or_else(|| "no monitor available".into())
}

fn parse_slurp_output(s: &str) -> Result<(i32, i32, u32, u32), Box<dyn Error>> {
    let trimmed = s.trim();
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() != 2 {
        return Err(format!("invalid slurp output format: {trimmed:?}").into());
    }

    let coords: Vec<&str> = parts[0].split(',').collect();
    if coords.len() != 2 {
        return Err(format!("invalid coordinates in slurp output: {:?}", parts[0]).into());
    }
    let x: i32 = coords[0]
        .parse()
        .map_err(|_| format!("invalid x coordinate: {:?}", coords[0]))?;
    let y: i32 = coords[1]
        .parse()
        .map_err(|_| format!("invalid y coordinate: {:?}", coords[1]))?;

    let dims: Vec<&str> = parts[1].split('x').collect();
    if dims.len() != 2 {
        return Err(format!("invalid dimensions in slurp output: {:?}", parts[1]).into());
    }
    let w: u32 = dims[0]
        .parse()
        .map_err(|_| format!("invalid width: {:?}", dims[0]))?;
    let h: u32 = dims[1]
        .parse()
        .map_err(|_| format!("invalid height: {:?}", dims[1]))?;

    if w == 0 || h == 0 {
        return Err("selection dimensions must be positive non-zero".into());
    }
    if w > MAX_DIMENSION || h > MAX_DIMENSION {
        return Err(format!("selection dimension exceeds maximum of {MAX_DIMENSION}").into());
    }
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_PIXELS {
        return Err(format!("selection exceeds maximum of {MAX_PIXELS} pixels").into());
    }

    Ok((x, y, w, h))
}

fn skip_header_ws_and_comments(data: &[u8], idx: &mut usize) {
    while *idx < data.len() {
        let b = data[*idx];
        if b == b'#' {
            *idx += 1;
            while *idx < data.len() && data[*idx] != b'\n' {
                *idx += 1;
            }
            if *idx < data.len() && data[*idx] == b'\n' {
                *idx += 1;
            }
        } else if b.is_ascii_whitespace() {
            *idx += 1;
        } else {
            break;
        }
    }
}

fn next_header_token<'a>(data: &'a [u8], idx: &mut usize) -> Result<&'a [u8], Box<dyn Error>> {
    skip_header_ws_and_comments(data, idx);
    if *idx >= data.len() {
        return Err("unexpected EOF in PPM header".into());
    }
    let start = *idx;
    while *idx < data.len() && !data[*idx].is_ascii_whitespace() && data[*idx] != b'#' {
        *idx += 1;
    }
    Ok(&data[start..*idx])
}

fn parse_ppm(data: &[u8]) -> Result<CapturedBgra, Box<dyn Error>> {
    let mut idx = 0;
    let magic = next_header_token(data, &mut idx)?;
    if magic != b"P6" {
        return Err("invalid PPM magic, expected P6".into());
    }

    let w_tok = next_header_token(data, &mut idx)?;
    let w: u32 = std::str::from_utf8(w_tok)
        .map_err(|_| "invalid width token")?
        .parse()
        .map_err(|_| "invalid width value")?;

    let h_tok = next_header_token(data, &mut idx)?;
    let h: u32 = std::str::from_utf8(h_tok)
        .map_err(|_| "invalid height token")?
        .parse()
        .map_err(|_| "invalid height value")?;

    let maxval_tok = next_header_token(data, &mut idx)?;
    let maxval: u32 = std::str::from_utf8(maxval_tok)
        .map_err(|_| "invalid maxval token")?
        .parse()
        .map_err(|_| "invalid maxval value")?;

    if maxval != 255 {
        return Err(format!("unsupported maxval: {maxval}, expected 255").into());
    }

    // Netpbm requires exactly one whitespace character delimiter after maxval.
    // Do NOT skip leading raster whitespace bytes.
    if idx >= data.len() || !data[idx].is_ascii_whitespace() {
        return Err("missing whitespace delimiter after maxval".into());
    }
    idx += 1;

    if w == 0 || h == 0 {
        return Err("PPM dimensions must be positive non-zero".into());
    }
    if w > MAX_DIMENSION || h > MAX_DIMENSION {
        return Err(format!("PPM dimension exceeds maximum of {MAX_DIMENSION}").into());
    }
    let num_pixels = u64::from(w) * u64::from(h);
    if num_pixels > MAX_PIXELS {
        return Err(format!("PPM pixel count {num_pixels} exceeds limit of {MAX_PIXELS}").into());
    }

    let expected_bytes = num_pixels as usize * 3;
    let raster = &data[idx..];
    if raster.len() != expected_bytes {
        return Err(format!(
            "PPM raster size mismatch: expected {expected_bytes} bytes, got {}",
            raster.len()
        )
        .into());
    }

    let mut bgra = Vec::with_capacity((num_pixels as usize) * 4);
    for px in raster.chunks_exact(3) {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(255); // A
    }

    Ok(CapturedBgra {
        bgra,
        width: w,
        height: h,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn region_actions_differ_in_both_stroke_and_color() {
        use overlay_backend::vision::VisionMode::{Describe, Ocr, TestPractice, Translate};
        let modes = [Describe, Translate, Ocr];
        for (i, &mode) in modes.iter().enumerate() {
            let options = region_options(mode);
            assert_eq!(options[0], "-d");
            for &other in &modes[..i] {
                assert_ne!(options[2], region_options(other)[2]);
                assert_ne!(options[4], region_options(other)[4]);
            }
        }
        assert_eq!(region_options(Describe), region_options(TestPractice));
    }

    #[test]
    fn slurp_status_distinguishes_cancellation_from_failures() {
        let output = |code, stdout: &[u8], stderr: &[u8]| Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        };
        assert_eq!(check_slurp_status(&output(0, b"0,0 10x10", b"")), Ok(()));
        for stderr in [&b""[..], b"selection cancelled\n"] {
            assert_eq!(
                check_slurp_status(&output(1, b"", stderr)),
                Err(RegionSelectionError::Cancelled)
            );
        }
        assert_eq!(
            check_slurp_status(&output(1, b"", b"failed to connect to Wayland display")),
            Err(RegionSelectionError::SlurpFailed)
        );
        assert_eq!(
            check_slurp_status(&output(1, b"unexpected output", b"")),
            Err(RegionSelectionError::SlurpFailed)
        );
        assert_eq!(
            check_slurp_status(&output(127, b"", b"slurp: No such file or directory")),
            Err(RegionSelectionError::SlurpMissing)
        );
        assert_eq!(
            check_slurp_status(&output(126, b"", b"permission denied")),
            Err(RegionSelectionError::SlurpFailed)
        );
        // SIGKILL is a timeout, whereas exit code 9 and SIGTERM are ordinary failures.
        use RegionSelectionError::{SlurpFailed, TimedOut};
        for (raw, error) in [
            (124 << 8, TimedOut),
            (137 << 8, TimedOut),
            (9, TimedOut),
            (9 << 8, SlurpFailed),
            (15, SlurpFailed),
        ] {
            let result = Output {
                status: std::process::ExitStatus::from_raw(raw),
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            assert_eq!(check_slurp_status(&result), Err(error));
        }
    }

    #[test]
    fn test_malformed_ppm() {
        // Bad magic
        assert!(parse_ppm(b"P5 1 1 255\n\x00").is_err());
        assert!(parse_ppm(b"P3 1 1 255\n0 0 0").is_err());
        assert!(parse_ppm(b"XYZ 1 1 255\n\x00\x00\x00").is_err());

        // Incomplete / EOF headers
        assert!(parse_ppm(b"").is_err());
        assert!(parse_ppm(b"P6").is_err());
        assert!(parse_ppm(b"P6 10").is_err());
        assert!(parse_ppm(b"P6 10 10").is_err());
        assert!(parse_ppm(b"P6 10 10 # unterminated comment").is_err());
        assert!(parse_ppm(b"P6 10 10 255").is_err()); // No delimiter after maxval

        // Bad numeric tokens
        assert!(parse_ppm(b"P6 abc 10 255\n").is_err());
        assert!(parse_ppm(b"P6 10 def 255\n").is_err());
        assert!(parse_ppm(b"P6 10 10 xyz\n").is_err());

        // Zero dimensions
        assert!(parse_ppm(b"P6 0 10 255\n").is_err());
        assert!(parse_ppm(b"P6 10 0 255\n").is_err());

        // Maxval not 255
        assert!(parse_ppm(b"P6 1 1 256\n\x00\x00\x00").is_err());
        assert!(parse_ppm(b"P6 1 1 128\n\x00\x00\x00").is_err());
    }

    #[test]
    fn test_ppm_comments_and_whitespace() {
        let input = b"# First comment\nP6\n# Second comment\n 2 \t # inline comment\n 1 \n 255\n\x01\x02\x03\x04\x05\x06";
        let captured = parse_ppm(input).unwrap();
        assert_eq!(captured.width, 2);
        assert_eq!(captured.height, 1);
        // BGRA: pixel 1: B=3, G=2, R=1, A=255; pixel 2: B=6, G=5, R=4, A=255
        assert_eq!(captured.bgra, vec![3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn test_first_pixel_whitespace() {
        // The first raster bytes are ASCII whitespace: space (0x20), tab (0x09), newline (0x0A)
        let mut data = Vec::from(b"P6 1 1 255\n".as_slice());
        data.extend_from_slice(&[b' ', b'\t', b'\n']); // R=32, G=9, B=10
        let captured = parse_ppm(&data).unwrap();
        assert_eq!(captured.width, 1);
        assert_eq!(captured.height, 1);
        assert_eq!(captured.bgra, vec![10, 9, 32, 255]);
    }

    #[test]
    fn test_truncated_ppm() {
        // 2x2 requires 12 bytes, provide only 6
        let input = b"P6 2 2 255\n\x01\x02\x03\x04\x05\x06";
        assert!(parse_ppm(input).is_err());

        // 1x1 requires 3 bytes, provide 2
        let input = b"P6 1 1 255\n\x01\x02";
        assert!(parse_ppm(input).is_err());

        // Extra trailing bytes should also error (strictly w*h*3 bytes)
        let input = b"P6 1 1 255\n\x01\x02\x03\x04";
        assert!(parse_ppm(input).is_err());
    }

    #[test]
    fn test_overflow_ppm() {
        // An empty raster must fail for the right reason, even at the boundary.
        let error = |header: &[u8]| parse_ppm(header).err().unwrap().to_string();
        for header in [b"P6 32769 1 255\n", b"P6 1 32769 255\n"] {
            assert_eq!(error(header), "PPM dimension exceeds maximum of 32768");
        }
        assert_eq!(
            error(b"P6 30000 3000 255\n"),
            "PPM pixel count 90000000 exceeds limit of 64000000"
        );
        for header in [b"P6 32768 1 255\n".as_slice(), b"P6 8000 8000 255\n"] {
            assert!(error(header).starts_with("PPM raster size mismatch"));
        }
    }

    #[test]
    fn test_regionparse_negativepositions() {
        // Negative origin
        let (x, y, w, h) = parse_slurp_output("-1920,-1080 1920x1080\n").unwrap();
        assert_eq!((x, y, w, h), (-1920, -1080, 1920, 1080));

        let (x, y, w, h) = parse_slurp_output("-50,20 100x200").unwrap();
        assert_eq!((x, y, w, h), (-50, 20, 100, 200));

        let (x, y, w, h) = parse_slurp_output("100,-200 300x400").unwrap();
        assert_eq!((x, y, w, h), (100, -200, 300, 400));

        // Positive origin
        let (x, y, w, h) = parse_slurp_output("0,0 1920x1080").unwrap();
        assert_eq!((x, y, w, h), (0, 0, 1920, 1080));

        // Invalid cases
        assert!(parse_slurp_output("").is_err());
        assert!(parse_slurp_output("-1920,-1080").is_err());
        assert!(parse_slurp_output("-1920,-1080 1920x1080 extra").is_err());
        assert!(parse_slurp_output("0,0 0x100").is_err());
        assert!(parse_slurp_output("0,0 100x0").is_err());
        assert!(parse_slurp_output("0,0 -100x100").is_err());
        assert!(parse_slurp_output("0,0 32769x100").is_err());
        assert!(parse_slurp_output("0,0 30000x3000").is_err());
        assert!(parse_slurp_output("foo,bar 100x100").is_err());
    }

    #[test]
    #[ignore = "requires the dedicated native Wayland compositor"]
    fn test_live_compositor() {
        let (frame, _, _) = capture_display().expect("native display capture");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(
            frame.bgra.len(),
            frame.width as usize * frame.height as usize * 4
        );
    }
}
