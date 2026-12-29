//! Inactivity expiry for native answer tiles.

use std::cell::{Cell, RefCell};
#[cfg(windows)]
use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use overlay_backend::config::SharedConfig;
use slint::private_unstable_api::re_exports::{WindowInner, WindowKind};
use slint::winit_030::winit::dpi::PhysicalPosition;
use slint::winit_030::winit::event::{ElementState, TouchPhase, WindowEvent};
use slint::{ComponentHandle, Timer, TimerMode, Weak, Window};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, WM_ENTERMENULOOP, WM_EXITMENULOOP, WM_NCDESTROY, WM_SHOWWINDOW,
};

#[cfg(windows)]
use crate::grab_hwnd;
use crate::{kbd_shortcuts, CaptureOverlay, TileWindow};
#[cfg(target_os = "macos")]
use slint_replay::native::window::{is_tracking_input, mouse_button_down, tile_is_visible};

#[derive(Clone)]
struct Environment {
    config: SharedConfig,
    // Existing tiles also need to notice a picker created after them.
    capture_overlay: std::rc::Weak<RefCell<Option<CaptureOverlay>>>,
}

thread_local! {
    static ENVIRONMENT: RefCell<Option<Environment>> = const { RefCell::new(None) };
}

pub(crate) fn configure_native_tile_idle(
    config: &SharedConfig,
    capture_overlay: &Rc<RefCell<Option<CaptureOverlay>>>,
) {
    ENVIRONMENT.with(|environment| {
        environment.replace(Some(Environment {
            config: config.clone(),
            capture_overlay: Rc::downgrade(capture_overlay),
        }));
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Deadline {
    seconds: i32,
    at: Instant,
}

impl Deadline {
    fn update(
        current: Option<Self>,
        now: Instant,
        seconds: i32,
        held: bool,
        activity: bool,
    ) -> Option<Self> {
        let seconds = seconds.clamp(0, 600);
        if held || seconds == 0 {
            return None;
        }
        current
            .filter(|deadline| deadline.seconds == seconds && !activity)
            .or_else(|| {
                Some(Self {
                    seconds,
                    at: now + Duration::from_secs(seconds as u64),
                })
            })
    }

    fn remaining_tenths(self, now: Instant) -> i32 {
        self.at
            .saturating_duration_since(now)
            .as_nanos()
            .div_ceil(100_000_000) as i32
    }
}

#[derive(Default)]
struct Interaction {
    pointer: Cell<Option<PhysicalPosition<f64>>>,
    mouse_held: Cell<bool>,
    touches: RefCell<HashSet<u64>>,
}

impl Interaction {
    fn record_pointer(&self, position: PhysicalPosition<f64>, scale: f64) -> bool {
        let threshold = 2.0 * scale;
        let moved = self.pointer.get().is_none_or(|previous| {
            let dx = position.x - previous.x;
            let dy = position.y - previous.y;
            dx * dx + dy * dy >= threshold * threshold
        });
        if moved {
            self.pointer.set(Some(position));
        }
        moved
    }

    fn record(&self, window: &Window, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.record_pointer(*position, f64::from(window.scale_factor()))
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointer.set(None);
                false
            }
            WindowEvent::MouseInput { state, .. } => {
                self.mouse_held
                    .set(*state == ElementState::Pressed || mouse_button_down());
                true
            }
            WindowEvent::Touch(touch) => {
                let mut touches = self.touches.borrow_mut();
                match touch.phase {
                    TouchPhase::Started => {
                        touches.insert(touch.id);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        touches.remove(&touch.id);
                    }
                    TouchPhase::Moved => {}
                }
                true
            }
            WindowEvent::Focused(false) => {
                self.touches.borrow_mut().clear();
                false
            }
            WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput {
                is_synthetic: false,
                ..
            }
            | WindowEvent::Ime(_) => true,
            _ => false,
        }
    }

    fn held(&self) -> bool {
        // The native window may lose capture before Winit delivers mouse-up.
        if self.mouse_held.get() && !mouse_button_down() {
            self.mouse_held.set(false);
        }
        self.mouse_held.get() || !self.touches.borrow().is_empty()
    }
}

#[cfg(windows)]
fn mouse_button_down() -> bool {
    [VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 })
}

