//! Signed/pinned remote catalog refresh, verified disk cache persistence, and
//! pre-extraction SHA-256 archive verification.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::{is_valid_sha256, parse_and_validate, validate_monotonic_upgrade};
use super::types::{
    Artifact, CatalogManifest, CatalogSource, EngineDescriptor, EnginePackage, ModelRecipe,
    RecipeStatus,
};
use super::{EngineCatalog, RefreshOutcome};

fn refresh_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Hard cap on remote/cached catalog envelope size (2 MiB).
pub const MAX_CATALOG_ENVELOPE_BYTES: usize = 2 * 1024 * 1024;
/// Hard connect/request timeouts for catalog refresh.
pub const CATALOG_CONNECT_TIMEOUT_SECS: u64 = 10;
pub const CATALOG_REQUEST_TIMEOUT_SECS: u64 = 20;

/// Signed catalog envelope stored on disk and served over HTTPS.
/// Signatures are verified over the exact UTF-8 bytes of `manifest_json`
/// (`VerifyingKey::verify_strict`), preventing malleability and canonicalization drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedCatalogEnvelope {
    pub manifest_json: String,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub signature_hex: Option<String>,
}

/// Trust anchor required for EVERY remote catalog refresh AND disk cache load.
/// Unsigned / unpinned catalogs are always rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogTrustPolicy {
    /// Require a valid strict Ed25519 signature from one of the trusted public keys.
    Ed25519PublicKeys(Vec<[u8; 32]>),
    /// Require an exact pre-pinned SHA-256 hex digest of `manifest_json`.
    PinnedSha256(String),
}

impl CatalogTrustPolicy {
    /// Verify `envelope` cryptographically before parsing or trusting a single field.
    pub fn verify_envelope(&self, envelope: &SignedCatalogEnvelope) -> Result<()> {
        if envelope.manifest_json.len() > MAX_CATALOG_ENVELOPE_BYTES {
            bail!(
                "catalog manifest exceeds maximum size of {} bytes",
                MAX_CATALOG_ENVELOPE_BYTES
            );
        }
        match self {
            Self::Ed25519PublicKeys(keys) => {
                if keys.is_empty() {
                    bail!("no trusted Ed25519 catalog public keys configured");
                }
                let sig_hex = envelope
                    .signature_hex
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("catalog envelope is missing an Ed25519 signature"))?;
                let sig_bytes = decode_hex_fixed::<64>(sig_hex)
                    .context("decode catalog Ed25519 signature hex")?;
                let signature = Signature::from_bytes(&sig_bytes);
                let payload = envelope.manifest_json.as_bytes();
                for raw_key in keys {
                    if let Ok(verifying_key) = VerifyingKey::from_bytes(raw_key) {
                        if verifying_key.verify_strict(payload, &signature).is_ok() {
                            return Ok(());
                        }
                    }
                }
                bail!("catalog Ed25519 signature verification failed");
            }
            Self::PinnedSha256(expected_hex) => {
                let expected = expected_hex.trim();
                if !is_valid_sha256(expected) {
                    bail!("configured catalog pinned SHA-256 is invalid");
                }
                let actual = sha256_hex_bytes(envelope.manifest_json.as_bytes());
                if !actual.eq_ignore_ascii_case(expected) {
                    bail!("catalog SHA-256 mismatch (expected {expected}, got {actual})");
                }
                Ok(())
            }
        }
    }
}

/// Canonical cache file path under `default_root()` (respects `model_storage_root()`).
#[must_use]
pub fn default_catalog_cache_path() -> PathBuf {
    crate::local_ai::default_root()
        .join("catalog")
        .join("engine-catalog.signed.json")
}

/// Compute lowercase hex SHA-256 for an in-memory byte slice.
#[must_use]
pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    encode_hex(&digest)
}

