#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

const HOST: &str = include_str!("../src/bin/overlay_host_windows.rs");

#[test]
fn clean_host_shutdown_stops_the_owned_mlx_child() {
    let enter_lock = HOST
        .find("LockAction::EnterDeepLock")
        .expect("missing deep-lock transition");
    assert!(HOST[enter_lock..].contains("stop_mlx_model();"));
    let event_loop = HOST
        .find("let result = slint::run_event_loop_until_quit();")
        .expect("missing canonical event loop exit");
    let stop = HOST[event_loop..]
        .find("stop_mlx_model();")
        .expect("clean shutdown must stop MLX")
        + event_loop;
    let runtime_shutdown = HOST
        .find("tokio_rt.shutdown_timeout")
        .expect("missing runtime teardown");
    assert!(event_loop < stop && stop < runtime_shutdown);
}
