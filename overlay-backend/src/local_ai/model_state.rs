use std::path::{Path, PathBuf};

use super::{
    cached_pinned_file_matches, custom_choice_alias, detected_hardware_model_profile,
    file_has_expected_size, file_len, is_managed_llama_config, is_managed_llama_endpoint,
    legacy_gguf_complete, quality_model_verified, valid_custom_choice_path, valid_custom_gguf_path,
    HardwareModelProfile, LocalContextPreset, ManagedLlamaChoice, ManagedModel, GEMMA26_FILE,
    GEMMA26_MIN_BUILD, GEMMA26_SHA256, GEMMA26_SIZE, GEMMA4UV_MIN_BUILD, GEMMA_FILE, GEMMA_SIZE,
    GIB, GIGAAM_MODEL_SIZE, LEGACY_GEMMA_FILE, LEGACY_GEMMA_SIZE, LLAMA_BASE_URL, MMPROJ26_FILE,
    MMPROJ26_SIZE, MMPROJ_FILE, MMPROJ_SIZE,
};

/// Select the local provider and repair a bundled managed endpoint before any
/// request can use its persisted model fields. Custom local servers retain
/// their configured model and prep-model values.
pub fn select_local_provider(cfg: &mut crate::config::Config, root: &Path) -> bool {
    let provider_changed = cfg.ai_provider != "local";
    cfg.ai_provider = "local".to_string();
    let model_state_changed = repair_managed_model_state(cfg, root);
    provider_changed || model_state_changed
}

/// Default install root: `%USERPROFILE%\suflyor-local-ai`.
#[must_use]
pub fn default_root() -> PathBuf {
    crate::paths::model_storage_root().unwrap_or_else(|| {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        home.join("suflyor-local-ai")
    })
}