#[cfg(windows)]
const IDLE_SUBCLASS_ID: usize = 0x55F1_0004;

#[cfg(windows)]
#[derive(Clone, Copy, Default)]
struct NativeActivity {
    revision: u64,
    menu_open: bool,
}

#[cfg(windows)]
#[derive(Default)]
struct NativeTiles {
    windows: HashMap<isize, NativeActivity>,
    revision: u64,
}

#[cfg(windows)]
impl NativeTiles {
    fn record(&mut self, hwnd: isize, menu_open: Option<bool>) {
        self.revision = self.revision.wrapping_add(1);
        let activity = self.windows.entry(hwnd).or_default();
        activity.revision = self.revision;
        if let Some(menu_open) = menu_open {
            activity.menu_open = menu_open;
        }
    }
}

#[cfg(windows)]
thread_local! {
    // Owned by the UI thread and removed on WM_NCDESTROY, even if the tile
    // remains in read-aloud undo. COMCTL32 v5 lacks GetWindowSubclass by name.
    static NATIVE_TILES: RefCell<NativeTiles> = RefCell::new(NativeTiles::default());
}

// Native context menus can run their own message loop, and capture can hide
// and re-show a tile in the same UI turn. Preserve those transitions between
// timer ticks.
#[cfg(windows)]
unsafe extern "system" fn track_native_activity(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _ref_data: usize,
) -> LRESULT {
    let key = hwnd.0 as isize;
    unsafe {
        match message {
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(track_native_activity), id);
                let _ = NATIVE_TILES.try_with(|tiles| tiles.borrow_mut().windows.remove(&key));
            }
            WM_ENTERMENULOOP | WM_EXITMENULOOP | WM_SHOWWINDOW => {
                let menu_open = match message {
                    WM_ENTERMENULOOP => Some(true),
                    WM_EXITMENULOOP => Some(false),
                    _ => None,
                };
                let _ = NATIVE_TILES.try_with(|tiles| tiles.borrow_mut().record(key, menu_open));
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

#[cfg(windows)]
fn native_activity(hwnd: HWND) -> Option<NativeActivity> {
    let key = hwnd.0 as isize;
    let snapshot = || NATIVE_TILES.with(|tiles| tiles.borrow().windows.get(&key).copied());
    if let Some(activity) = snapshot() {
        return Some(activity);
    }

    // Do not borrow the registry across a Win32 call that could dispatch a
    // nested window message. Keep the tile paused if subclassing fails.
    NATIVE_TILES.with(|tiles| tiles.borrow_mut().record(key, None));
    let installed =
        unsafe { SetWindowSubclass(hwnd, Some(track_native_activity), IDLE_SUBCLASS_ID, 0) };
    if !installed.as_bool() {
        NATIVE_TILES.with(|tiles| tiles.borrow_mut().windows.remove(&key));
        return None;
    }
    snapshot()
}

#[cfg(windows)]
fn visible_on_desktop(hwnd: HWND) -> bool {
    // Native capture and virtual-desktop switching can hide a window while
    // Slint still considers it shown. Stealth realization starts off-screen.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL).0.is_null()
        {
            return false;
        }
        let mut cloaked = 0_u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        cloaked == 0
    }
}

struct TileIdle {
    tile: Weak<TileWindow>,
    environment: Environment,
    display: Timer,
    expiry: Timer,
    deadline: Cell<Option<Deadline>>,
    #[cfg(windows)]
    native_revision: Cell<u64>,
    interaction: Interaction,
}

impl TileIdle {
    fn held(&self, tile: &TileWindow) -> bool {
        tile.get_followup_busy()
            || tile.get_term_busy()
            || tile.get_voice_recording()
            || tile.get_speak_active()
            || tile.get_speak_loading()
            || tile.get_pinned()
            || !tile.get_followup_text().is_empty()
            || tile.get_capture_pending()
            || tile.get_marked_count() > 0
            || self.interaction.held()
            || WindowInner::from_pub(tile.window())
                .active_popups()
                .iter()
                .any(|popup| !matches!(popup.window_kind, WindowKind::ToolTip))
            || self.environment.config.read().suppress_tiles
            || self
                .environment
                .capture_overlay
                .upgrade()
                .is_some_and(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|overlay| overlay.get_shown())
                })
    }

    fn refresh(self: &Rc<Self>, tile: &TileWindow, now: Instant, activity: bool) {
        let seconds = tile.get_tile_idle_seconds();
        if !tile.window().is_visible() || seconds <= 0 {
            self.stop();
            return;
        }

        #[cfg(windows)]
        let (native_held, native_changed) = grab_hwnd(tile.window())
            .ok()
            .and_then(|hwnd| native_activity(hwnd).map(|state| (hwnd, state)))
            .map_or((true, false), |(hwnd, state)| {
                let changed = self.native_revision.replace(state.revision) != state.revision;
                (state.menu_open || !visible_on_desktop(hwnd), changed)
            });
        #[cfg(target_os = "macos")]
        let (native_held, native_changed) = (
            is_tracking_input() || !tile_is_visible(tile.window()),
            false,
        );
        let current = self.deadline.get();
        let next = Deadline::update(
            current,
            now,
            seconds,
            native_held || self.held(tile),
            activity || native_changed,
        );
        if current != next {
            self.deadline.set(next);
            if let Some(deadline) = next {
                self.arm_expiry(deadline.at.saturating_duration_since(now));
            } else {
                self.expiry.stop();
            }
        }
        let remaining = next.map_or(-1, |deadline| deadline.remaining_tenths(now));
        if tile.get_tile_idle_deciseconds() != remaining {
            tile.set_tile_idle_deciseconds(remaining);
        }
    }

    fn sync_setting(self: &Rc<Self>, tile: &TileWindow) {
        self.refresh(tile, Instant::now(), false);
        if self.display.running()
            || !tile.window().is_visible()
            || tile.get_tile_idle_seconds() <= 0
        {
            return;
        }
        let weak = Rc::downgrade(self);
        self.display
            .start(TimerMode::Repeated, Duration::from_millis(100), move || {
                let Some(idle) = weak.upgrade() else { return };
                if let Some(tile) = idle.tile.upgrade() {
                    idle.refresh(&tile, Instant::now(), false);
                } else {
                    idle.stop();
                }
            });
    }

    fn arm_expiry(self: &Rc<Self>, delay: Duration) {
        let weak = Rc::downgrade(self);
        self.expiry.start(TimerMode::SingleShot, delay, move || {
            let Some(idle) = weak.upgrade() else { return };
            let Some(tile) = idle.tile.upgrade() else {
                idle.stop();
                return;
            };

            // Recheck every hold condition, including property changes between
            // display ticks. Only the one-shot can close the tile.
            let now = Instant::now();
            idle.refresh(&tile, now, false);
            if let Some(deadline) = idle.deadline.get() {
                if now >= deadline.at {
                    idle.stop();
                    tile.invoke_close_clicked();
                } else if !idle.expiry.running() {
                    idle.arm_expiry(deadline.at.saturating_duration_since(now));
                }
            }
        });
    }

    fn stop(&self) {
        self.deadline.set(None);
        self.expiry.stop();
        self.display.stop();
    }
}

