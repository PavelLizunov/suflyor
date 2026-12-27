//! Run with `cargo test --test hermes_plugin_smoke -- --ignored`.
//! Exercise the public installer and its environment lookup on synthetic files.
//! Keep "install" out of the binary name to avoid Windows UAC installer detection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[test]
#[ignore]
fn install_into_scratch_hermes_home() {
    // Set the variable only in the child. The caller may have a live Hermes
    // profile, an empty override, or no override at all.
    const CHILD: &str = "SUFLYOR_HERMES_FIXTURE";
    let Some(home) = std::env::var_os(CHILD) else {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::write(
            root.join("config.yaml"),
            "# fixture\nplugins:\n  enabled:\n    - existing\n",
        )
        .unwrap();
        std::fs::write(root.join(".env"), "UNRELATED=keep\n").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "install_into_scratch_hermes_home"])
            .env(CHILD, root)
            .env("HERMES_HOME", root)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(root.join("plugins/suflyor/plugin.yaml").is_file());
        return;
    };
    let root = std::path::Path::new(&home);
    assert!(root.is_absolute());
    assert_eq!(
        overlay_backend::hermes_install::hermes_home().as_deref(),
        Some(root)
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".env")).unwrap(),
        "UNRELATED=keep\n"
    );
    let status =
        overlay_backend::hermes_install::install_plugin("http://127.0.0.1:8654", "smoke-token-123")
            .expect("install_plugin failed");
    assert_eq!(
        status,
        overlay_backend::hermes_install::PluginInstalled::Enabled
    );

    let yaml = std::fs::read_to_string(root.join("plugins/suflyor/plugin.yaml"))
        .expect("plugin.yaml written");
    assert!(yaml.contains("name: suflyor"));
    let init = std::fs::read_to_string(root.join("plugins/suflyor/__init__.py"))
        .expect("__init__.py written");
    assert!(init.contains("def register(ctx)"));
    let env = std::fs::read_to_string(root.join(".env")).expect(".env written");
    assert!(env.contains("UNRELATED=keep"));
    assert!(env.contains("SUFLYOR_BRIDGE_TOKEN=smoke-token-123"));
    let cfg = std::fs::read_to_string(root.join("config.yaml")).expect("config.yaml written");
    assert!(cfg.contains("- existing"));
    assert!(cfg.contains("- suflyor"));

    // Second run must be idempotent and report the already-enabled path.
    let again =
        overlay_backend::hermes_install::install_plugin("http://127.0.0.1:8654", "smoke-token-123")
            .expect("re-install failed");
    assert_eq!(
        again,
        overlay_backend::hermes_install::PluginInstalled::Updated
    );

    // «Взять ключ из локального Hermes»: first run creates api_server+key,
    // second run reads the SAME key back without touching the file.
    let (key1, changed1) =
        overlay_backend::hermes_install::ensure_api_server().expect("api setup failed");
    assert!(changed1);
    assert!(!key1.is_empty());
    let (key2, changed2) =
        overlay_backend::hermes_install::ensure_api_server().expect("api re-read failed");
    assert!(!changed2);
    assert!(key1 == key2);
    let cfg2 = std::fs::read_to_string(root.join("config.yaml")).expect("config re-read");
    assert!(cfg2.contains("api_server:"));
    assert!(cfg2.contains("enabled: true"));
}