fn same_loopback_managed_target(a: &str, b: &str) -> bool {
    let (Ok(ua), Ok(ub)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    let is_loopback = |u: &reqwest::Url| match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    is_loopback(&ua)
        && is_loopback(&ub)
        && ua.port_or_known_default().is_some()
        && ua.port_or_known_default() == ub.port_or_known_default()
}

/// Preserve the origin URL of a separately saved `vision_local_bearer` that
/// previously inherited `ai_local_base_url`, so moving the text route to
/// another server (managed llama.cpp, Strata, Basalt, or another external host)
/// never sends the old Vision token to the new text endpoint. When switching to
/// a managed local engine whose URL/loopback port matches either the inherited
/// or explicitly pinned Vision URL (managed engines never accept bearer auth),
/// or when the previous URL cannot be normalized, clear `vision_local_bearer`.
pub(crate) fn retain_local_vision_token_origin(
    cfg: &mut crate::config::Config,
    new_text_url: &str,
    new_is_managed: bool,
) {
    if cfg.vision_local_bearer.is_empty() {
        return;
    }
    let new_norm = crate::ai::normalize_compatible_base_url(new_text_url).ok();
    if !cfg.vision_local_base_url.trim().is_empty() {
        if new_is_managed {
            let vision_norm =
                crate::ai::normalize_compatible_base_url(&cfg.vision_local_base_url).ok();
            let same_target = match (vision_norm.as_deref(), new_norm.as_deref()) {
                (Some(v), Some(n)) => v == n || same_loopback_managed_target(v, n),
                _ => false,
            };
            if same_target {
                cfg.vision_local_bearer.clear();
            }
        }
        return;
    }
    match crate::ai::normalize_compatible_base_url(&cfg.ai_local_base_url) {
        Ok(old)
            if new_norm.as_deref() != Some(old.as_str())
                && !(new_is_managed
                    && new_norm
                        .as_deref()
                        .is_some_and(|n| same_loopback_managed_target(&old, n))) =>
        {
            cfg.vision_local_base_url = old;
        }
        Ok(_) if new_is_managed => {
            cfg.vision_local_bearer.clear();
        }
        Err(_) => cfg.vision_local_bearer.clear(),
        _ => {}
    }
}

/// Persist a successfully started managed or user-selected model.
pub fn apply_llama_choice(
    cfg: &mut crate::config::Config,
    root: &Path,
    choice: &ManagedLlamaChoice,
) {
    retain_local_vision_token_origin(cfg, LLAMA_BASE_URL, true);
    let url_changed = cfg.ai_local_base_url != LLAMA_BASE_URL;
    cfg.ai_local_base_url = LLAMA_BASE_URL.to_string();
    cfg.ai_local_bearer.clear();
    cfg.ai_local_ownership = crate::config::LocalServerOwnership::Managed;
    cfg.ai_local_quality = false;
    cfg.ai_local_prep_model.clear();
    if let (Some(path), Some(alias)) = (
        valid_custom_choice_path(choice),
        custom_choice_alias(choice),
    ) {
        cfg.ai_local_custom_gguf = path.to_string_lossy().into_owned();
        cfg.ai_local_model = alias;
        cfg.ai_local_recipe = None;
        cfg.ai_local_thinking_override = None;
        cfg.ai_local_vision = false;
        if vision_routes_to_managed_llama(cfg) {
            cfg.vision_provider = "off".to_string();
        }
    } else {
        cfg.ai_local_custom_gguf.clear();
        let next_model = choice.model.file_name().to_string();
        if url_changed || cfg.ai_local_model != next_model {
            cfg.ai_local_recipe = None;
            cfg.ai_local_thinking_override = None;
        }
        cfg.ai_local_model = next_model;
        cfg.ai_local_quality = choice.model.is_quality();
        let vision_capable = managed_model_vision_capable(root, choice.model);
        cfg.ai_local_vision &= vision_capable;
        if !vision_capable && vision_routes_to_managed_llama(cfg) {
            cfg.vision_provider = "off".to_string();
        }
    }
}

/// Friendly, compact label for a local model basename.
#[must_use]
pub fn local_model_label(basename: &str) -> String {
    let l = basename.to_ascii_lowercase();
    if l.contains("26b") {
        "Gemma 26B-A4B".to_string()
    } else if l.contains("12b") {
        "Gemma 12B".to_string()
    } else if l.contains("e4b") || l.contains("e2b") || l.contains("4b") {
        "Gemma 4B".to_string()
    } else if l.contains("gemma") {
        "Gemma".to_string()
    } else {
        basename
            .trim_end_matches(".gguf")
            .trim_end_matches(".bin")
            .split(['-', '.', '/', ' ', ':'])
            .find(|s| !s.is_empty())
            .unwrap_or("—")
            .to_string()
    }
}

/// Basename of the candidate profile Settings should display. This is stat-only
/// and safe on the UI thread; the worker-side launcher independently resolves
/// the exact verified GGUF through [`selected_llama_gguf`].
#[must_use]
pub fn active_local_model_name(root: &Path, requested: ManagedModel) -> String {
    effective_managed_model(root, requested)
        .file_name()
        .to_string()
}

pub(super) fn fallback_model_name(root: &Path) -> String {
    fallback_llama_gguf(&root.join("llama.cpp"))
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| GEMMA_FILE.to_string())
}

/// Absolute path the optional 26B primary GGUF lives at (whether or not it
/// has been downloaded yet) under an install `root`.
#[must_use]
pub fn quality_gguf_path(root: &Path) -> PathBuf {
    root.join("llama.cpp").join(GEMMA26_FILE)
}

/// Fast, stat-only 26B presence check for Settings and component rows. Exact
/// SHA-256 validation is intentionally deferred to [`quality_model_verified`],
/// which is called only from worker-side launch/switch paths. Opening Settings
/// must never stream the 10.5-GB model from disk.
#[must_use]
pub fn quality_model_present(root: &Path) -> bool {
    file_has_expected_size(&quality_gguf_path(root), GEMMA26_SIZE)
}

#[must_use]
pub fn legacy_model_present(root: &Path) -> bool {
    legacy_gguf_complete(&root.join("llama.cpp").join(LEGACY_GEMMA_FILE))
}

#[must_use]
pub fn fallback_model_present(root: &Path) -> bool {
    file_has_expected_size(&root.join("llama.cpp").join(GEMMA_FILE), GEMMA_SIZE)
}

#[must_use]
pub fn managed_model_present(root: &Path, model: ManagedModel) -> bool {
    match model {
        ManagedModel::Legacy4B => legacy_model_present(root),
        ManagedModel::Fallback12B => fallback_model_present(root),
        ManagedModel::Primary26B => quality_model_present(root),
    }
}