#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode_hex_fixed<const N: usize>(hex: &str) -> Result<[u8; N]> {
    let trimmed = hex.trim();
    if !trimmed.is_ascii() {
        bail!("hex string contains non-ASCII characters");
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() != N * 2 {
        bail!("expected {} hex characters, got {}", N * 2, bytes.len());
    }
    let mut out = [0u8; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&bytes[idx * 2..idx * 2 + 2])
            .with_context(|| format!("invalid hex byte at offset {}", idx * 2))?;
        *slot = u8::from_str_radix(pair, 16)
            .with_context(|| format!("invalid hex byte at offset {}", idx * 2))?;
    }
    Ok(out)
}

/// Validate that a remote catalog refresh URL uses HTTPS and embeds no credentials.
pub fn validate_refresh_url(url: &str) -> Result<String> {
    let trimmed = url.trim();
    let parsed = url::Url::parse(trimmed).context("parse catalog refresh URL")?;
    if parsed.scheme() != "https" {
        bail!("catalog refresh URL must use https://");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("catalog refresh URL must not embed credentials");
    }
    if parsed.host_str().is_none() {
        bail!("catalog refresh URL is missing a host");
    }
    Ok(trimmed.to_string())
}

/// Parse, cryptographically verify, and schema-validate a signed envelope string.
pub fn parse_and_verify_envelope(
    raw_envelope: &str,
    trust: &CatalogTrustPolicy,
) -> Result<(SignedCatalogEnvelope, CatalogManifest)> {
    if raw_envelope.len() > MAX_CATALOG_ENVELOPE_BYTES {
        bail!(
            "catalog envelope exceeds maximum size of {} bytes",
            MAX_CATALOG_ENVELOPE_BYTES
        );
    }
    let envelope: SignedCatalogEnvelope =
        serde_json::from_str(raw_envelope).context("parse signed catalog envelope JSON")?;
    trust.verify_envelope(&envelope)?;
    let manifest = parse_and_validate(&envelope.manifest_json)?;
    Ok((envelope, manifest))
}

/// Load a verified catalog cache from `cache_path` under `trust`.
/// Corrupt, unsigned, tampered, or older-than-embedded caches are rejected and
/// safely fall back to the compiled-in baseline.
pub fn load_verified_catalog(
    cache_path: &Path,
    trust: &CatalogTrustPolicy,
) -> Result<EngineCatalog> {
    let embedded = EngineCatalog::embedded()?;
    use std::io::Read;
    let raw = match std::fs::File::open(cache_path).and_then(|f| {
        let mut text = String::new();
        f.take(MAX_CATALOG_ENVELOPE_BYTES as u64 + 1)
            .read_to_string(&mut text)?;
        Ok(text)
    }) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(embedded),
        Err(err) => {
            log::warn!("local-ai catalog cache unreadable (using embedded baseline): {err}");
            return Ok(embedded);
        }
    };
    match parse_and_verify_envelope(&raw, trust) {
        Ok((_env, candidate)) => {
            if let Err(err) = validate_monotonic_upgrade(embedded.manifest(), &candidate) {
                log::warn!(
                    "local-ai catalog cache rejected vs embedded baseline (using embedded): {err:#}"
                );
                return Ok(embedded);
            }
            if candidate.revision == embedded.manifest().revision {
                return Ok(embedded);
            }
            Ok(EngineCatalog::from_verified(
                candidate,
                CatalogSource::Cached {
                    path: cache_path.to_path_buf(),
                },
            ))
        }
        Err(err) => {
            log::warn!(
                "local-ai catalog cache failed verification (using embedded baseline): {err:#}"
            );
            Ok(embedded)
        }
    }
}

