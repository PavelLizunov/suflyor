// macOS Settings for pinned, on-demand MLX models.

use super::super::settings_ai::{refresh_mlx_activity, MlxRole as Role};
use super::{ComponentHandle, SettingsWindow, SharedString};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

static TEXT_SLOT_GEN: AtomicU64 = AtomicU64::new(1);
static VISION_SLOT_GEN: AtomicU64 = AtomicU64::new(1);

impl Role {
    fn total_size(self) -> u64 {
        use overlay_backend::mlx_install::{catalog_for_role, ModelRole};
        let role = match self {
            Self::Text(_) => ModelRole::Text,
            Self::Vision(_) => ModelRole::Vision,
        };
        catalog_for_role(role)
            .into_iter()
            .find(|entry| entry.id == self.model())
            .and_then(|entry| entry.total_size())
            .unwrap_or_default()
    }

    fn accepts_update(self, selected: Role, generation: u64) -> bool {
        self.current_gen() == generation && self == selected
    }

    fn slot_gen(self) -> &'static AtomicU64 {
        match self {
            Self::Text(_) => &TEXT_SLOT_GEN,
            Self::Vision(_) => &VISION_SLOT_GEN,
        }
    }

    fn bump_gen(self) -> u64 {
        self.slot_gen()
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    fn current_gen(self) -> u64 {
        self.slot_gen().load(Ordering::Acquire)
    }
}

fn model_index_for_id(model: &str) -> i32 {
    if model == overlay_backend::mlx_install::GEMMA4_MODEL {
        1
    } else {
        0
    }
}

fn selected_role(window: &SettingsWindow, role: Role) -> Role {
    match role {
        Role::Text(_) => Role::Text(window.get_mlx_text_model_index()),
        Role::Vision(_) => Role::Vision(window.get_mlx_vision_model_index()),
    }
}

fn is_current_selection(window: &SettingsWindow, role: Role, generation: u64) -> bool {
    role.accepts_update(selected_role(window, role), generation)
}

/// Apply the selected MLX model to `config` without clobbering the user's
/// independent Vision provider choice (D-052). Enabling Gemma for text makes
/// "Same as the answer model" available without forcing Vision onto `"same"`.
/// Enabling text-only LFM only disables `"same"` when Vision was already set
/// to `"same"`, because LFM cannot accept images.
fn apply_mlx_enable_config(config: &mut overlay_backend::config::Config, role: Role) {
    match role {
        Role::Text(_) => {
            config.ai_mlx_model = role.model().into();
            config.ai_provider = "mlx".into();
            if role.model() != overlay_backend::mlx_install::GEMMA4_MODEL
                && config.vision_provider == "same"
            {
                config.vision_provider = "off".into();
            }
        }
        Role::Vision(_) => {
            config.vision_mlx_model = role.model().into();
            config.vision_provider = "mlx".into();
        }
    }
}

pub(super) fn sync_model_indices(win: &SettingsWindow, cfg: &overlay_backend::config::Config) {
    if !cfg!(target_os = "macos") {
        return;
    }
    if !win.get_mlx_text_busy() {
        win.set_mlx_text_model_index(model_index_for_id(&cfg.ai_mlx_model));
    }
    if !win.get_mlx_vision_busy() {
        win.set_mlx_vision_model_index(model_index_for_id(&cfg.vision_mlx_model));
    }
    refresh_mlx_activity(win, cfg);
}

fn update_state(window: &SettingsWindow, role: Role, installed: bool, failed: bool) {
    match role {
        Role::Text(_) => {
            window.set_mlx_text_installed(installed);
            window.set_mlx_text_failed(failed);
        }
        Role::Vision(_) => {
            window.set_mlx_vision_installed(installed);
            window.set_mlx_vision_failed(failed);
        }
    }
}

fn set_busy(window: &SettingsWindow, role: Role, busy: bool) {
    match role {
        Role::Text(_) => window.set_mlx_text_busy(busy),
        Role::Vision(_) => window.set_mlx_vision_busy(busy),
    }
}

fn format_mebibytes(bytes: u64) -> String {
    format!("{:.0}", bytes as f64 / 1_048_576.0)
}