/// Resolve a requested model using only file metadata, safe for Settings.
#[must_use]
pub fn effective_managed_model(root: &Path, requested: ManagedModel) -> ManagedModel {
    if managed_model_present(root, requested) {
        requested
    } else if fallback_model_present(root) {
        ManagedModel::Fallback12B
    } else if legacy_model_present(root) {
        ManagedModel::Legacy4B
    } else {
        ManagedModel::Fallback12B
    }
}

pub(super) fn effective_verified_managed_model(
    root: &Path,
    requested: ManagedModel,
) -> ManagedModel {
    if requested == ManagedModel::Primary26B && quality_model_verified(root) {
        return requested;
    }
    if requested != ManagedModel::Primary26B && managed_model_present(root, requested) {
        return requested;
    }
    if fallback_model_present(root) {
        ManagedModel::Fallback12B
    } else if legacy_model_present(root) {
        ManagedModel::Legacy4B
    } else {
        ManagedModel::Fallback12B
    }
}

/// Resolve a persisted primary preference to the candidate profile displayed by
/// Settings. This is intentionally stat-only; worker launch paths use
/// [`effective_verified_local_quality`] before loading the primary.
#[must_use]
pub fn effective_local_quality(root: &Path, requested_quality: bool) -> bool {
    requested_quality && quality_model_present(root)
}

/// Repair persisted bundled-model state without touching custom local servers.
/// Returns `true` when the caller must save the config. This is used at boot and
/// when switching back to Suflyor's endpoint so a vanished/partial primary
/// cannot leave a stale model or prep-model id in requests. Same-size integrity
/// failures are repaired by [`repair_managed_model_state_after_verification`].
pub fn repair_managed_model_state(cfg: &mut crate::config::Config, root: &Path) -> bool {
    if !is_managed_llama_config(cfg) {
        return false;
    }
    let custom_was_set = !cfg.ai_local_custom_gguf.trim().is_empty();
    if let Some(changed) = repair_valid_custom_model_state(cfg, root) {
        return changed;
    }
    cfg.ai_local_custom_gguf.clear();
    if custom_was_set {
        cfg.ai_local_recipe = None;
        cfg.ai_local_thinking_override = None;
    }
    let requested = ManagedModel::from_config(&cfg.ai_local_model, cfg.ai_local_quality);
    custom_was_set
        | repair_managed_model_state_for_model(cfg, root, effective_managed_model(root, requested))
}

/// Worker-only version of [`repair_managed_model_state`]. It is called after a
/// launch attempt, so persistence records the 12B fallback if the exact 26B
/// SHA-256 review rejected a same-size replacement.
pub fn repair_managed_model_state_after_verification(
    cfg: &mut crate::config::Config,
    root: &Path,
) -> bool {
    if !is_managed_llama_config(cfg) {
        return false;
    }
    let custom_was_set = !cfg.ai_local_custom_gguf.trim().is_empty();
    if let Some(changed) = repair_valid_custom_model_state(cfg, root) {
        return changed;
    }
    cfg.ai_local_custom_gguf.clear();
    if custom_was_set {
        cfg.ai_local_recipe = None;
        cfg.ai_local_thinking_override = None;
    }
    let requested = ManagedModel::from_config(&cfg.ai_local_model, cfg.ai_local_quality);
    custom_was_set
        | repair_managed_model_state_for_model(
            cfg,
            root,
            effective_verified_managed_model(root, requested),
        )
}

/// Whether the configured local text endpoint may safely receive an image
/// attachment. Managed profiles are checked from their actual selected model
/// and matching projector state instead of trusting the persisted UI flag.
#[must_use]
pub fn local_vision_available(cfg: &crate::config::Config, root: &Path) -> bool {
    if super::is_managed_strata_config(cfg) {
        return super::strata_vision_available(root);
    }
    !is_managed_llama_config(cfg)
        || (cfg.ai_local_custom_gguf.trim().is_empty()
            && managed_model_vision_capable(
                root,
                effective_managed_model(
                    root,
                    ManagedModel::from_config(&cfg.ai_local_model, cfg.ai_local_quality),
                ),
            ))
}