/// Verify a candidate signed envelope against BOTH `current` and the live
/// process-wide active catalog under a single synchronization lock, atomically
/// save the signed envelope to `cache_path` FIRST, and ONLY THEN swap the
/// in-memory active catalog (preventing split-brain and concurrent regressions).
pub fn apply_and_persist_verified_envelope(
    current: &EngineCatalog,
    raw_envelope: &str,
    trust: &CatalogTrustPolicy,
    cache_path: &Path,
) -> Result<(EngineCatalog, RefreshOutcome)> {
    let (envelope, candidate) = parse_and_verify_envelope(raw_envelope, trust)?;
    let _guard = refresh_lock().lock();

    let live_current = super::active_catalog().unwrap_or_else(|| current.clone());
    // Enforce monotonicity against BOTH the caller's snapshot and the latest
    // live active catalog so a racing older refresh can never regress revision.
    validate_monotonic_upgrade(current.manifest(), &candidate)?;
    validate_monotonic_upgrade(live_current.manifest(), &candidate)?;

    let effective_current = if live_current.manifest().revision >= current.manifest().revision {
        &live_current
    } else {
        current
    };

    let from = effective_current.manifest().revision;
    let to = candidate.revision;
    if to == from {
        return Ok((
            effective_current.clone(),
            RefreshOutcome::Unchanged { revision: from },
        ));
    }

    // Persist verified signed envelope atomically BEFORE activating in memory.
    if let Some(parent) = cache_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create catalog cache directory {}", parent.display()))?;
        }
    }
    let serialized = serde_json::to_vec_pretty(&envelope)
        .context("serialize verified signed catalog envelope")?;
    crate::paths::replace_private(cache_path, &serialized)
        .with_context(|| format!("persist verified catalog cache {}", cache_path.display()))?;

    let updated =
        EngineCatalog::from_verified(candidate, CatalogSource::Refreshed { revision: to });
    super::set_active_catalog(updated.clone());
    Ok((updated, RefreshOutcome::Updated { from, to }))
}

/// Fetch a signed catalog envelope over HTTPS with strict streaming size &
/// timeout caps, verify its signature/pin, reject downgrades or same-revision
/// content edits, persist atomically, and swap the active in-memory catalog.
pub async fn refresh_catalog_https(
    url: &str,
    trust: &CatalogTrustPolicy,
    cache_path: &Path,
) -> Result<(EngineCatalog, RefreshOutcome)> {
    let validated_url = validate_refresh_url(url)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(CATALOG_CONNECT_TIMEOUT_SECS))
        .timeout(Duration::from_secs(CATALOG_REQUEST_TIMEOUT_SECS))
        .build()
        .context("build HTTPS catalog refresh client")?;

    let mut resp = client
        .get(&validated_url)
        .send()
        .await
        .context("fetch remote engine catalog")?;
    if resp.status().is_redirection() {
        bail!("catalog refresh rejected HTTP redirect");
    }
    if !resp.status().is_success() {
        bail!("catalog refresh returned HTTP {}", resp.status());
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_CATALOG_ENVELOPE_BYTES as u64 {
            bail!(
                "remote catalog size {} exceeds cap of {} bytes",
                len,
                MAX_CATALOG_ENVELOPE_BYTES
            );
        }
    }

    // Stream chunks with a strict incremental cap so chunked responses without
    // Content-Length can never exhaust memory before rejection.
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.context("read remote catalog chunk")? {
        if buf.len().saturating_add(chunk.len()) > MAX_CATALOG_ENVELOPE_BYTES {
            bail!(
                "remote catalog payload exceeds cap of {} bytes",
                MAX_CATALOG_ENVELOPE_BYTES
            );
        }
        buf.extend_from_slice(&chunk);
    }

    let raw_envelope =
        String::from_utf8(buf).context("remote catalog envelope is not valid UTF-8")?;
    let current = super::active_catalog().unwrap_or(EngineCatalog::embedded()?);
    apply_and_persist_verified_envelope(&current, &raw_envelope, trust, cache_path)
}