fn set_progress(window: &SettingsWindow, role: Role, done: u64, total: u64) {
    let done_label = SharedString::from(format_mebibytes(done));
    let total_label = SharedString::from(format_mebibytes(total));
    match role {
        Role::Text(_) => {
            window.set_mlx_text_progress(done as f32 / total.max(1) as f32);
            window.set_mlx_text_done(done_label);
            window.set_mlx_text_total(total_label);
        }
        Role::Vision(_) => {
            window.set_mlx_vision_progress(done as f32 / total.max(1) as f32);
            window.set_mlx_vision_done(done_label);
            window.set_mlx_vision_total(total_label);
        }
    }
}

fn install(role: Role, weak: slint::Weak<SettingsWindow>, cancel: Arc<AtomicBool>) {
    cancel.store(false, Ordering::Release);
    let generation = role.bump_gen();
    if let Some(window) = weak.upgrade() {
        match role {
            Role::Text(_) => window.set_mlx_text_checking(false),
            Role::Vision(_) => window.set_mlx_vision_checking(false),
        }
        set_busy(&window, role, true);
        set_progress(&window, role, 0, role.total_size());
        update_state(&window, role, false, false);
    }
    std::thread::spawn(move || {
        let weak_progress = weak.clone();
        let result =
            overlay_backend::mlx_install::install(role.model(), &cancel, &move |done, total| {
                let weak = weak_progress.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak.upgrade() {
                        if is_current_selection(&window, role, generation) {
                            set_progress(&window, role, done, total);
                        }
                    }
                });
            });
        let cancelled = result.is_err() && cancel.load(Ordering::Acquire);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                set_busy(&window, role, false);
                if is_current_selection(&window, role, generation) {
                    update_state(&window, role, result.is_ok(), result.is_err() && !cancelled);
                    match role {
                        Role::Text(_) => window.set_mlx_text_cancelled(cancelled),
                        Role::Vision(_) => window.set_mlx_vision_cancelled(cancelled),
                    }
                } else {
                    let current = selected_role(&window, role);
                    match current {
                        Role::Text(_) => window.set_mlx_text_checking(true),
                        Role::Vision(_) => window.set_mlx_vision_checking(true),
                    }
                    refresh(current, weak.clone());
                }
            }
        });
    });
}

fn enable(
    role: Role,
    weak: slint::Weak<SettingsWindow>,
    cfg: overlay_backend::config::SharedConfig,
) {
    let generation = role.bump_gen();
    if let Some(window) = weak.upgrade() {
        clear_connection_status(&window, role);
        set_busy(&window, role, true);
        update_state(&window, role, true, false);
    }
    let requested_route = {
        let config = cfg.read();
        let (provider, model) = role.route(&config);
        (provider.to_owned(), model.to_owned())
    };
    std::thread::spawn(move || {
        let activation = super::super::activate_mlx_model(role.model());
        let installed = activation.is_ok()
            || (role.current_gen() == generation
                && overlay_backend::mlx_install::verify_installation(role.model()));
        let result = activation
            .map_err(|()| anyhow::anyhow!("MLX activation failed"))
            .and_then(|()| {
                let mut config = cfg.write();
                if role.current_gen() != generation
                    || role.route(&config)
                        != (requested_route.0.as_str(), requested_route.1.as_str())
                {
                    drop(config);
                    if let Some(idle) = overlay_backend::mlx_runtime::idle_generation() {
                        super::super::stop_unused_mlx(cfg.clone(), idle);
                    }
                    anyhow::bail!("MLX activation superseded");
                }
                let previous = (
                    config.ai_provider.clone(),
                    config.ai_mlx_model.clone(),
                    config.vision_provider.clone(),
                    config.vision_mlx_model.clone(),
                );
                apply_mlx_enable_config(&mut config, role);
                if let Err(error) = overlay_backend::config::save(&config) {
                    config.ai_provider = previous.0;
                    config.ai_mlx_model = previous.1;
                    config.vision_provider = previous.2;
                    config.vision_mlx_model = previous.3;
                    drop(config);
                    let _ = overlay_backend::mlx_runtime::stop_if_idle();
                    return Err(error);
                }
                let same_available = super::super::settings_vision::same_choice_available(&config);
                let vision_idx = super::super::settings_vision::vision_provider_index_from_id(
                    &config.vision_provider,
                );
                Ok((same_available, vision_idx))
            });
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                set_busy(&window, role, false);
                if is_current_selection(&window, role, generation) {
                    update_state(&window, role, installed, result.is_err());
                } else {
                    let current = selected_role(&window, role);
                    match current {
                        Role::Text(_) => window.set_mlx_text_checking(true),
                        Role::Vision(_) => window.set_mlx_vision_checking(true),
                    }
                    refresh(current, weak.clone());
                }
                refresh_mlx_activity(&window, &cfg.read());
                if let Ok((same_available, vision_idx)) = result {
                    if !is_current_selection(&window, role, generation)
                        || !role.enabled(&cfg.read())
                    {
                        return;
                    }
                    clear_connection_status(&window, role);
                    match role {
                        Role::Text(_) => {
                            window.set_ai_provider_index(4);
                            window.set_openai_provider_active(false);
                            window.set_anthropic_provider_active(false);
                            window.set_vision_same_available(same_available);
                            if window.get_vision_provider_index() == 1 && vision_idx == 0 {
                                window.set_vision_provider_index(vision_idx);
                            }
                        }
                        Role::Vision(_) => window.set_vision_provider_index(6),
                    }
                }
            }
        });
    });
}