#[must_use]
pub fn local_vision_enabled(cfg: &crate::config::Config, root: &Path) -> bool {
    cfg.ai_local_vision && local_vision_available(cfg, root)
}

/// Apply the local-model Vision toggle and keep F8's route in sync.
pub fn set_local_vision(cfg: &mut crate::config::Config, root: &Path, enabled: bool) {
    cfg.ai_local_vision = enabled;
    if enabled {
        cfg.vision_provider = "same".to_string();
    } else if cfg.vision_provider == "same" {
        cfg.vision_provider = "off".to_string();
    }
    repair_managed_model_state(cfg, root);
}

pub(super) fn repair_valid_custom_model_state(
    cfg: &mut crate::config::Config,
    root: &Path,
) -> Option<bool> {
    let path = valid_custom_gguf_path(&cfg.ai_local_custom_gguf)?;
    let alias = path.file_name()?.to_string_lossy().into_owned();
    let changed = cfg.ai_local_base_url != LLAMA_BASE_URL
        || cfg.ai_local_quality
        || cfg.ai_local_model != alias
        || !cfg.ai_local_prep_model.is_empty()
        || cfg.ai_local_vision
        || cfg.ai_local_recipe.is_some()
        || cfg.ai_local_thinking_override.is_some()
        || (vision_routes_to_managed_llama(cfg) && cfg.vision_provider != "off");
    let choice = ManagedLlamaChoice::for_custom(
        path,
        LocalContextPreset::from_config(&cfg.ai_local_context),
    );
    apply_llama_choice(cfg, root, &choice);
    Some(changed)
}

pub(super) fn repair_managed_model_state_for_model(
    cfg: &mut crate::config::Config,
    root: &Path,
    model: ManagedModel,
) -> bool {
    let model_name = model.file_name().to_string();
    let quality = model.is_quality();
    let vision_capable = managed_model_vision_capable(root, model);
    let local_vision = cfg.ai_local_vision && vision_capable;
    let vision_provider = if !vision_capable && vision_routes_to_managed_llama(cfg) {
        "off".to_string()
    } else {
        cfg.vision_provider.clone()
    };
    let route_or_model_changed = cfg.ai_local_base_url != LLAMA_BASE_URL
        || cfg.ai_local_model != model_name
        || cfg.ai_local_quality != quality;
    let clear_catalog = route_or_model_changed
        && (cfg.ai_local_recipe.is_some() || cfg.ai_local_thinking_override.is_some());
    let changed = route_or_model_changed
        || !cfg.ai_local_prep_model.is_empty()
        || cfg.ai_local_vision != local_vision
        || cfg.vision_provider != vision_provider
        || clear_catalog;
    // The managed server is launched on 127.0.0.1. Canonicalise legacy
    // localhost/[::1] spellings so persisted requests use the same listener.
    cfg.ai_local_base_url = LLAMA_BASE_URL.to_string();
    cfg.ai_local_quality = quality;
    cfg.ai_local_model = model_name;
    cfg.ai_local_prep_model.clear();
    cfg.ai_local_vision = local_vision;
    cfg.vision_provider = vision_provider;
    if route_or_model_changed {
        cfg.ai_local_recipe = None;
        cfg.ai_local_thinking_override = None;
    }
    changed
}

/// True when either the current 12B fallback or the legacy 4B fallback is
/// complete. The latter remains launchable only to preserve an existing install
/// until the user runs the new installer.
#[must_use]
pub fn base_model_present(root: &Path) -> bool {
    let llama_dir = root.join("llama.cpp");
    file_has_expected_size(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE)
        || legacy_gguf_complete(&llama_dir.join(LEGACY_GEMMA_FILE))
}

/// The conventional GigaAM model directory under the local-AI root
/// (`<root>/gigaam-v3`) — the SAME location the installer writes to. The
/// readiness API uses this when `config.stt_gigaam_dir` is unset, so it agrees
/// with where a fresh install lands (single source of truth for the path).
#[must_use]
pub fn gigaam_default_dir(root: &Path) -> PathBuf {
    root.join("gigaam-v3")
}

