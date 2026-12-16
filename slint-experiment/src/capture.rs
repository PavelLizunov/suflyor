//! Screen capture for the vision feature (V2).
//!
//! On Windows, grabs a monitor via the native GDI screen adapter.
//! The shared portion converts top-down BGRA to a downscaled JPEG and crops
//! frozen frames without depending on an OS capture API.

use base64::Engine;

/// Longest-edge cap before encoding. Matches Claude's per-image tile budget —
/// bigger wastes tokens without adding readable detail.
const MAX_EDGE: u32 = 1568;
/// JPEG quality (0-100). 80 is visually clean for screenshots at a fraction of
/// a PNG's size.
const JPEG_QUALITY: u8 = 80;

/// A raw captured frame: TOP-DOWN BGRA, 4 bytes/pixel (`bgra.len() == w*h*4`).
pub struct CapturedBgra {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Capture the full monitor currently under the mouse cursor. The caller is
/// responsible for hiding our own windows first
/// (`crate::win32::hide_own_windows`) so they don't appear in the shot.
#[cfg(windows)]
pub fn capture_monitor_under_cursor() -> Result<CapturedBgra, Box<dyn std::error::Error>> {
    let monitors = crate::win32::enum_monitors();
    if monitors.is_empty() {
        return Err("no monitors found".into());
    }
    let (cx, cy) = crate::win32::cursor_pos();
    let mon = monitors
        .iter()
        .find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom)
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
        .ok_or("no monitor under cursor")?;
    let (w, h) = (mon.width(), mon.height());
    let bgra = crate::native::screen::capture_rect_bgra(mon.left, mon.top, w, h)?;
    Ok(CapturedBgra {
        bgra,
        width: w as u32,
        height: h as u32,
    })
}

/// Capture the display under the cursor on macOS via ScreenCaptureKit. The
/// native filter excludes every window owned by this process.
#[cfg(target_os = "macos")]
pub fn capture_monitor_under_cursor() -> Result<CapturedBgra, Box<dyn std::error::Error>> {
    let (bgra, width, height, _display) =
        crate::native::screen::capture_display_bgra_with_dimensions()?;
    Ok(CapturedBgra {
        bgra,
        width,
        height,
    })
}

#[cfg(target_os = "linux")]
pub fn capture_monitor_under_cursor() -> Result<CapturedBgra, Box<dyn std::error::Error>> {
    crate::native::screen::capture_display().map(|(frame, _, _)| frame)
}

#[cfg(target_os = "linux")]
pub fn capture_virtual_desktop() -> Result<(CapturedBgra, i32, i32), Box<dyn std::error::Error>> {
    crate::native::screen::capture_display()
}

