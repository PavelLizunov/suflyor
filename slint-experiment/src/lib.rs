//! Shared modules for the slint-experiment crate's multiple binaries.
//!
//! Each binary (`slint-replay`, `overlay-spike`, `markdown-spike`,
//! `overlay-host`) is its own compilation unit but reuses code from
//! this library — primarily the `win32` HWND helpers, the
//! `app_state` shared-state module for the multi-window plumbing,
//! and (Phase E1) the `runtime_state` + `slint_events` modules that
//! wire the overlay-host binary to overlay-backend's ported fns.

pub mod app_state;
pub mod capture;
pub mod lock_menu;
pub mod logging;
pub mod markdown;
pub mod math_display;
pub mod native;
#[cfg(all(unix, feature = "remote-ui"))]
pub mod remote_ui;
pub mod runtime_state;
pub mod session_namer;
pub mod slint_events;
pub mod slint_session;
#[cfg(windows)]
pub mod tray;
pub mod win32;

/// Share the generated components across the host, demos and headless tests.
/// Match build.rs: a remote-only host uses its own window API instead.
/// Keep window tests in the host or integration targets. They link this
/// library, so the library unit-test harness need not compile the UI again.
#[cfg(not(test))]
#[cfg(any(not(feature = "remote-ui"), feature = "demo-binaries"))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    clippy::nursery,
    clippy::all
)]
pub mod ui {
    slint::include_modules!();
}

#[cfg(test)]
mod calendar_dependency_tests;