/// True when a complete GigaAM model lives in `dir` (`model.int8.onnx` present
/// at the pinned size). Mirrors the installer's own "needs download?" size check
/// so the readiness API can't disagree with it; a truncated file reads as absent.
#[must_use]
pub fn gigaam_model_present(dir: &Path) -> bool {
    super::GigaamV4Precision::installed_precision(dir).is_some()
        || file_len(&dir.join("model.int8.onnx")) >= GIGAAM_MODEL_SIZE
}

pub(crate) fn gigaam_model_file_exists(dir: &Path) -> bool {
    !dir.as_os_str().is_empty()
        && (super::GigaamV4Precision::installed_precision(dir).is_some()
            || file_len(&dir.join("model.int8.onnx")) > 0)
}

/// Write the bundled `vocab.txt` beside a complete GigaAM-v3 model when it is
/// missing or empty. The model does not load without it, while the presence
/// check above reads only the model file. Returns `true` when it wrote one.
pub fn repair_gigaam_vocab(dir: &Path) -> std::io::Result<bool> {
    let vocab = dir.join("vocab.txt");
    if file_len(&dir.join("model.int8.onnx")) < GIGAAM_MODEL_SIZE || file_len(&vocab) > 0 {
        return Ok(false);
    }
    std::fs::write(vocab, super::GIGAAM_VOCAB)?;
    Ok(true)
}

#[must_use]
pub fn quality_vision_present(root: &Path) -> bool {
    file_has_expected_size(&root.join("llama.cpp").join(MMPROJ26_FILE), MMPROJ26_SIZE)
}

#[must_use]
pub fn quality_vision_supported(root: &Path) -> bool {
    llama_build_supports_26b(&root.join("llama.cpp"))
}

/// Resource text for the selected endpoint/model. The only numbers shown are
/// the owner-approved hardware matrix and exact disk sizes. Vision memory is
/// intentionally explicit as unknown for both bundled models.
#[must_use]
pub fn local_model_resource_warning(root: &Path, base_url: &str, model_id: &str) -> String {
    if !is_managed_llama_endpoint(base_url) {
        return "Требования к памяти выбранной внешней модели неизвестны.".to_string();
    }
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("26b-a4b") {
        let profile = detected_hardware_model_profile(false);
        let matrix = match profile {
            HardwareModelProfile::Primary26Vram8 => "профиль 8 ГБ VRAM / 32+ ГБ RAM",
            HardwareModelProfile::Primary26Vram12 => "профиль 12 ГБ VRAM / 24+ ГБ RAM",
            HardwareModelProfile::Primary26Vram16 => "профиль 16 ГБ VRAM / 32+ ГБ RAM",
            HardwareModelProfile::Unknown | HardwareModelProfile::Fallback12B => {
                "профиль железа не подтверждён"
            }
        };
        format!(
            "Gemma 26B-A4B: {:.1} GiB на диске; {matrix}. Память для vision: неизвестно.",
            GEMMA26_SIZE as f64 / GIB as f64
        )
    } else if lower.contains("12b") {
        format!(
            "Gemma 12B QAT fallback: {:.1} GiB на диске. Матрица 8 ГБ VRAM / 16-31 ГБ RAM подтверждена владельцем. Память для vision: неизвестно.",
            GEMMA_SIZE as f64 / GIB as f64
        )
    } else if lower.contains("e4b") || lower.contains("4b") {
        format!(
            "Legacy Gemma 4B: {:.1} GiB на диске. Память для vision: неизвестно.",
            LEGACY_GEMMA_SIZE as f64 / GIB as f64
        )
    } else if model_id.trim().is_empty() && base_model_present(root) {
        local_model_resource_warning(root, base_url, &fallback_model_name(root))
    } else {
        "Требования к памяти выбранной локальной модели неизвестны.".to_string()
    }
}

