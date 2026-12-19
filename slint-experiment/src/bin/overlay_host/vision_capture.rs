//! F8 region selection, local OCR and streaming vision answers.
//! The Windows and macOS picker is reused. Each display owns one frame.
//! Linux uses the native region selector instead.
use super::{
    ai, apply_tile_hwnd_with_monitor, fire_followup_ask, fire_regenerate, grab_hwnd, journal,
    live_route, markdown, present_tile_window, ptt_tile_error, refresh_open_tiles,
    resolve_route_endpoint, route_needs_mlx, set_always_on_top, set_stealth,
    show_mlx_runtime_error, surface_stealth_unavailable, toggle_tile_maximize, user_turn_markdown,
    vision, wire_copy, wire_speak, wire_tile_drag, wire_voice_followup, Arc, AskRoute,
    CaptureOverlay, ComponentHandle, MarkdownBlock, ModelRc, MonitorHint, Ordering,
    OverlayBarBridge, OverlayBarWindow, PttStreamSink, Rc, RefCell, RuntimeEvents,
    SharedSlintRuntime, SharedString, TileKind, TileSpec, TileWindow, TileWindows, VecModel,
    CONVO_SEQ, TILE_DISPLAY_SEQ,
};

/// Build a Slint RGBA image from a top-down BGRA capture. Alpha is forced
/// opaque — GDI BitBlt leaves garbage in the alpha byte. Used by the V3 capture
/// overlay to display the frozen virtual-desktop snapshot.
#[cfg(any(not(target_os = "linux"), all(test, not(feature = "remote-ui"))))]
fn bgra_to_slint_image(bgra: &[u8], w: u32, h: u32) -> slint::Image {
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
    let dst = buf.make_mut_bytes();
    for (i, px) in bgra.as_chunks::<4>().0.iter().enumerate() {
        let o = i * 4;
        if let Some(slot) = dst.get_mut(o..o + 4) {
            slot[0] = px[2]; // R
            slot[1] = px[1]; // G
            slot[2] = px[0]; // B
            slot[3] = 255; // A
        }
    }
    slint::Image::from_rgba8(buf)
}

#[must_use]
fn local_ocr_available() -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        overlay_backend::ocr::is_available()
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

fn run_local_ocr(bgra: &[u8], width: u32, height: u32) -> anyhow::Result<String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        overlay_backend::ocr::run_ocr(bgra, width, height, overlay_backend::ocr::DEFAULT_OCR_LANG)
    }
    #[cfg(target_os = "macos")]
    {
        slint_replay::native::screen::recognize_text_from_bgra(bgra, width, height)
            .map_err(|error| anyhow::anyhow!(error.to_string()))
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (bgra, width, height);
        Err(anyhow::anyhow!("local OCR is unsupported"))
    }
}

/// Tile text for an OCR failure the user can fix, in the UI language.
fn ocr_failure_text(failure: &overlay_backend::ocr::OcrFailure, ui_is_ru: bool) -> String {
    use overlay_backend::ocr::OcrFailure;
    match (failure, ui_is_ru) {
        (OcrFailure::MissingLanguageData(packages), true) => format!(
            "Нет языковых данных для распознавания текста. Установите {packages} и снова нажмите Ctrl+F8."
        ),
        (OcrFailure::MissingLanguageData(packages), false) => format!(
            "Text recognition has no language data. Install {packages}, then press Ctrl+F8 again."
        ),
        (OcrFailure::TimedOut, true) => {
            "Распознавание текста не уложилось в 60 с. Выделите область поменьше и снова нажмите Ctrl+F8.".into()
        }
        (OcrFailure::TimedOut, false) => {
            "Text recognition took longer than 60 s. Select a smaller region, then press Ctrl+F8 again.".into()
        }
    }
}