fn clear_connection_status(window: &SettingsWindow, role: Role) {
    match role {
        Role::Text(_) => {
            super::super::settings_ai::invalidate_direct_test();
            window.set_ai_bridge_test_result(SharedString::default());
            super::super::settings_ai::clear_mlx_text_check(window);
        }
        Role::Vision(_) => window.set_vision_test_result(SharedString::default()),
    }
}

fn selection_changed(window: &SettingsWindow, role: Role, cfg: &overlay_backend::config::Config) {
    clear_connection_status(window, role);
    refresh_mlx_activity(window, cfg);
    set_progress(window, role, 0, role.total_size());
    update_state(window, role, false, false);
    match role {
        Role::Text(_) => {
            window.set_mlx_text_cancelled(false);
            window.set_mlx_text_checking(true);
        }
        Role::Vision(_) => {
            window.set_mlx_vision_cancelled(false);
            window.set_mlx_vision_checking(true);
        }
    }
    refresh(role, window.as_weak());
}

fn refresh(role: Role, weak: slint::Weak<SettingsWindow>) {
    let generation = role.bump_gen();
    std::thread::spawn(move || {
        let installed = overlay_backend::mlx_install::installed_snapshot(role.model()).is_some();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(window) = weak.upgrade() {
                if !is_current_selection(&window, role, generation) {
                    return;
                }
                match role {
                    Role::Text(_) => window.set_mlx_text_checking(false),
                    Role::Vision(_) => window.set_mlx_vision_checking(false),
                }
                update_state(&window, role, installed, false);
            }
        });
    });
}

pub(super) fn wire(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    if !cfg!(target_os = "macos") {
        return;
    }
    sync_model_indices(win, &cfg.read());

    let text_cancel = Arc::new(AtomicBool::new(false));
    let vision_cancel = Arc::new(AtomicBool::new(false));

    let weak = win.as_weak();
    let cancel = text_cancel.clone();
    win.on_mlx_text_download(move || {
        if let Some(window) = weak.upgrade() {
            let role = Role::Text(window.get_mlx_text_model_index());
            install(role, weak.clone(), cancel.clone());
        }
    });
    let cancel = text_cancel;
    win.on_mlx_text_cancel(move || cancel.store(true, Ordering::Release));
    let weak = win.as_weak();
    let cfg_text = cfg.clone();
    win.on_mlx_text_enable(move || {
        if let Some(window) = weak.upgrade() {
            let role = Role::Text(window.get_mlx_text_model_index());
            enable(role, weak.clone(), cfg_text.clone());
        }
    });

    let weak = win.as_weak();
    let cfg_text = cfg.clone();
    win.on_mlx_text_model_changed(move |idx| {
        if let Some(window) = weak.upgrade() {
            selection_changed(&window, Role::Text(idx), &cfg_text.read());
        }
    });

    let weak = win.as_weak();
    let cancel = vision_cancel.clone();
    win.on_mlx_vision_download(move || {
        if let Some(window) = weak.upgrade() {
            let role = Role::Vision(window.get_mlx_vision_model_index());
            install(role, weak.clone(), cancel.clone());
        }
    });
    let cancel = vision_cancel;
    win.on_mlx_vision_cancel(move || cancel.store(true, Ordering::Release));
    let weak = win.as_weak();
    let cfg_vision = cfg.clone();
    win.on_mlx_vision_enable(move || {
        if let Some(window) = weak.upgrade() {
            let role = Role::Vision(window.get_mlx_vision_model_index());
            enable(role, weak.clone(), cfg_vision.clone());
        }
    });

    let weak = win.as_weak();
    let cfg_vision = cfg.clone();
    win.on_mlx_vision_model_changed(move |idx| {
        if let Some(window) = weak.upgrade() {
            selection_changed(&window, Role::Vision(idx), &cfg_vision.read());
        }
    });
}