/// Pick which llama GGUF to load: the 26B only when requested and complete;
/// otherwise the always-installed 12B fallback.
/// Centralised so `ensure_servers` and `install`'s launch agree. Does the disk
/// check then defers the choice to the pure [`pick_llama_gguf`] (unit-tested
/// without materialising a 6 GB file).
pub(super) fn selected_llama_gguf(llama_dir: &Path, model: ManagedModel) -> PathBuf {
    match model {
        ManagedModel::Primary26B => {
            // Selection is a worker-only launch boundary. The exact pinned hash
            // is rechecked here (or served from the matching metadata cache).
            let present = cached_pinned_file_matches(
                &llama_dir.join(GEMMA26_FILE),
                GEMMA26_SIZE,
                GEMMA26_SHA256,
            );
            pick_llama_gguf(llama_dir, model, present)
        }
        ManagedModel::Legacy4B => pick_llama_gguf(
            llama_dir,
            model,
            legacy_gguf_complete(&llama_dir.join(LEGACY_GEMMA_FILE)),
        ),
        ManagedModel::Fallback12B => pick_llama_gguf(
            llama_dir,
            model,
            file_has_expected_size(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE),
        ),
    }
}

/// Prefer the current 12B fallback, but keep the previous 4B artifact
/// launchable during an in-place upgrade that has not downloaded 12B yet.
pub(super) fn fallback_llama_gguf(llama_dir: &Path) -> PathBuf {
    complete_fallback_llama_gguf(llama_dir).unwrap_or_else(|| llama_dir.join(GEMMA_FILE))
}

/// Complete fallback GGUF available for a launch-time model-load check. The
/// current 12B is preferred, while a complete legacy 4B remains supported until
/// the user installs 12B. `None` means a binary-only verification is the best
/// safe check available.
pub(super) fn complete_fallback_llama_gguf(llama_dir: &Path) -> Option<PathBuf> {
    let current = llama_dir.join(GEMMA_FILE);
    if file_has_expected_size(&current, GEMMA_SIZE) {
        Some(current)
    } else {
        let legacy = llama_dir.join(LEGACY_GEMMA_FILE);
        legacy_gguf_complete(&legacy).then_some(legacy)
    }
}

/// Pure model-choice rule (no I/O): an explicit model only when complete.
pub(super) fn pick_llama_gguf(
    llama_dir: &Path,
    model: ManagedModel,
    target_present: bool,
) -> PathBuf {
    if target_present {
        llama_dir.join(model.file_name())
    } else {
        fallback_llama_gguf(llama_dir)
    }
}

/// The installed llama.cpp release build number (the `bNNNN` tag), read from the
/// `.llama-build` stamp `install`/the engine-updater write next to the binaries.
/// `None` when the stamp is missing/unparseable (an old install) → treated as
/// too-old by the gemma4uv gate (so we stay safe, never crash).
pub(super) fn installed_llama_build(llama_dir: &Path) -> Option<u32> {
    parse_build_tag(&std::fs::read_to_string(llama_dir.join(".llama-build")).ok()?)
}

/// Parse a llama.cpp build tag (`b9626`, or a bare `9626`) into its number.
/// `None` for anything unparseable (an old/garbage stamp) → callers treat that
/// as "too old", staying on the safe side of the gemma4uv gate.
pub(super) fn parse_build_tag(tag: &str) -> Option<u32> {
    tag.trim().trim_start_matches('b').parse::<u32>().ok()
}

/// Record which llama.cpp build is installed (the `bNNNN` tag, e.g. `b9626`),
/// returning any write error so transactional engine updates can roll back.
pub(super) fn write_build_stamp_checked(llama_dir: &Path, tag: &str) -> anyhow::Result<()> {
    let tag = tag.trim();
    anyhow::ensure!(!tag.is_empty(), "cannot write empty .llama-build stamp");
    std::fs::write(llama_dir.join(".llama-build"), tag)
        .map_err(|e| anyhow::anyhow!("write .llama-build stamp: {e}"))
}

/// Record which llama.cpp build is installed (best-effort for first install).
pub(super) fn write_build_stamp(llama_dir: &Path, tag: &str) {
    let _ = write_build_stamp_checked(llama_dir, tag);
}

/// True if `build` is new enough to load the 12B's "gemma4uv" projector.
pub(super) fn build_supports_gemma4uv(build: Option<u32>) -> bool {
    build.is_some_and(|b| b >= GEMMA4UV_MIN_BUILD)
}

/// True if `build` is new enough to load the 26B profile and its projector.
pub(super) fn build_supports_26b(build: Option<u32>) -> bool {
    build.is_some_and(|b| b >= GEMMA26_MIN_BUILD)
}

