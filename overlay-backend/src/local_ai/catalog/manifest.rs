use std::collections::HashSet;

use anyhow::{bail, Context, Result};

use super::types::{Artifact, CatalogManifest, EngineId, RecipeStatus};

pub const CURRENT_SCHEMA: u32 = 1;

/// Parse and validate a catalog manifest JSON string.
///
/// Validation rejects:
/// - unsupported schema versions
/// - duplicate engine, package, or recipe IDs
/// - package or recipe references to unknown engines
/// - non-HTTPS artifact URLs
/// - `Verified` recipes carrying unpinned `/resolve/main/` Hugging Face URLs,
///   zero-byte artifacts, or invalid SHA-256 digests
pub fn parse_and_validate(json_text: &str) -> Result<CatalogManifest> {
    let manifest: CatalogManifest =
        serde_json::from_str(json_text).context("parse engine catalog manifest JSON")?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// Validate a deserialized manifest structure and all cross-references.
pub fn validate_manifest(manifest: &CatalogManifest) -> Result<()> {
    if manifest.schema != CURRENT_SCHEMA {
        bail!(
            "unsupported engine catalog schema {} (expected {CURRENT_SCHEMA})",
            manifest.schema
        );
    }
    if manifest.engines.is_empty() {
        bail!("engine catalog manifest defines no engines");
    }

    let mut engine_ids: HashSet<EngineId> = HashSet::new();
    for engine in &manifest.engines {
        if engine.name.trim().is_empty() {
            bail!("engine {:?} has an empty display name", engine.id);
        }
        if !engine.homepage.starts_with("https://") {
            bail!(
                "engine {:?} homepage must use https:// (got {:?})",
                engine.id,
                engine.homepage
            );
        }
        if !engine_ids.insert(engine.id) {
            bail!("duplicate engine descriptor for {:?}", engine.id);
        }
        if matches!(engine.id, EngineId::Plinth | EngineId::Maya)
            && (engine.install_mode != super::types::InstallMode::ExternalOnly
                || engine.supports_managed_install)
        {
            bail!(
                "engine {:?} must remain external_only without managed installation",
                engine.id
            );
        }
        if engine.default_port == Some(super::runtime::WHISPER_RESERVED_PORT) {
            bail!(
                "engine {:?} must not claim Whisper STT port :{}",
                engine.id,
                super::runtime::WHISPER_RESERVED_PORT
            );
        }
        if engine.id == EngineId::Mlx && engine.default_port.is_some() {
            bail!("engine Mlx must not declare a static default_port");
        }
    }

    let mut package_ids: HashSet<&str> = HashSet::new();
    for pkg in &manifest.packages {
        if pkg.id.trim().is_empty() {
            bail!("engine package has an empty id");
        }
        if !package_ids.insert(pkg.id.as_str()) {
            bail!("duplicate engine package id: {}", pkg.id);
        }
        if !engine_ids.contains(&pkg.engine) {
            bail!(
                "engine package {} references unknown engine {:?}",
                pkg.id,
                pkg.engine
            );
        }
        for artifact in &pkg.artifacts {
            validate_artifact(artifact, true, &format!("package {}", pkg.id))?;
        }
    }

    let mut recipe_ids: HashSet<&str> = HashSet::new();
    for recipe in &manifest.recipes {
        if recipe.id.trim().is_empty()
            || !recipe
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            || matches!(recipe.id.as_str(), "." | "..")
        {
            bail!("model recipe has an empty id");
        }
        if !recipe_ids.insert(recipe.id.as_str()) {
            bail!("duplicate model recipe id: {}", recipe.id);
        }
        if !engine_ids.contains(&recipe.engine) {
            bail!(
                "model recipe {} references unknown engine {:?}",
                recipe.id,
                recipe.engine
            );
        }
        if recipe.model_id.trim().is_empty() {
            bail!("model recipe {} has an empty model_id", recipe.id);
        }
        let strict_pins = recipe.status == RecipeStatus::Verified;
        for artifact in &recipe.artifacts {
            validate_artifact(artifact, strict_pins, &format!("recipe {}", recipe.id))?;
        }
    }

    Ok(())
}

/// Ensure a remote/cached update does not downgrade a previously accepted revision
/// or mutate manifest contents without advancing the revision.
pub fn validate_monotonic_upgrade(
    current: &CatalogManifest,
    candidate: &CatalogManifest,
) -> Result<()> {
    if candidate.revision < current.revision {
        bail!(
            "refusing catalog downgrade from revision {} to {}",
            current.revision,
            candidate.revision
        );
    }
    if candidate.revision == current.revision && candidate != current {
        bail!(
            "refusing modified catalog content at unchanged revision {}",
            current.revision
        );
    }
    Ok(())
}

fn validate_artifact(artifact: &Artifact, require_pinned_digest: bool, owner: &str) -> Result<()> {
    if artifact.name.trim().is_empty()
        || artifact.name.contains(['/', '\\', ':'])
        || matches!(artifact.name.as_str(), "." | "..")
    {
        bail!("{owner}: artifact has an empty name");
    }
    if !artifact.url.starts_with("https://") {
        bail!("{owner}: artifact {} must use https:// URL", artifact.name);
    }
    if require_pinned_digest {
        if artifact.bytes == 0 {
            bail!(
                "{owner}: verified artifact {} has zero bytes",
                artifact.name
            );
        }
        if !is_valid_sha256(&artifact.sha256) {
            bail!(
                "{owner}: verified artifact {} has invalid sha256",
                artifact.name
            );
        }
        if artifact.url.contains("huggingface.co/") && artifact.url.contains("/resolve/main/") {
            bail!(
                "{owner}: verified artifact {} must pin an immutable Hugging Face revision instead of /resolve/main/",
                artifact.name
            );
        }
    }
    Ok(())
}

#[must_use]
pub fn is_valid_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}