pub(super) fn populate(win: &SettingsWindow) {
    let text_role = Role::Text(win.get_mlx_text_model_index());
    let vision_role = Role::Vision(win.get_mlx_vision_model_index());

    if !win.get_mlx_text_busy() {
        win.set_mlx_text_installed(false);
        win.set_mlx_text_failed(false);
        win.set_mlx_text_cancelled(false);
        win.set_mlx_text_progress(0.0);
        win.set_mlx_text_done(SharedString::from("0"));
        win.set_mlx_text_total(SharedString::from(format_mebibytes(text_role.total_size())));
    }
    if !win.get_mlx_vision_busy() {
        win.set_mlx_vision_installed(false);
        win.set_mlx_vision_failed(false);
        win.set_mlx_vision_cancelled(false);
        win.set_mlx_vision_progress(0.0);
        win.set_mlx_vision_done(SharedString::from("0"));
        win.set_mlx_vision_total(SharedString::from(format_mebibytes(
            vision_role.total_size(),
        )));
    }
    if cfg!(target_os = "macos") && !win.get_mlx_text_busy() {
        win.set_mlx_text_checking(true);
        refresh(text_role, win.as_weak());
    }
    if cfg!(target_os = "macos") && !win.get_mlx_vision_busy() {
        win.set_mlx_vision_checking(true);
        refresh(vision_role, win.as_weak());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::{apply_mlx_enable_config, format_mebibytes, model_index_for_id, Role};

    #[test]
    fn progress_bytes_match_the_windows_megabyte_display() {
        assert_eq!(format_mebibytes(0), "0");
        assert_eq!(format_mebibytes(4_851_993_338), "4627");
        assert_eq!(format_mebibytes(1_749_079_691), "1668");
        assert_eq!(Role::Text(0).total_size(), 4_851_993_338);
        assert_eq!(Role::Vision(0).total_size(), 1_749_079_691);
        assert_eq!(Role::Text(1).total_size(), 10_177_611_148);
        assert_eq!(Role::Vision(1).total_size(), Role::Text(1).total_size());
    }

    #[test]
    fn model_index_maps_saved_gemma_and_default_models() {
        assert_eq!(
            model_index_for_id(overlay_backend::mlx_install::GEMMA4_MODEL),
            1
        );
        assert_eq!(
            model_index_for_id(overlay_backend::mlx_install::DEFAULT_TEXT_MODEL),
            0
        );
        assert_eq!(
            model_index_for_id(overlay_backend::mlx_install::DEFAULT_VISION_MODEL),
            0
        );
        assert_eq!(model_index_for_id(""), 0);
    }

    #[test]
    fn resident_gemma_needs_separate_opt_in_for_each_route_in_both_orders() {
        use overlay_backend::mlx_install::GEMMA4_MODEL;

        let text = Role::Text(1);
        let vision = Role::Vision(1);
        for (first, second) in [(text, vision), (vision, text)] {
            // A previously remembered model ID is not a saved MLX provider.
            let mut cfg = overlay_backend::config::Config {
                ai_provider: "cloud".into(),
                ai_mlx_model: GEMMA4_MODEL.into(),
                vision_provider: "off".into(),
                vision_mlx_model: GEMMA4_MODEL.into(),
                ..Default::default()
            };
            let resident = Some(GEMMA4_MODEL);
            apply_mlx_enable_config(&mut cfg, first);
            assert!(first.active(&cfg, resident));
            assert!(!second.enabled(&cfg));
            assert!(!second.active(&cfg, resident));
            if second == vision {
                assert!(cfg.vision_endpoint().is_none());
            } else {
                assert_eq!(cfg.ai_provider, "cloud");
            }
            apply_mlx_enable_config(&mut cfg, second);
            assert_eq!(cfg.vision_endpoint().unwrap().model, GEMMA4_MODEL);
            for role in [text, vision] {
                assert!(role.enabled(&cfg));
                assert!(role.active(&cfg, resident));
                assert!(!role.active(&cfg, None));
            }
            assert!(!Role::Text(0).active(&cfg, resident));
            assert!(!Role::Vision(0).active(&cfg, resident));
        }
    }

    #[test]
    fn role_activity_tracks_the_saved_model_and_the_single_resident_process() {
        let text = Role::Text(1);
        let vision = Role::Vision(0);
        let mut cfg = overlay_backend::config::Config {
            vision_provider: "same".into(),
            ..Default::default()
        };
        apply_mlx_enable_config(&mut cfg, text);
        assert!(!Role::Vision(1).active(&cfg, Some(text.model())));
        apply_mlx_enable_config(&mut cfg, vision);
        // Selecting a different card entry must not test or enable the old model.
        assert!(!Role::Vision(1).enabled(&cfg));
        assert!(!Role::Vision(1).active(&cfg, Some(text.model())));
        assert!(!Role::Vision(-1).enabled(&cfg));
        for (resident, text_active, vision_active) in [
            (Some(text.model()), true, false),
            (Some(vision.model()), false, true),
            (None, false, false),
        ] {
            assert_eq!(text.active(&cfg, resident), text_active);
            assert_eq!(vision.active(&cfg, resident), vision_active);
        }
    }

    #[test]
    fn enabling_gemma_for_text_preserves_independent_vision_provider() {
        for initial_vision in [
            "off",
            "cloud",
            "openai",
            "anthropic",
            "mlx",
            "local",
            "same",
        ] {
            let mut cfg = overlay_backend::config::Config {
                vision_provider: initial_vision.into(),
                ..Default::default()
            };
            apply_mlx_enable_config(&mut cfg, Role::Text(1));
            assert_eq!(cfg.ai_provider, "mlx");
            assert_eq!(cfg.ai_mlx_model, overlay_backend::mlx_install::GEMMA4_MODEL);
            assert_eq!(
                cfg.vision_provider, initial_vision,
                "enabling Gemma for text must not overwrite vision_provider={initial_vision}"
            );
            assert!(
                super::super::super::settings_vision::same_choice_available(&cfg),
                "Gemma text model still makes 'Same as answer model' available as an opt-in"
            );
        }
    }

    #[test]
    fn enabling_lfm_for_text_only_resets_incompatible_same_vision() {
        let mut same_cfg = overlay_backend::config::Config {
            vision_provider: "same".into(),
            ..Default::default()
        };
        apply_mlx_enable_config(&mut same_cfg, Role::Text(0));
        assert_eq!(same_cfg.ai_provider, "mlx");
        assert_eq!(
            same_cfg.ai_mlx_model,
            overlay_backend::mlx_install::DEFAULT_TEXT_MODEL
        );
        assert_eq!(same_cfg.vision_provider, "off");
        assert!(!super::super::super::settings_vision::same_choice_available(&same_cfg));

        for independent in ["off", "cloud", "openai", "anthropic", "mlx"] {
            let mut cfg = overlay_backend::config::Config {
                vision_provider: independent.into(),
                ..Default::default()
            };
            apply_mlx_enable_config(&mut cfg, Role::Text(0));
            assert_eq!(cfg.vision_provider, independent);
        }
    }

    #[test]
    fn role_generation_rejects_stale_async_updates() {
        let gen1 = Role::Text(0).bump_gen();
        assert!(Role::Text(0).accepts_update(Role::Text(0), gen1));
        assert!(!Role::Text(0).accepts_update(Role::Text(1), gen1));
        let gen2 = Role::Text(1).bump_gen();
        assert!(!Role::Text(0).accepts_update(Role::Text(0), gen1));
        assert!(Role::Text(1).accepts_update(Role::Text(1), gen2));
        assert_ne!(gen1, gen2);
        assert_eq!(Role::Text(0).current_gen(), gen2);
        let vgen1 = Role::Vision(0).bump_gen();
        assert_eq!(Role::Vision(0).current_gen(), vgen1);
        assert_eq!(
            Role::Text(0).current_gen(),
            gen2,
            "vision generation must not affect text generation"
        );
    }
}