pub(super) fn llama_build_supports_26b(llama_dir: &Path) -> bool {
    build_supports_26b(installed_llama_build(llama_dir))
}

/// The matching vision projector to attach for `gguf`, evaluated against
/// `build_override` (used for candidate engine verification) or the installed
/// `.llama-build` stamp when `None`.
pub(super) fn mmproj_for_model_with_build(
    llama_dir: &Path,
    gguf: &Path,
    build_override: Option<u32>,
) -> Option<PathBuf> {
    let name = gguf.file_name().and_then(|n| n.to_str())?;
    let build = build_override.or_else(|| installed_llama_build(llama_dir));
    let (file, size, supported) = match name {
        GEMMA_FILE => (MMPROJ_FILE, MMPROJ_SIZE, build_supports_gemma4uv(build)),
        GEMMA26_FILE => (MMPROJ26_FILE, MMPROJ26_SIZE, build_supports_26b(build)),
        _ => return None,
    };
    let proj = llama_dir.join(file);
    (supported && file_len(&proj) == size).then_some(proj)
}

/// The matching vision projector to attach for `gguf`, if present and loadable.
pub(super) fn mmproj_for_model(llama_dir: &Path, gguf: &Path) -> Option<PathBuf> {
    mmproj_for_model_with_build(llama_dir, gguf, None)
}

/// Whether the effective managed profile can accept screenshots on the server
/// Suflyor launches.
pub(super) fn managed_model_vision_capable(root: &Path, model: ManagedModel) -> bool {
    if !managed_model_present(root, model) {
        return false;
    }
    let llama_dir = root.join("llama.cpp");
    mmproj_for_model(&llama_dir, &llama_dir.join(model.file_name())).is_some()
}

/// True when F8's configured route resolves back to Suflyor's managed text
/// server. Besides `same`, a `local` vision provider with an empty (or explicit
/// managed) URL inherits `ai_local_base_url` and is the same unsafe route for a
/// text-only profile.
pub(super) fn vision_routes_to_managed_llama(cfg: &crate::config::Config) -> bool {
    match cfg.vision_provider.as_str() {
        "same" => true,
        "local" => {
            let base_url = if cfg.vision_local_base_url.trim().is_empty() {
                &cfg.ai_local_base_url
            } else {
                &cfg.vision_local_base_url
            };
            is_managed_llama_endpoint(base_url)
        }
        _ => false,
    }
}

#[cfg(test)]
mod managed_bearer_isolation_tests {
    use super::*;
    use crate::local_ai::{
        apply_result, apply_strata_choice, HardwareModelProfile, LocalAiResult, STRATA_BASE_URL,
    };

    #[test]
    fn switching_from_external_to_managed_engines_clears_external_bearer() {
        let root = Path::new("/nonexistent-test-root");
        let base_external = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:19123/v1".into(),
            ai_local_bearer: "external-secret-key".into(),
            ai_local_model: "ext-model".into(),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            ..crate::config::Config::default()
        };

        let mut cfg_result = base_external.clone();
        apply_result(
            &mut cfg_result,
            &LocalAiResult {
                ai_local_model: "gemma-4-12b".into(),
                ai_local_quality: false,
                ai_local_vision: false,
                hardware_profile: HardwareModelProfile::Fallback12B,
                stt_gigaam_dir: String::new(),
                on_gpu: false,
                cuda_version: None,
                servers: Vec::new(),
            },
        );
        assert_eq!(cfg_result.ai_local_base_url, LLAMA_BASE_URL);
        assert!(
            cfg_result.ai_local_bearer.is_empty(),
            "apply_result must clear external bearer before pointing at managed :8080"
        );
        assert_eq!(
            cfg_result.ai_local_ownership,
            crate::config::LocalServerOwnership::Managed
        );

        let mut cfg_llama = base_external.clone();
        let choice = ManagedLlamaChoice::new(false, LocalContextPreset::from_config(""));
        apply_llama_choice(&mut cfg_llama, root, &choice);
        assert_eq!(cfg_llama.ai_local_base_url, LLAMA_BASE_URL);
        assert!(
            cfg_llama.ai_local_bearer.is_empty(),
            "apply_llama_choice must clear external bearer before pointing at managed :8080"
        );