pub(super) fn install(tile: &TileWindow) {
    let Some(environment) = ENVIRONMENT.with(|environment| environment.borrow().clone()) else {
        kbd_shortcuts::install(tile.window());
        return;
    };
    let seconds = environment.config.read().omarchy_tile_idle_seconds.min(600) as i32;
    tile.set_tile_idle_seconds(seconds);
    tile.set_tile_idle_deciseconds(-1);

    let idle = Rc::new(TileIdle {
        tile: tile.as_weak(),
        environment,
        display: Timer::default(),
        expiry: Timer::default(),
        deadline: Cell::new(None),
        #[cfg(windows)]
        native_revision: Cell::new(0),
        interaction: Interaction::default(),
    });
    let for_setting = idle.clone();
    tile.on_tile_idle_setting_updated(move || {
        if let Some(tile) = for_setting.tile.upgrade() {
            for_setting.sync_setting(&tile);
        }
    });
    let weak = Rc::downgrade(&idle);
    // The tile's setting callback owns the timers. Input and timer callbacks
    // refer back weakly, so even a pending expiry cannot keep a tile alive.
    kbd_shortcuts::install_with_observer(tile.window(), move |window, event| {
        let Some(idle) = weak.upgrade() else { return };
        if idle.interaction.record(window, event) {
            if let Some(tile) = idle.tile.upgrade() {
                idle.refresh(&tile, Instant::now(), true);
            }
        }
    });
    idle.sync_setting(tile);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[cfg(windows)]
    #[test]
    fn window_activity_survives_visibility_changes_and_resets_on_handle_reuse() {
        let mut tiles = NativeTiles::default();
        let hwnd = 1;
        tiles.record(hwnd, None);
        let registered = tiles.windows[&hwnd].revision;
        tiles.record(hwnd, Some(true));
        tiles.record(hwnd, None);
        let in_menu = tiles.windows[&hwnd];
        assert!(in_menu.menu_open);
        assert_ne!(in_menu.revision, registered);
        tiles.record(hwnd, Some(false));
        assert!(!tiles.windows[&hwnd].menu_open);
        assert_ne!(tiles.windows[&hwnd].revision, in_menu.revision);

        tiles.record(hwnd, Some(true));
        let destroyed = tiles.windows.remove(&hwnd).unwrap();
        tiles.record(hwnd, None);
        let reused = tiles.windows[&hwnd];
        assert!(!reused.menu_open);
        assert_ne!(reused.revision, destroyed.revision);
    }

    #[test]
    fn deadline_uses_elapsed_time_and_rounds_up_tenths_until_expiry() {
        let start = Instant::now();
        let deadline = Deadline::update(None, start, 30, false, false).unwrap();
        assert_eq!(deadline.remaining_tenths(start), 300);
        assert_eq!(
            deadline.remaining_tenths(start + Duration::from_millis(25123)),
            49
        );
        assert_eq!(
            deadline.remaining_tenths(deadline.at - Duration::from_nanos(1)),
            1
        );
        assert_eq!(deadline.remaining_tenths(deadline.at), 0);
        assert_eq!(
            deadline.remaining_tenths(deadline.at + Duration::from_secs(3)),
            0
        );
        assert_eq!(
            Deadline::update(Some(deadline), deadline.at, 30, false, false),
            Some(deadline),
        );
    }

    #[test]
    fn activity_hold_and_conceal_restart_with_the_full_period() {
        let start = Instant::now();
        let deadline = Deadline::update(None, start, 5, false, false).unwrap();
        let activity = deadline.at - Duration::from_millis(50);
        let restarted = Deadline::update(Some(deadline), activity, 5, false, true).unwrap();
        assert_eq!(restarted.at, activity + Duration::from_secs(5));
        assert_eq!(
            Deadline::update(Some(restarted), activity, 5, true, false),
            None
        );
        let resume = restarted.at + Duration::from_secs(1);
        let resumed = Deadline::update(None, resume, 5, false, false).unwrap();
        assert_eq!(resumed.at, resume + Duration::from_secs(5));
        // A hide and reveal between two ticks still invalidates the old deadline.
        let concealed = Deadline::update(Some(resumed), resumed.at, 5, false, true).unwrap();
        assert_eq!(concealed.at, resumed.at + Duration::from_secs(5));
    }

    #[test]
    fn changing_timeout_rearms_and_zero_disables_expiry() {
        let start = Instant::now();
        let deadline = Deadline::update(None, start, 999, false, false).unwrap();
        assert_eq!(deadline.remaining_tenths(start), 6000);
        let change = start + Duration::from_secs(10);
        let short = Deadline::update(Some(deadline), change, 1, false, false).unwrap();
        assert_eq!(short.at, change + Duration::from_secs(1));
        assert_eq!(Deadline::update(Some(short), change, 0, false, false), None);
    }

    #[test]
    fn stationary_pointer_and_small_jitter_do_not_reset_the_deadline() {
        let interaction = Interaction::default();
        let at = |x| PhysicalPosition::new(x, 100.0);
        assert!(interaction.record_pointer(at(100.0), 1.5));
        assert!(!interaction.record_pointer(at(100.0), 1.5));
        assert!(!interaction.record_pointer(at(101.0), 1.5));
        assert!(!interaction.record_pointer(at(102.0), 1.5));
        assert!(interaction.record_pointer(at(103.0), 1.5));
        assert!(!interaction.record_pointer(at(103.0), 1.5));
    }
}