fn spawn_vision_notice(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    source: &str,
    ru: &str,
    en: &str,
) {
    let (is_ru, preferred_monitor, stealth) = {
        let config = cfg.read();
        (
            config.ui_is_ru(),
            config.tile_monitor_name.clone(),
            config.stealth_enabled,
        )
    };
    let monitor = match preferred_monitor.as_deref() {
        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
        _ => MonitorHint::Auto,
    };
    if let Err(error) = events.spawn_tile_full(
        TileSpec {
            question: "Vision (F8)".into(),
            answer: if is_ru { ru } else { en }.into(),
            source: source.into(),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        monitor,
        stealth,
        TileKind::Error,
    ) {
        eprintln!("[overlay-host] F8 notice tile spawn failed: {error}");
    }
}

#[cfg(target_os = "linux")]
fn linux_capture_error_copy(
    error: Option<slint_replay::native::screen::RegionSelectionError>,
) -> Option<(&'static str, &'static str)> {
    use slint_replay::native::screen::RegionSelectionError;
    match error {
        Some(RegionSelectionError::Cancelled) => None,
        Some(RegionSelectionError::SlurpMissing) => Some((
            "Выбор области недоступен: slurp не установлен. Установите slurp и снова нажмите сочетание клавиш для снимка экрана.",
            "Region selection is unavailable: slurp is not installed. Install slurp and press the capture shortcut again.",
        )),
        Some(RegionSelectionError::TimedOut) => Some((
            "Время выбора области истекло (120 с). Снова нажмите сочетание клавиш для снимка экрана и выберите область.",
            "Region selection timed out after 120 seconds. Press the capture shortcut again and select a region.",
        )),
        Some(RegionSelectionError::SlurpFailed) => Some((
            "slurp не смог выбрать область экрана Wayland. Убедитесь, что сеанс Wayland доступен, и снова нажмите сочетание клавиш для снимка экрана.",
            "slurp could not select a Wayland screen region. Make sure the Wayland session is available and press the capture shortcut again.",
        )),
        None => Some((
            "Сбой захвата экрана. Убедитесь, что grim, slurp и timeout установлены, и снова нажмите сочетание клавиш для снимка экрана.",
            "Screen capture failed. Make sure grim, slurp and timeout are installed and press the capture shortcut again.",
        )),
    }
}

/// Both callbacks outlive a single selection. Release the preview, full desktop
/// and request state together, even when cancelled or re-entered while hiding.
#[cfg(any(not(target_os = "linux"), all(test, not(feature = "remote-ui"))))]
fn bind_capture_frame(
    win: &CaptureOverlay,
    frame: slint_replay::capture::CapturedBgra,
    select: impl FnOnce(&CaptureOverlay, slint_replay::capture::CapturedBgra, [f32; 4]) + 'static,
) {
    let pending = Rc::new(std::cell::Cell::new(Some((frame, select))));
    let weak = win.as_weak();
    let finish = move || {
        let (frame, select) = pending.take()?;
        let win = weak.upgrade()?;
        win.set_shown(false);
        win.set_dragging(false);
        let _ = win.hide();
        win.set_frozen(slint::Image::default());
        Some((win, frame, select))
    };
    let cancel = finish.clone();
    win.on_cancelled(move || drop(cancel()));
    win.on_region_selected(move |x1, y1, x2, y2| {
        if let Some((win, frame, select)) = finish() {
            select(&win, frame, [x1, y1, x2, y2]);
        }
    });
    win.set_shown(true);
}

/// V3 — F8 screenshot. Freezes the whole virtual desktop, shows a Lightshot-
/// style selection overlay, and on release crops the frozen frame to the chosen
/// region and hands it to `launch_vision_for_bgra`. Esc / right-click / a tiny
/// drag cancel. The capture goes to the SEPARATE vision endpoint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_f8_vision_capture(
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
    capture_overlay: &Rc<RefCell<Option<CaptureOverlay>>>,
    mode: vision::VisionMode,
) {
    // Dismiss before checking the provider, even if it is now disabled.
    if let Some(win) = capture_overlay
        .borrow()
        .as_ref()
        .filter(|win| win.get_shown())
    {
        win.invoke_cancelled();
        return;
    }
    // The VLM modes need a configured vision endpoint. OCR uses the platform's
    // local engine (Tesseract on Windows, Apple Vision on macOS), so it remains
    // available when the VLM route is off.
    let ocr_ready = matches!(mode, vision::VisionMode::Ocr) && local_ocr_available();
    let (ep, mlx_pending) = {
        let config = cfg.read();
        (
            config.vision_endpoint(),
            route_needs_mlx(AskRoute::Vision, &config),
        )
    };
    if ep.is_none() && !ocr_ready && !mlx_pending {
        spawn_vision_notice(
            events,
            cfg,
            "vision_off",
            "Скриншоты выключены. Выберите модель в Настройки > Скриншоты (F8).",
            "Screenshots are off. Choose a model in Settings > Screenshots (F8).",
        );
        diag!("[overlay-host] F8: vision off and no local OCR — notice shown");
        return;
    }

    #[cfg(target_os = "macos")]
    match slint_replay::native::screen::request_screen_capture_access() {
        slint_replay::native::screen::ScreenCaptureAccess::Allowed => {}
        slint_replay::native::screen::ScreenCaptureAccess::RestartRequired => {
            spawn_vision_notice(
                events,
                cfg,
                "screen_capture_restart",
                "Доступ к записи экрана выдан. Полностью закройте и снова откройте Suflyor, затем повторите F8.",
                "Screen Recording access was granted. Fully quit and reopen Suflyor, then try F8 again.",
            );
            return;
        }
        slint_replay::native::screen::ScreenCaptureAccess::Denied => {
            spawn_vision_notice(
                events,
                cfg,
                "screen_capture_denied",
                "Запись экрана недоступна этой копии Suflyor. Включите Suflyor в Системных настройках > Конфиденциальность и безопасность > Запись экрана и системного звука, затем полностью перезапустите приложение.",
                "Screen capture is unavailable to this copy of Suflyor. Enable it in System Settings > Privacy & Security > Screen & System Audio Recording, then fully quit and reopen the app.",
            );
            return;
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Native slurp selection works across scaled outputs without an X11 overlay.
        thread_local! { static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        if BUSY.with(|busy| busy.replace(true)) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let mut hidden = slint_replay::win32::hide_own_windows();
            let result = slint_replay::native::screen::capture_region(|| {
                // Tiles can appear while slurp waits for the user's selection.
                for window in slint_replay::win32::hide_own_windows() {
                    if !hidden.iter().any(|(id, _)| *id == window.0) {
                        hidden.push(window);
                    }
                }
            })
            .map_err(|e| {
                e.downcast_ref::<slint_replay::native::screen::RegionSelectionError>()
                    .copied()
            });
            slint_replay::win32::show_windows(&hidden);
            let _ = tx.send(result);
        });
        type CaptureResult = Result<
            (slint_replay::capture::CapturedBgra, i32, i32),
            Option<slint_replay::native::screen::RegionSelectionError>,
        >;
        fn poll(
            rx: std::sync::mpsc::Receiver<CaptureResult>,
            worker: std::thread::JoinHandle<()>,
            done: Box<dyn FnOnce(CaptureResult)>,
        ) {
            match rx.try_recv() {
                Ok(result) => {
                    let _ = worker.join();
                    done(result);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = worker.join();
                    done(Err(None));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
                        poll(rx, worker, done)
                    })
                }
            }
        }
        let (bridge, events, cfg, slint_rt, rt_handle, tiles, weak_overlay) = (
            bridge.clone(),
            events.clone(),
            cfg.clone(),
            slint_rt.clone(),
            rt_handle.clone(),
            tiles.clone(),
            weak_overlay.clone(),
        );
        poll(
            rx,
            worker,
            Box::new(move |result| {
                BUSY.with(|busy| busy.set(false));
                match result {
                    Ok((frame, _, _)) => launch_vision_for_bgra(
                        frame,
                        ep,
                        mode,
                        &bridge,
                        &events,
                        &cfg,
                        &slint_rt,
                        &rt_handle,
                        &tiles,
                        &weak_overlay,
                    ),
                    Err(kind) => {
                        if let Some((ru, en)) = linux_capture_error_copy(kind) {
                            diag!("[overlay-host] F8: Linux capture failed: {kind:?}");
                            spawn_vision_notice(&events, &cfg, "screen_capture_failed", ru, en);
                        }
                    }
                }
            }),
        );
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        // Freeze the virtual desktop for region selection. Windows composes all
        // monitors; macOS currently captures the display under the cursor. In both
        // cases the returned global origin can be negative and must position the
        // overlay rather than assuming (0, 0).
        let hidden = slint_replay::win32::hide_own_windows();
        let frozen = slint_replay::capture::capture_virtual_desktop();
        slint_replay::win32::show_windows(&hidden);
        let show_capture_failure = || {
            spawn_vision_notice(
                events,
                cfg,
                "screen_capture_failed",
                "Не удалось получить кадр экрана. Полностью закройте и снова откройте Suflyor, затем повторите F8.",
                "Couldn't capture the screen. Fully quit and reopen Suflyor, then try F8 again.",
            );
        };
        let Ok((frozen, vx, vy)) = frozen else {
            return show_capture_failure();
        };
        let (fw, fh) = (frozen.width, frozen.height);
        diag!(
            "[overlay-host] F8 capture origin=({vx},{vy}) {fw}x{fh} monitors={:?}",
            slint_replay::win32::enum_monitors()
                .iter()
                .map(|m| (m.left, m.top, m.right, m.bottom))
                .collect::<Vec<_>>()
        );

        // Reuse the PERSISTENT, pre-stealthed overlay (created at startup). Its
        // WDA_EXCLUDEFROMCAPTURE + WS_EX_TOOLWINDOW persist across hide/show, so it
        // shows flash-free: never visible on a screen-share, never in the taskbar.
        let b = capture_overlay.borrow();
        let Some(win) = b.as_ref() else {
            return show_capture_failure();
        };
        win.set_frozen(bgra_to_slint_image(&frozen.bgra, fw, fh));
        win.set_dragging(false);
        win.set_translate_mode(mode == vision::VisionMode::Translate);
        win.set_practice_mode(mode == vision::VisionMode::TestPractice);
        // Geometry is set on the still-hidden window, then show() lands it there.
        // GDI frames use physical pixels; ScreenCaptureKit is configured in macOS
        // screen points, matching Slint's logical coordinates on Retina displays.
        #[cfg(windows)]
        {
            win.window()
                .set_size(slint::PhysicalSize::new(fw.max(1), fh.max(1)));
            win.window()
                .set_position(slint::PhysicalPosition::new(vx, vy));
        }
        #[cfg(target_os = "macos")]
        {
            win.window()
                .set_size(slint::LogicalSize::new(fw.max(1) as f32, fh.max(1) as f32));
            win.window()
                .set_position(slint::LogicalPosition::new(vx as f32, vy as f32));
        }
        if win.show().is_err() {
            win.set_frozen(slint::Image::default());
            return show_capture_failure();
        }
        let window_scale = win.window().scale_factor().max(0.1);
        #[cfg(windows)]
        let capture_scale = window_scale;
        #[cfg(not(windows))]
        let capture_scale = 1.0_f32;
        diag!(
            "[overlay-host] F8 overlay {fw}x{fh} at ({vx},{vy}) \
         window-scale={window_scale} capture-scale={capture_scale}"
        );

        {
            let bridge_c = bridge.clone();
            let events_c = events.clone();
            let rt_c = slint_rt.clone();
            let h_c = rt_handle.clone();
            let tiles_c = tiles.clone();
            let wo_c = weak_overlay.clone();
            let cfg_c = cfg.clone();
            bind_capture_frame(win, frozen, move |w, frame, [x1, y1, x2, y2]| {
                // OCR has its own shortcut. A mode toggle only changes VLM requests.
                let mode = if mode == vision::VisionMode::Ocr {
                    mode
                } else if w.get_translate_mode() {
                    vision::VisionMode::Translate
                } else if w.get_practice_mode() {
                    vision::VisionMode::TestPractice
                } else {
                    vision::VisionMode::Describe
                };
                // Windows GDI frames use physical pixels; the macOS frame is
                // deliberately one image pixel per logical ScreenCaptureKit point.
                let to_px = |v: f32| (v * capture_scale).round().max(0.0) as u32;
                let (px1, py1) = (to_px(x1).min(fw), to_px(y1).min(fh));
                let (px2, py2) = (to_px(x2).min(fw), to_px(y2).min(fh));
                let (cw, ch) = (px2.saturating_sub(px1), py2.saturating_sub(py1));
                // Audit (F8 #4): reject a tiny/degenerate region BEFORE crop_bgra — its
                // `.max(1)` would otherwise coerce it into a 1×1 buffer and launch a
                // spurious vision request on noise. The .slint already guards with a
                // 16px-logical minimum + a fresh-drag check; this is the image-pixel
                // backstop (covers DPI rounding + any future caller of this path).
                const MIN_CAPTURE_PX: u32 = 8;
                if cw < MIN_CAPTURE_PX || ch < MIN_CAPTURE_PX {
                    diag!(
                        "[overlay-host] F8 region rejected: {cw}x{ch} image px \
                     (logical {x1:.0},{y1:.0}-{x2:.0},{y2:.0} \
                     capture-scale={capture_scale:.2}) — too small, no request"
                    );
                    return;
                }
                let cropped = slint_replay::capture::crop_bgra(&frame, px1, py1, cw, ch);
                launch_vision_for_bgra(
                    cropped, ep, mode, &bridge_c, &events_c, &cfg_c, &rt_c, &h_c, &tiles_c, &wo_c,
                );
            });
        }
        // The persistent HWND exists, so grab_hwnd works synchronously here. winit
        // re-applies the window's ex-style on show() (it drops WS_EX_TOOLWINDOW, so
        // the taskbar button would reappear) — and the pre-create WDA affinity must
        // NEVER be assumed to have survived: I4 re-applies + READS BACK stealth on
        // EVERY show. `set_stealth` verifies via GetWindowDisplayAffinity; on a
        // failed exclusion we surface "stealth unavailable" instead of claiming it.
        // Synchronous, so both land before the shell creates a taskbar button / the
        // first composited frame = flash-free.
        match grab_hwnd(win.window()) {
            Ok(hwnd) => {
                let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
                let _ = set_always_on_top(hwnd, true);
                match set_stealth(hwnd, true) {
                    Ok(()) => diag!("[overlay-host] F8 overlay stealth re-applied + verified"),
                    Err(e) => {
                        diag!(
                            "[overlay-host] F8 overlay stealth FAILED — capture overlay is \
                         capturable: {e}"
                        );
                        if let Some(o) = weak_overlay.upgrade() {
                            surface_stealth_unavailable(&o);
                        }
                    }
                }
                slint_replay::win32::focus_window(hwnd);
            }
            Err(e) => {
                diag!("[overlay-host] F8 overlay HWND grab failed — stealth NOT verified: {e}");
                // I4 — without an HWND the exclusion could be neither applied nor
                // verified; surface the SAME generic failure as a failed WDA apply
                // above (a log-only miss would leave the user believing the capture
                // overlay is hidden).
                if let Some(o) = weak_overlay.upgrade() {
                    surface_stealth_unavailable(&o);
                }
            }
        }
    }
}