        let mut cfg_strata = base_external;
        apply_strata_choice(&mut cfg_strata, "strata-model");
        assert_eq!(cfg_strata.ai_local_base_url, STRATA_BASE_URL);
        assert!(
            cfg_strata.ai_local_bearer.is_empty(),
            "apply_strata_choice must clear external bearer before pointing at managed :8090"
        );
    }

    #[test]
    fn switching_to_managed_engines_never_leaks_separate_vision_local_bearer() {
        let root = Path::new("/nonexistent-test-root");
        // Separate vision token inheriting external :19123 -> moving text to Strata :8090
        // must pin vision_local_base_url to :19123 so F8 never sends that token to :8090.
        let mut cfg_move = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:19123/v1".into(),
            ai_local_bearer: "text-secret".into(),
            ai_local_model: "ext-model".into(),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            vision_provider: "local".into(),
            vision_local_base_url: String::new(),
            vision_local_bearer: "vision-secret".into(),
            vision_local_model: "ext-vision".into(),
            ..crate::config::Config::default()
        };
        apply_strata_choice(&mut cfg_move, "strata-model");
        assert_eq!(cfg_move.ai_local_base_url, STRATA_BASE_URL);
        assert_eq!(cfg_move.vision_local_base_url, "http://127.0.0.1:19123/v1");
        assert_eq!(cfg_move.vision_local_bearer, "vision-secret");
        let vep = cfg_move.vision_endpoint().expect("vision endpoint");
        assert_eq!(vep.base_url, "http://127.0.0.1:19123/v1");
        assert_eq!(vep.bearer, "vision-secret");

        // Same check for apply_llama_choice moving from :19123 -> :8080.
        let mut cfg_llama = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://127.0.0.1:19123/v1".into(),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            vision_provider: "local".into(),
            vision_local_base_url: String::new(),
            vision_local_bearer: "vision-secret".into(),
            ..crate::config::Config::default()
        };
        let choice = ManagedLlamaChoice::new(false, LocalContextPreset::from_config(""));
        apply_llama_choice(&mut cfg_llama, root, &choice);
        assert_eq!(cfg_llama.vision_local_base_url, "http://127.0.0.1:19123/v1");

        // External server on :8090 itself switching to Managed Strata :8090 must clear
        // the unbound inherited vision token so managed Strata never receives it.
        let mut cfg_same_port = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: STRATA_BASE_URL.into(),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            vision_provider: "local".into(),
            vision_local_base_url: String::new(),
            vision_local_bearer: "ext-8090-vision-secret".into(),
            ..crate::config::Config::default()
        };
        apply_strata_choice(&mut cfg_same_port, "strata-model");
        assert!(cfg_same_port.vision_local_bearer.is_empty());

        // Two-step hop: external :8090 -> managed llama :8080 (pins vision_local_base_url
        // to :8090) -> managed Strata :8090 must clear vision_local_bearer so F8 never
        // sends the old external key to managed Strata.
        let mut cfg_two_step = crate::config::Config {
            ai_provider: "local".into(),
            ai_local_base_url: "http://localhost:8090/v1".into(),
            ai_local_ownership: crate::config::LocalServerOwnership::External,
            vision_provider: "local".into(),
            vision_local_base_url: String::new(),
            vision_local_bearer: "ext-two-step-vision-secret".into(),
            ..crate::config::Config::default()
        };
        apply_llama_choice(&mut cfg_two_step, root, &choice);
        assert_eq!(
            cfg_two_step.vision_local_base_url,
            "http://localhost:8090/v1"
        );
        assert_eq!(
            cfg_two_step.vision_local_bearer,
            "ext-two-step-vision-secret"
        );
        apply_strata_choice(&mut cfg_two_step, "strata-model");
        assert!(
            cfg_two_step.vision_local_bearer.is_empty(),
            "two-step external :8090 -> llama -> managed Strata :8090 must clear vision bearer"
        );
        let vep = cfg_two_step.vision_endpoint().expect("vision endpoint");
        assert!(vep.bearer.is_empty());
    }
}