/// Convert a TOP-DOWN BGRA buffer to a downscaled JPEG `data:` URI. CPU-bound
/// (per-pixel swizzle + resize + encode) — run it off the UI thread.
pub fn bgra_to_jpeg_data_url(
    bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<String, Box<dyn std::error::Error>> {
    encode_capture(bgra, width, height, None)
}

/// The P100 gateway accepts 256 KiB including JSON, context and base64.
/// Reserve 48 KiB for text, avoiding a second upload of the screenshot.
pub fn p100_jpeg_data_url(
    bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<String, Box<dyn std::error::Error>> {
    encode_capture(bgra, width, height, Some(208 * 1024))
}

fn encode_capture(
    bgra: &[u8],
    width: u32,
    height: u32,
    limit: Option<usize>,
) -> Result<String, Box<dyn std::error::Error>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("image dimensions overflow")?;
    if bgra.len() != expected || expected == 0 {
        return Err(format!("bgra len {} != expected {expected}", bgra.len()).into());
    }
    // BGRA → RGB (drop alpha, swap B/R).
    let mut rgb: Vec<u8> = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in bgra.as_chunks::<4>().0 {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    let img: image::RgbImage =
        image::RgbImage::from_raw(width, height, rgb).ok_or("rgb buffer size mismatch")?;
    // Downscale the longest edge to MAX_EDGE.
    let longest = width.max(height);
    let img = if longest > MAX_EDGE {
        let scale = f64::from(MAX_EDGE) / f64::from(longest);
        let nw = ((f64::from(width) * scale).round() as u32).max(1);
        let nh = ((f64::from(height) * scale).round() as u32).max(1);
        image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    use image::ImageEncoder;
    let mut frame = img;
    let mut quality = JPEG_QUALITY;
    loop {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality).write_image(
            frame.as_raw(),
            frame.width(),
            frame.height(),
            image::ExtendedColorType::Rgb8,
        )?;
        if limit.is_none_or(|n| jpeg.len().div_ceil(3) * 4 + 23 <= n) {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
            return Ok(format!("data:image/jpeg;base64,{b64}"));
        }
        if quality > 65 {
            quality = 65;
        } else {
            let (w, h) = frame.dimensions();
            if w.max(h) <= 256 {
                return Err("capture exceeds gateway limit".into());
            }
            frame = image::imageops::resize(
                &frame,
                (w * 4 / 5).max(1),
                (h * 4 / 5).max(1),
                image::imageops::FilterType::Triangle,
            );
        }
    }
}

/// Capture the ENTIRE virtual desktop (all monitors) as one frozen frame, for
/// the region-select overlay. Returns the frame plus the virtual-desktop origin
/// (vx, vy) — NEGATIVE on multi-monitor — which the caller needs to position the
/// fullscreen overlay window. Hide our own windows first (caller's job).
#[cfg(windows)]
pub fn capture_virtual_desktop() -> Result<(CapturedBgra, i32, i32), Box<dyn std::error::Error>> {
    let (vx, vy, vw, vh) = crate::win32::virtual_screen_bounds();
    if vw <= 0 || vh <= 0 {
        return Err(format!("virtual desktop has zero size {vw}x{vh}").into());
    }
    let bgra = crate::native::screen::capture_rect_bgra(vx, vy, vw, vh)?;
    Ok((
        CapturedBgra {
            bgra,
            width: vw as u32,
            height: vh as u32,
        },
        vx,
        vy,
    ))
}

/// Freeze the one macOS display currently under the cursor for region select.
/// The tuple origin is that display's actual global CoreGraphics origin.
#[cfg(target_os = "macos")]
pub fn capture_virtual_desktop() -> Result<(CapturedBgra, i32, i32), Box<dyn std::error::Error>> {
    // macOS intentionally freezes only the display under the cursor for now;
    // composing mixed-scale displays into one BGRA frame is a separate feature.
    let (bgra, width, height, display) =
        crate::native::screen::capture_display_bgra_with_dimensions()?;
    Ok((
        CapturedBgra {
            bgra,
            width,
            height,
        },
        display.left,
        display.top,
    ))
}

/// Crop a TOP-DOWN BGRA frame to a sub-rect (image-pixel coords), clamped to the
/// source bounds. Returns a new owned frame (at least 1x1).
#[must_use]
pub fn crop_bgra(src: &CapturedBgra, x: u32, y: u32, w: u32, h: u32) -> CapturedBgra {
    let x = x.min(src.width.saturating_sub(1));
    let y = y.min(src.height.saturating_sub(1));
    let w = w.min(src.width - x).max(1);
    let h = h.min(src.height - y).max(1);
    let stride = src.width as usize * 4;
    let mut out: Vec<u8> = Vec::with_capacity(w as usize * h as usize * 4);
    for row in 0..h as usize {
        let start = (y as usize + row) * stride + x as usize * 4;
        let end = start + w as usize * 4;
        if let Some(slice) = src.bgra.get(start..end) {
            out.extend_from_slice(slice);
        }
    }
    CapturedBgra {
        bgra: out,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn crop_extracts_subrect() {
        // 2x2 frame; per-pixel B channel = col*10 + row. BGRA = [B,G,R,A].
        let mut src = Vec::new();
        for row in 0..2u8 {
            for col in 0..2u8 {
                src.extend_from_slice(&[col * 10 + row, 0, 0, 255]);
            }
        }
        let frame = CapturedBgra {
            bgra: src,
            width: 2,
            height: 2,
        };
        let c = crop_bgra(&frame, 1, 0, 1, 1); // pixel (col=1,row=0) → B=10
        assert_eq!((c.width, c.height), (1, 1));
        assert_eq!(c.bgra, vec![10u8, 0, 0, 255]);
    }

    #[test]
    fn crop_clamps_out_of_bounds() {
        let frame = CapturedBgra {
            bgra: vec![1, 2, 3, 4],
            width: 1,
            height: 1,
        };
        let c = crop_bgra(&frame, 5, 5, 10, 10); // way out → clamps to 1x1
        assert_eq!((c.width, c.height), (1, 1));
        assert_eq!(c.bgra.len(), 4);
    }

    #[test]
    fn gateway_fits_detailed_capture_and_preserves_small_images() {
        let mut state = 7u32;
        let noisy: Vec<u8> = (0..960 * 600 * 4)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        let bounded = p100_jpeg_data_url(&noisy, 960, 600).unwrap();
        assert!(bounded.len() <= 208 * 1024);
        assert!(bounded.starts_with("data:image/jpeg;base64,"));
        assert_eq!(
            p100_jpeg_data_url(&noisy[..16], 2, 2).unwrap(),
            bgra_to_jpeg_data_url(&noisy[..16], 2, 2).unwrap()
        );
    }

    #[test]
    fn bgra_to_jpeg_produces_data_uri() {
        // 2x2 solid red BGRA (B=0, G=0, R=255, A=255).
        let one = [0u8, 0, 255, 255];
        let bgra: Vec<u8> = one.iter().cycle().take(2 * 2 * 4).copied().collect();
        let url = bgra_to_jpeg_data_url(&bgra, 2, 2).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert!(url.len() > "data:image/jpeg;base64,".len() + 8);
    }

    #[test]
    fn bgra_wrong_size_errors() {
        assert!(bgra_to_jpeg_data_url(&[0, 0, 0, 0], 2, 2).is_err());
        assert!(bgra_to_jpeg_data_url(&[], 0, 0).is_err());
    }
}