/// Spawn a vision tile for a captured BGRA frame and stream the answer into it
/// via the SEPARATE vision endpoint. Shared entry for the F8 region capture.
///
/// `ep` is `Some` for the VLM modes (Describe / Translate / TestPractice) and
/// for an OCR request that may need to fall back to the VLM; it is `None` only
/// for a local-OCR request made while Vision is "off" (the platform engine needs
/// no endpoint). If a non-OCR path is reached with `ep == None` — only possible
/// if the OCR engine vanished between the `is_available()` checks (TOCTOU) — a
/// generic "OCR недоступен" tile is shown instead of a network call.
fn vision_tile_copy(
    mode: vision::VisionMode,
    is_ru: bool,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match (mode, is_ru) {
        (vision::VisionMode::Translate, true) => (
            "Перевод",
            "vision · перевод…",
            "Shift+F8 перевод",
            "Перевожу…",
        ),
        (vision::VisionMode::Translate, false) => (
            "Translation",
            "vision · translating…",
            "Shift+F8 translate",
            "Translating…",
        ),
        (vision::VisionMode::TestPractice, true) => (
            "Тренировка",
            "vision · тренировка…",
            "Practice",
            "Решаю вопрос…",
        ),
        (vision::VisionMode::TestPractice, false) => (
            "Practice",
            "vision · practice…",
            "Practice",
            "Solving question…",
        ),
        (vision::VisionMode::Describe, true) => (
            "Скриншот",
            "vision · анализ…",
            "F8 vision",
            "Распознаю экран…",
        ),
        (vision::VisionMode::Describe, false) => (
            "Screenshot",
            "vision · analyzing…",
            "F8 vision",
            "Analyzing screen…",
        ),
        (vision::VisionMode::Ocr, true) => (
            "Текст с экрана",
            "vision · текст…",
            "Ctrl+F8 текст",
            "Распознаю текст…",
        ),
        (vision::VisionMode::Ocr, false) => (
            "Screen text",
            "vision · text…",
            "Ctrl+F8 text",
            "Recognizing text…",
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_vision_for_bgra(
    shot: slint_replay::capture::CapturedBgra,
    ep: Option<overlay_backend::config::AiEndpoint>,
    mode: vision::VisionMode,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
) {
    let uses_local_ocr = matches!(mode, vision::VisionMode::Ocr) && local_ocr_available();
    let conversation_route = if uses_local_ocr {
        AskRoute::Text
    } else {
        AskRoute::Vision
    };
    let mlx_pending = {
        let config = cfg.read();
        route_needs_mlx(AskRoute::Vision, &config)
    };
    // ===== Placeholder vision tile (mirrors the PTT tile setup) =====
    let tile = match TileWindow::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[overlay-host] F8: TileWindow::new failed: {e}");
            return;
        }
    };
    let seq = TILE_DISPLAY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let tile_id = super::next_tile_id();
    tile.set_tile_id(tile_id);
    // V5 — give the vision tile a real conversation id so its follow-up input
    // appears + PttStreamSink seeds the conversation (incl. the screenshot) on
    // done; follow-ups then route to the VISION endpoint (use_vision = true).
    let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
    tile.set_sequence(seq as i32);
    // Per-mode tile chrome. The trigger_label doubles as the "Practice" badge
    // so a test-practice answer is always visibly marked as self-check.
    // Placeholders are plain text — no hourglass glyph (tofu square on the
    // skia font fallback; project no-tofu rule).
    let ui_is_ru = cfg.read().ui_is_ru();
    let (title_s, source_s, trigger_s, placeholder_s) = vision_tile_copy(mode, ui_is_ru);
    tile.set_tile_title(SharedString::from(title_s));
    tile.set_source_label(SharedString::from(source_s));
    tile.set_trigger_label(SharedString::from(trigger_s));
    tile.set_trigger_tone(crate::ui::TileTone::Cyan);
    tile.set_convo_id(convo_id);
    tile.set_followup_busy(true);
    wire_tile_drag(&tile);
    tile.set_blocks(ModelRc::new(VecModel::from(vec![MarkdownBlock {
        kind: markdown::kind::PARAGRAPH,
        text: SharedString::from(placeholder_s),
        display_text: SharedString::from(placeholder_s),
        lang: SharedString::from(""),
        marked: false,
    }])));
    let weak_close = tile.as_weak();
    let vec_for_close = tiles.clone();
    let weak_overlay_close = weak_overlay.clone();
    let bridge_for_close = bridge.clone();
    tile.on_close_clicked(move || {
        super::abort_tile_stream(tile_id);
        if let Some(t) = weak_close.upgrade() {
            bridge_for_close.cancel_tile_request(&t);
            // Closing the tile that's being read aloud must silence it.
            super::stop_if_speaking(t.get_convo_id());
            // FIX #8 — prune this tile's conversation (no-op if none).
            bridge_for_close.drop_conversation(t.get_convo_id());
            let sequence = t.get_sequence();
            let _ = t.hide();
            slint_replay::win32::force_hide(t.window());
            vec_for_close
                .borrow_mut()
                .retain(|item| item.get_sequence() != sequence);
            refresh_open_tiles(&weak_overlay_close, &vec_for_close);
        }
    });
    let weak_pin = tile.as_weak();
    tile.on_pin_clicked(move || {
        if let Some(t) = weak_pin.upgrade() {
            let new = !t.get_pinned();
            t.set_pinned(new);
        }
    });
    let weak_max = tile.as_weak();
    tile.on_maximize_clicked(move || {
        if let Some(t) = weak_max.upgrade() {
            let Ok(hwnd) = grab_hwnd(t.window()) else {
                return;
            };
            toggle_tile_maximize(hwnd, &t);
        }
    });
    // V5 — follow-up: a question typed in the tile continues the dialog ABOUT the
    // screenshot via the VISION endpoint (use_vision = true). The conversation
    // PttStreamSink seeds on done already carries the image.
    {
        let weak_fu = tile.as_weak();
        let bridge_fu = bridge.clone();
        let events_fu = events.clone();
        let cfg_fu = cfg.clone();
        let slint_rt_fu = slint_rt.clone();
        let rt_handle_fu = rt_handle.clone();
        tile.on_followup_submitted(move |q| {
            fire_followup_ask(
                (convo_id, q.to_string()),
                weak_fu.clone(),
                &bridge_fu,
                &events_fu,
                &cfg_fu,
                &slint_rt_fu,
                &rt_handle_fu,
                conversation_route,
            );
        });
    }
    // V5 — 🔄 regenerate: re-run the screenshot query (vision endpoint) for a
    // longer / different answer when the first one was too short.
    tile.set_can_regenerate(true);
    {
        let weak_re = tile.as_weak();
        let bridge_re = bridge.clone();
        let events_re = events.clone();
        let cfg_re = cfg.clone();
        let slint_rt_re = slint_rt.clone();
        let rt_handle_re = rt_handle.clone();
        tile.on_regenerate_clicked(move || {
            fire_regenerate(
                convo_id,
                weak_re.clone(),
                &bridge_re,
                &events_re,
                &cfg_re,
                &slint_rt_re,
                &rt_handle_re,
                AskRoute::Vision,
            );
        });
    }
    // ТЗ 2026-07-06 (B) — 🧠 escalate: re-send the SAME screenshot to the smart
    // cloud. No stashing needed: the conversation already holds the base64 image
    // (PttStreamSink seeds it on Done) and `fire_regenerate` re-sends a 1-turn
    // convo verbatim. One-shot: vision tiles have no shared LiveRoute, so later
    // follow-ups return to the Vision endpoint. Gate mirrors `wire_escalate` but
    // on the VISION endpoint: only offer when the answer was local (cloud→cloud
    // is a no-op) AND a cloud bearer exists (no dead affordance), and never on
    // the OCR path (platform-local text has no cloud upgrade; also covers the
    // OCR→VLM fallback, which still enters this fn with mode == Ocr).
    if (mlx_pending || ep.as_ref().is_some_and(|e| e.is_local))
        && !cfg.read().ai_bearer.trim().is_empty()
        && !matches!(mode, vision::VisionMode::Ocr)
    {
        tile.set_can_escalate(true);
        let weak_es = tile.as_weak();
        let bridge_es = bridge.clone();
        let events_es = events.clone();
        let cfg_es = cfg.clone();
        let slint_rt_es = slint_rt.clone();
        let rt_handle_es = rt_handle.clone();
        tile.on_escalate_clicked(move || {
            // Cloud badge — parity with the text tile's 🧠 (egress stays legible).
            if let Some(t) = weak_es.upgrade() {
                t.set_trigger_label(SharedString::from(crate::tile_text::escalated_badge(
                    cfg_es.read().ui_is_ru(),
                )));
                t.set_trigger_tone(crate::ui::TileTone::Sky);
            }
            fire_regenerate(
                convo_id,
                weak_es.clone(),
                &bridge_es,
                &events_es,
                &cfg_es,
                &slint_rt_es,
                &rt_handle_es,
                AskRoute::Cloud,
            );
        });
    }
    // V5 — 🎤 voice follow-up (record → STT → ask via the VISION endpoint, so
    // the spoken question stays about the screenshot; escalate above is one-shot
    // and does not re-route this).
    wire_voice_followup(&tile, convo_id, live_route(conversation_route), cfg);
    wire_copy(&tile, convo_id, bridge);
    wire_speak(&tile, convo_id, bridge);
    present_tile_window(&tile);
    apply_tile_hwnd_with_monitor(&tile);
    let weak_for_stream = tile.as_weak();
    let weak_for_title = tile.as_weak();
    tiles.borrow_mut().push(tile);
    refresh_open_tiles(weak_overlay, tiles);

    // ===== OCR (read-aloud) — platform-local engine, NOT the VLM =====
    // Keep both native engines off the UI thread. Windows still falls through
    // to the configured VLM when Tesseract is absent; Apple Vision is built in.
    if uses_local_ocr {
        let weak_ocr = weak_for_stream.clone();
        let bridge_ocr = bridge.clone();
        let (bgra, w, h) = (shot.bgra, shot.width, shot.height);
        rt_handle.spawn(async move {
            let res = tokio::task::spawn_blocking(move || run_local_ocr(&bgra, w, h)).await;
            let text = match res {
                Ok(Ok(text)) => Ok(text),
                Ok(Err(e)) => {
                    // Detail to the local log only; the tile names a cause
                    // only when the user can fix it.
                    diag!("[overlay-host] OCR failed: {e:#}");
                    Err(e
                        .downcast_ref::<overlay_backend::ocr::OcrFailure>()
                        .map(|failure| ocr_failure_text(failure, ui_is_ru)))
                }
                Err(e) => {
                    diag!("[overlay-host] OCR task join error: {e}");
                    Err(None)
                }
            };
            let _ = slint::invoke_from_event_loop(move || match text {
                Ok(text) => super::fill_ocr_tile(weak_ocr, convo_id, &bridge_ocr, &text, ui_is_ru),
                Err(detail) => super::fill_ocr_error_tile(weak_ocr, ui_is_ru, detail.as_deref()),
            });
        });
        return;
    }

    // Past the OCR branch we need a real endpoint. It is `Some` for every VLM
    // mode; it is `None` only for an OCR request whose engine vanished after the
    // `fire_f8` check (TOCTOU — e.g. an AV quarantine of the user-writable
    // engine dir mid-drag). Show a generic tile instead of calling the VLM with
    // empty credentials.
    if ep.is_none() && !mlx_pending {
        ptt_tile_error(
            weak_for_title.clone(),
            if ui_is_ru {
                "OCR недоступен."
            } else {
                "OCR is unavailable."
            },
            ui_is_ru,
        );
        return;
    }
    if ep
        .as_ref()
        .is_some_and(|endpoint| !endpoint.accepts_images())
    {
        ptt_tile_error(
            weak_for_title.clone(),
            if ui_is_ru {
                "Выбранный AI-провайдер не принимает снимки экрана."
            } else {
                "The selected AI provider does not accept screenshots."
            },
            ui_is_ru,
        );
        return;
    }

    // ===== 4. Snapshot what the streaming task needs =====
    // Feature #3/#4 — describe vs translate prompt (translate appends the IPA
    // phonetics suffix when the user enabled it). Computed sync (UI thread) so the
    // async task below just sends the finished string.
    // Per-mode prompt (sync on the UI thread; the async task just sends it):
    //  - Translate → the RU rewrite prompt (+ IPA suffix if enabled).
    //  - TestPractice → built below from `response_language` (answer + short why).
    //  - Describe → the default capture prompt.
    let response_language = cfg.read().response_language.clone();
    let prompt = match mode {
        vision::VisionMode::Translate => vision::translate_prompt(cfg.read().vision_phonetics),
        vision::VisionMode::TestPractice => String::new(),
        vision::VisionMode::Describe => vision::DEFAULT_VISION_PROMPT.to_string(),
        vision::VisionMode::Ocr => vision::OCR_VISION_PROMPT.to_string(),
    };
    // Profile/persona applies ONLY to Describe (v0.10.5). Translate is a pure
    // translation task; TestPractice is a factual answer — a persona would
    // distort both, so they stay profile-free.
    // F8 Describe also folds in approved memory; only the cheap base-context clone
    // happens here — the blocking catalog read is deferred into the stream task
    // below so it never freezes the UI. ТЗ 2026-07-06 (A) — no user question on a
    // screenshot Describe → recency block (None).
    let describe_base = if matches!(mode, vision::VisionMode::Describe) {
        Some(cfg.read().meeting_context.clone())
    } else {
        None
    };
    let (journal_for_loop, health_for_stream) = {
        let s = slint_replay::runtime_state::lock(slint_rt);
        (s.journal.clone(), s.health.clone())
    };
    let bridge_for_task = bridge.clone();
    let events_inner = events.clone();
    let cfg_for_task = cfg.clone();
    let slint_rt_for_cost = slint_rt.clone();

    // ===== 5. Encode the frame off-thread, then stream the vision answer =====
    let task = rt_handle.spawn(async move {
        let ep = if mlx_pending {
            let cfg_for_resolve = cfg_for_task.clone();
            match tokio::task::spawn_blocking(move || {
                resolve_route_endpoint(AskRoute::Vision, &cfg_for_resolve)
            })
            .await
            {
                Ok(Ok(endpoint)) => endpoint,
                Ok(Err(())) | Err(_) => {
                    show_mlx_runtime_error(weak_for_title.clone(), ui_is_ru);
                    return;
                }
            }
        } else if let Some(endpoint) = ep {
            endpoint
        } else {
            return;
        };
        let model = ep.model.clone();
        let cost_free = ep.is_cost_free();
        let cost_apply: overlay_backend::runtime::CostApplyFn = Box::new(move |micro| {
            // Local, Codex and the owner's P100 subscription are free; billed
            // cloud vision is unchanged.
            let micro = if cost_free { 0 } else { micro };
            let mut state = slint_replay::runtime_state::lock(&slint_rt_for_cost);
            state.session_cost_microcents = state.session_cost_microcents.saturating_add(micro);
            overlay_backend::ai::microcents_to_usd(state.session_cost_microcents)
        });
        let (bgra, w, h) = (shot.bgra, shot.width, shot.height);
        let gateway = ep.is_unmetered_remote();
        let data_url = match tokio::task::spawn_blocking(move || {
            // Stringify the error inside the closure: Box<dyn Error> isn't Send,
            // but spawn_blocking requires a Send return.
            if gateway {
                slint_replay::capture::p100_jpeg_data_url(&bgra, w, h)
            } else {
                slint_replay::capture::bgra_to_jpeg_data_url(&bgra, w, h)
            }
            .map_err(|e| e.to_string())
        })
        .await
        {
            Ok(Ok(u)) => u,
            Ok(Err(e)) => {
                // Detail to the local log only; the tile message stays generic
                // for consistency with classify_ai_error (the encode error is
                // local image data, but this is the one streaming path that
                // didn't route through a sanitizer).
                diag!("[overlay-host] F8 encode failed: {e}");
                ptt_tile_error(
                    weak_for_title.clone(),
                    if ui_is_ru {
                        "Не удалось обработать кадр экрана."
                    } else {
                        "Couldn't process the screen capture."
                    },
                    ui_is_ru,
                );
                return;
            }
            Err(e) => {
                diag!("[overlay-host] F8 encode task failed: {e}");
                ptt_tile_error(
                    weak_for_title.clone(),
                    if ui_is_ru {
                        "Сбой кодирования кадра."
                    } else {
                        "Screen capture encoding failed."
                    },
                    ui_is_ru,
                );
                return;
            }
        };
        // Blocking catalog read runs here (off the event loop) — see the
        // describe_base snapshot above (audit C2/G2).
        let vision_context = match describe_base {
            Some(raw) => overlay_backend::memory::context_for_meeting(&raw, None),
            None => String::new(),
        };
        let (messages, usr_full, sys_full) = match mode {
            vision::VisionMode::TestPractice => (
                vision::build_test_practice_request(&data_url, &response_language),
                "Вопрос со скриншота — разбери для самопроверки.".to_string(),
                vision::test_practice_prompt(&response_language),
            ),
            _ => (
                vision::build_vision_request_with_context(&data_url, &prompt, &vision_context),
                prompt,
                vision_context,
            ),
        };
        // Dedicated per-tile sink (convo_id = -1 → no conversation fold) so a
        // vision answer streams independently of any live text answer.
        let sink: Arc<dyn RuntimeEvents> = Arc::new(PttStreamSink::new(
            bridge_for_task.clone(),
            events_inner.clone(),
            weak_for_stream,
            convo_id,
            user_turn_markdown(&usr_full),
            messages.clone(),
        ));
        // Audit D1 — the SAME purpose must tag the paired AiResponse that
        // ask_stream_loop journals (previously hardcoded "live_ask" there).
        let purpose = "vision_ask";
        if let Some(j) = journal_for_loop.as_ref() {
            j.write(&journal::JournalEvent::AiRequest {
                unix_ms: journal::now_unix_ms(),
                purpose,
                model: &model,
                system_prompt: &sys_full,
                user_prompt: &usr_full,
                attached_screenshot: true,
                input_tokens_est: (usr_full.chars().count() as u64) / 4,
            });
        }
        let t0 = std::time::Instant::now();
        let ai_rx = ai::stream_chat_endpoint(ep, messages, vision::VISION_MAX_TOKENS);
        overlay_backend::runtime::ask_stream_loop(
            sink,
            ai_rx,
            model,
            purpose,
            cost_free,
            sys_full,
            usr_full,
            journal_for_loop,
            health_for_stream,
            t0,
            cost_apply,
        )
        .await;
    });
    super::register_tile_stream(tile_id, task.abort_handle());
}

#[cfg(test)]
mod tests {
    use super::vision_tile_copy;
    use overlay_backend::vision::VisionMode;

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn capture_drag_ignores_stray_up_and_delivers_first_rectangle() {
        use slint::platform::{PointerEventButton, WindowEvent};
        use slint::{ComponentHandle, LogicalPosition};
        use std::{cell::Cell, rc::Rc};

        i_slint_backend_testing::init_no_event_loop();
        let overlay = super::CaptureOverlay::new().unwrap();
        let selected = Rc::new(Cell::new(None));
        let result = selected.clone();
        overlay.on_region_selected(move |x1, y1, x2, y2| result.set(Some((x1, y1, x2, y2))));
        let window = overlay.window();
        window.set_size(slint::PhysicalSize::new(1024, 768));
        overlay.show().unwrap();
        window.dispatch_event(WindowEvent::WindowActiveChanged(false));
        let button = PointerEventButton::Left;
        let start = LogicalPosition::new(505., 366.);
        let end = LogicalPosition::new(145., 246.);
        window.dispatch_event(WindowEvent::PointerReleased {
            position: start,
            button,
        });
        assert_eq!(selected.get(), None);
        window.dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button,
        });
        assert!(overlay.get_dragging());
        window.dispatch_event(WindowEvent::PointerMoved { position: end });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: end,
            button,
        });
        assert_eq!(selected.get(), Some((145., 246., 505., 366.)));
        assert!(!overlay.get_dragging());

        // Some window systems coalesce a fast drag into just a press and release.
        selected.set(None);
        window.dispatch_event(WindowEvent::PointerPressed {
            position: end,
            button,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: start,
            button,
        });
        assert_eq!(selected.get(), Some((145., 246., 505., 366.)));
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn capture_drag_finishes_once_and_releases_both_images() {
        use slint::ComponentHandle;
        use std::{cell::Cell, rc::Rc};

        i_slint_backend_testing::init_no_event_loop();
        let win = super::CaptureOverlay::new().unwrap();
        let selected = Rc::new(Cell::new(0));
        for cancel in [true, false] {
            let frame = slint_replay::capture::CapturedBgra {
                width: 20,
                height: 20,
                bgra: vec![33; 20 * 20 * 4],
            };
            win.set_frozen(super::bgra_to_slint_image(&frame.bgra, 20, 20));
            win.show().unwrap();
            let count = selected.clone();
            super::bind_capture_frame(&win, frame, move |_, image, _| {
                assert_eq!(image.bgra.len(), 20 * 20 * 4);
                count.set(count.get() + 1);
            });
            assert!(win.get_shown());
            win.set_dragging(true);
            if cancel {
                win.invoke_cancelled();
            }
            win.invoke_region_selected(0., 0., 20., 20.);
            win.invoke_region_selected(0., 0., 20., 20.);
            win.invoke_cancelled();
            assert_eq!(selected.get(), i32::from(!cancel));
            assert_eq!(Rc::strong_count(&selected), 1);
            assert!(!win.get_shown() && !win.get_dragging());
            assert_eq!(win.get_frozen().size().width, 0);
        }
    }

    #[test]
    fn fixable_ocr_failures_name_the_step_in_both_languages() {
        use overlay_backend::ocr::OcrFailure;
        let missing = OcrFailure::MissingLanguageData("tesseract-data-rus".into());
        assert_eq!(
            super::ocr_failure_text(&missing, false),
            "Text recognition has no language data. Install tesseract-data-rus, then press Ctrl+F8 again."
        );
        assert!(super::ocr_failure_text(&missing, true).contains("Установите tesseract-data-rus"));
        assert!(super::ocr_failure_text(&OcrFailure::TimedOut, false).contains("smaller region"));
        assert!(super::ocr_failure_text(&OcrFailure::TimedOut, true).contains("поменьше"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_capture_only_cancellation_is_silent() {
        use slint_replay::native::screen::RegionSelectionError;
        assert_eq!(
            super::linux_capture_error_copy(Some(RegionSelectionError::Cancelled)),
            None
        );
        for error in [
            Some(RegionSelectionError::SlurpMissing),
            Some(RegionSelectionError::SlurpFailed),
            Some(RegionSelectionError::TimedOut),
            None,
        ] {
            let copy = super::linux_capture_error_copy(error);
            assert!(copy.is_some_and(|(ru, en)| {
                ru.contains("сочетание клавиш") && en.contains("capture shortcut again")
            }));
        }
    }

    #[test]
    fn deterministic_vision_copy_follows_ui_language() {
        assert_eq!(
            vision_tile_copy(VisionMode::Describe, false).0,
            "Screenshot"
        );
        assert_eq!(
            vision_tile_copy(VisionMode::Ocr, false).3,
            "Recognizing text…"
        );
        assert_eq!(vision_tile_copy(VisionMode::Translate, true).0, "Перевод");
        assert_eq!(
            vision_tile_copy(VisionMode::TestPractice, true).3,
            "Решаю вопрос…"
        );
    }
}