/// Verify a downloaded archive's manifest membership, exact byte length, and
/// SHA-256 digest BEFORE unpacking a single entry. Always refuses `Preview`,
/// `ExternalOnly`, foreign (non-manifest) artifacts, or missing SHA-256 digests.
pub fn verify_archive_before_extract(
    recipe: &ModelRecipe,
    engine: &EngineDescriptor,
    packages: &[EnginePackage],
    artifact: &Artifact,
    archive_path: &Path,
) -> Result<()> {
    if !recipe.is_auto_installable(engine) {
        bail!(
            "refusing to extract archive for non-auto-installable recipe '{}' (status={:?}, install_mode={:?})",
            recipe.id,
            recipe.status,
            engine.install_mode
        );
    }
    if recipe.status != RecipeStatus::Verified {
        bail!(
            "refusing to extract archive for unverified recipe '{}'",
            recipe.id
        );
    }
    let belongs_to_recipe = recipe.artifacts.iter().any(|a| a == artifact);
    let belongs_to_package = packages
        .iter()
        .any(|pkg| pkg.engine == recipe.engine && pkg.artifacts.iter().any(|a| a == artifact));
    if !belongs_to_recipe && !belongs_to_package {
        bail!(
            "refusing to extract unpinned artifact '{}' that does not belong to verified recipe '{}' or its {:?} packages",
            artifact.name,
            recipe.id,
            recipe.engine
        );
    }
    if artifact.bytes == 0 {
        bail!("artifact '{}' has zero expected byte size", artifact.name);
    }
    if !is_valid_sha256(&artifact.sha256) {
        bail!(
            "artifact '{}' is missing a valid 64-hex SHA-256 digest",
            artifact.name
        );
    }
    let meta = std::fs::metadata(archive_path)
        .with_context(|| format!("stat downloaded archive {}", archive_path.display()))?;
    if meta.len() != artifact.bytes {
        bail!(
            "archive '{}' size mismatch before extraction (expected {} bytes, got {})",
            artifact.name,
            artifact.bytes,
            meta.len()
        );
    }
    crate::local_ai::verify_sha256(archive_path, &artifact.sha256, &artifact.name)
        .with_context(|| format!("SHA-256 check failed before extracting {}", artifact.name))?;
    Ok(())
}

/// Verify a pre-downloaded archive against the validated manifest (`recipe`/`packages`,
/// exact `bytes` + `sha256`) and only THEN invoke `extract_fn` to unpack into `target_dir`.
pub fn verified_extract_archive<F>(
    recipe: &ModelRecipe,
    engine: &EngineDescriptor,
    packages: &[EnginePackage],
    artifact: &Artifact,
    archive_path: &Path,
    target_dir: &Path,
    extract_fn: F,
) -> Result<()>
where
    F: FnOnce(&Path, &Path) -> Result<()>,
{
    verify_archive_before_extract(recipe, engine, packages, artifact, archive_path)?;
    if target_dir.try_exists()? {
        // A pre-existing destination may contain user files. Never remove it.
        return extract_fn(archive_path, target_dir);
    }
    // Publish new installs only after extraction succeeds. A concurrent
    // install cannot cause cleanup to remove someone else's destination.
    let parent = target_dir.parent().context("missing extraction parent")?;
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    extract_fn(archive_path, staging.path())?;
    std::fs::rename(staging.path(), target_dir).context("publish extracted engine")?;
    Ok(())
}

/// Distribution builds may opt in to a release channel. Both trust anchor
/// and endpoint belong to the build, never to an unverified disk cache.
pub(super) fn channel() -> Option<(&'static str, CatalogTrustPolicy)> {
    let url = option_env!("SUFLYOR_CATALOG_URL")?;
    let key = decode_hex_fixed::<32>(option_env!("SUFLYOR_CATALOG_ED25519")?).ok()?;
    validate_refresh_url(url).ok()?;
    Some((url, CatalogTrustPolicy::Ed25519PublicKeys(vec![key])))
}

/// Called on the discovery worker only for an explicit refresh.
pub fn refresh_configured() -> Result<()> {
    let Some((url, trust)) = channel() else {
        return Ok(());
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(refresh_catalog_https(
        url,
        &trust,
        &default_catalog_cache_path(),
    ))?;
    Ok(())
}
