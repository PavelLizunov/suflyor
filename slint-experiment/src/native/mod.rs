//! Compile-time selected native UI and capture adapters.
//!
//! Both supported platforms expose empty-filtered `read_text`, result-aware
//! `set_text`, and best-effort `write_text` / `clear` clipboard operations.

#[cfg(windows)]
#[path = "windows/clipboard.rs"]
pub mod clipboard;

#[cfg(target_os = "macos")]
#[path = "macos/clipboard.rs"]
pub mod clipboard;

#[cfg(target_os = "linux")]
#[path = "linux/clipboard.rs"]
pub mod clipboard;

#[cfg(target_os = "linux")]
#[path = "linux/desktop.rs"]
pub mod desktop;
#[cfg(target_os = "linux")]
#[path = "linux/displays.rs"]
mod displays;
#[cfg(target_os = "linux")]
#[path = "linux/screen.rs"]
pub mod screen;
#[cfg(all(target_os = "linux", not(feature = "remote-ui")))]
#[path = "linux/window.rs"]
pub mod window;
// The Omarchy plugin build: windows are shell layers, placed through suflyord's
// remote windows instead of Hyprland clients.
#[cfg(all(target_os = "linux", feature = "remote-ui"))]
#[path = "remote/window.rs"]
pub mod window;

#[cfg(windows)]
#[path = "windows/lifecycle.rs"]
pub mod lifecycle;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "macos/lifecycle.rs"]
pub mod lifecycle;

#[cfg(target_os = "linux")]
#[path = "linux/status.rs"]
pub mod status;

#[cfg(target_os = "macos")]
#[path = "macos/status.rs"]
pub mod status;

#[cfg(target_os = "macos")]
#[path = "macos/window.rs"]
pub mod window;

#[cfg(windows)]
#[path = "windows/screen.rs"]
pub mod screen;

#[cfg(target_os = "macos")]
#[path = "macos/screen.rs"]
pub mod screen;
