//! In-app auto-update against the project's GitHub Releases.
//!
//! Flow (driven by the Settings → Updates tab):
//!   1. `check_latest(current)` → GET `/releases/latest`, parse the tag +
//!      the installer asset URL, and report whether it's newer.
//!   2. `download_installer(url)` → stream the asset to `%TEMP%`, but ONLY
//!      from a github.com / githubusercontent.com host (defence against a
//!      tampered API response pointing elsewhere).
//!   3. `run_installer(path)` → launch the NSIS installer; the caller then
//!      quits the app so the installer can overwrite the running binary.
//!
//! The repo + asset name are HARD-CODED — there is no user-supplied URL,
//! so the download target can't be redirected by config or UI input.

use anyhow::{bail, Context, Result};
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
pub mod macos;

/// `owner/repo` of the official release channel.
const REPO: &str = "PavelLizunov/suflyor";
/// Installer asset filename produced by `scripts/build-slint-release.ps1`.
const INSTALLER_ASSET: &str = "suflyor-slint-setup.exe";

/// Result of an update check.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    /// Latest release version, tag with any leading `v` stripped (e.g. `0.2.1`).
    pub latest_version: String,
    /// True when `latest_version` is strictly newer than the current build.
    pub newer: bool,
    /// Direct download URL of the installer asset (empty if none attached).
    pub download_url: String,
    /// Human-facing release page (for the "open in browser" fallback).
    pub release_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    /// GitHub API asset digest, e.g. "sha256:abcd…". Absent on older releases.
    #[serde(default)]
    digest: Option<String>,
}

async fn fetch_latest_release(client: &reqwest::Client) -> Result<GhRelease> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    client
        .get(url)
        .send()
        .await
        .context("GET releases/latest")?
        .error_for_status()
        .context("releases/latest returned an error status")?
        .json()
        .await
        .context("parse releases/latest JSON")
}

/// Parse a dotted version into `(major, minor, patch, release_rank)`,
/// ignoring a leading `v`. `release_rank` is 1 for a final release and 0
/// when a `-pre`/`-rc` suffix is present, so `0.2.0` correctly ranks above
/// `0.2.0-pre` (a pre-release precedes its release). Non-numeric parts
/// become 0.
fn parse_ver(s: &str) -> (u64, u64, u64, u8) {
    let s = s.trim().trim_start_matches('v');
    let has_pre = s.contains('-');
    let core = s.split('-').next().unwrap_or(s);
    let mut it = core.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        u8::from(!has_pre),
    )
}

/// True if `a` is a strictly newer version than `b`.
#[must_use]
pub fn version_gt(a: &str, b: &str) -> bool {
    parse_ver(a) > parse_ver(b)
}

/// Select the canonical installer asset's download URL from a release's assets.
/// Requires the EXACT `INSTALLER_ASSET` name — there is deliberately NO "any
/// *.exe" fallback, so a renamed/stray/attacker-attached executable in the
/// release can never be chosen as the installer that `run_installer` spawns.
/// Returns an empty string when the named asset is absent (the UI then offers
/// the "open release page" path instead of auto-running anything).
fn pick_installer_url(assets: &[GhAsset]) -> String {
    if cfg!(target_os = "linux") {
        return String::new();
    }
    assets
        .iter()
        .find(|a| a.name == INSTALLER_ASSET)
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default()
}

/// Query the latest release. `current_version` is the running build's
/// version (e.g. `env!("CARGO_PKG_VERSION")`).
///
/// GitHub requires a User-Agent header or it returns 403; we set one.
/// `/releases/latest` only returns non-prerelease releases, so a `-pre`
/// tagged release is correctly ignored.
pub async fn check_latest(current_version: &str) -> Result<UpdateInfo> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("suflyor-updater/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .context("build reqwest client")?;
    let rel = fetch_latest_release(&client).await?;

    let latest = rel.tag_name.trim_start_matches('v').to_string();
    let download_url = pick_installer_url(&rel.assets);

    Ok(UpdateInfo {
        newer: version_gt(&latest, current_version),
        latest_version: latest,
        download_url,
        release_url: rel.html_url,
    })
}

/// Allow-list of hosts and paths the installer may be downloaded from.
/// Requires HTTPS, exact repo path on github.com or approved CDN hosts,
/// and rejects userinfo, domain-prefix, non-standard port, or case spoofing.
fn is_trusted_download(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    if parsed.port_or_known_default() != Some(443) {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };

    match host {
        "github.com" => {
            let repo_prefix = format!("/{REPO}/");
            parsed.path().starts_with(&repo_prefix)
        }
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" => true,
        _ => false,
    }
}

/// Re-query the latest release and return the expected SHA-256 (lowercase hex)
/// for the asset at `url`, from GitHub's API `digest` field ("sha256:…").
///
/// Returns `Ok(Some(hex))` when a digest is present, `Ok(None)` when the asset
/// is found but carries no digest (older releases), and `Err` when the metadata
/// fetch itself failed. The caller (P1.6) MUST distinguish these: a transient
/// fetch error means "retry", while a genuinely-absent digest means "this
/// release can't be verified". Verifying against the API digest closes the
/// "truncated / CDN-tampered download executed" gap; it does NOT defend a fully
/// compromised GitHub release (that needs Authenticode + a code-signing cert,
/// which this project does not have).
async fn expected_sha256_for(client: &reqwest::Client, url: &str) -> Result<Option<String>> {
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let rel: GhRelease = client
        .get(&api)
        .send()
        .await
        .context("GET releases/latest (for digest)")?
        .error_for_status()
        .context("releases/latest (for digest) returned an error status")?
        .json()
        .await
        .context("parse releases/latest JSON (for digest)")?;
    let Some(asset) = rel.assets.iter().find(|a| a.browser_download_url == url) else {
        return Ok(None);
    };
    Ok(asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|h| h.to_lowercase()))
}

/// Download the installer to `%TEMP%\suflyor-update\` and return its path.
/// Refuses any non-GitHub URL.
pub async fn download_installer(url: &str) -> Result<PathBuf> {
    if cfg!(target_os = "linux") {
        bail!("the Windows installer is not supported on Linux");
    }
    if !is_trusted_download(url) {
        bail!("refusing to download installer from untrusted URL");
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("suflyor-updater/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .context("build reqwest client")?;
    let bytes = client
        .get(url)
        .send()
        .await
        .context("GET installer asset")?
        .error_for_status()
        .context("installer download returned an error status")?
        .bytes()
        .await
        .context("read installer bytes")?;
    if bytes.len() < 100_000 {
        bail!(
            "downloaded installer is implausibly small ({} bytes)",
            bytes.len()
        );
    }
    // Reject anything that isn't a Windows PE binary (an HTML error page or a
    // truncated blob that slipped past the size floor).
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        bail!("downloaded installer is not a Windows executable (bad header)");
    }
    // Verify SHA-256 against GitHub's API digest. Policy (audit P1.6): FAIL-CLOSED
    // — without a verified hash we refuse to run an installer that will overwrite
    // the running binary. This repo's releases DO carry an API digest (GitHub
    // computes it server-side), so the normal path always verifies; the fallback
    // bails point the user at the GitHub releases page for a manual install,
    // which the Updates tab keeps the app open to perform. A transient metadata
    // fetch error is distinguished from a genuinely-absent digest so a network
    // blip reads as "retry" rather than "this release is unverifiable".
    match expected_sha256_for(&client, url).await {
        Ok(Some(expected)) => {
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
            let got: String = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if got != expected {
                bail!(
                    "installer SHA-256 mismatch — refusing to run (expected {expected}, got {got})"
                );
            }
            log::info!("update: installer sha256 verified");
        }
        Ok(None) => bail!(
            "this release has no SHA-256 digest to verify the installer — refusing to auto-install for safety; please update manually from the GitHub releases page"
        ),
        Err(e) => bail!(
            "could not fetch the release digest to verify the installer ({e}) — refusing to auto-install; check your connection and retry, or update manually from the releases page"
        ),
    }
    stage_installer(&std::env::temp_dir(), &bytes)
}

fn stage_installer(temp: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let dir = temp.join("suflyor-update");
    crate::paths::storage::create_dir(&dir, true).context("create temp update dir")?;
    let path = dir.join(INSTALLER_ASSET);
    crate::paths::replace_private(&path, bytes).context("write installer to temp")?;
    Ok(path)
}

/// Launch the downloaded installer (detached). The caller MUST exit the app
/// right after so the installer can overwrite the running binary; the NSIS
/// installer's first page is interactive, giving the app time to quit.
pub fn run_installer(path: &Path) -> Result<()> {
    if cfg!(target_os = "linux") {
        bail!("the Windows installer is not supported on Linux");
    }
    std::process::Command::new(path)
        .spawn()
        .context("launch installer")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn installer_staging_is_private_and_does_not_follow_links() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("suflyor-update");
        let other = tmp.path().join("other");
        std::fs::create_dir(&other)?;
        symlink(&other, &dir)?;
        assert!(stage_installer(tmp.path(), b"new").is_err());
        std::fs::remove_file(&dir)?;
        std::fs::create_dir(&dir)?;
        let target = other.join("existing");
        std::fs::write(&target, b"saved")?;
        symlink(&target, dir.join(INSTALLER_ASSET))?;
        let file = stage_installer(tmp.path(), b"new")?;
        assert_eq!(std::fs::read(&target)?, b"saved");
        assert_eq!(std::fs::read(&file)?, b"new");
        assert_eq!(std::fs::metadata(dir)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(file)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn version_compare() {
        assert!(version_gt("0.2.1", "0.2.0"));
        assert!(version_gt("0.3.0", "0.2.9"));
        assert!(version_gt("1.0.0", "0.9.9"));
        assert!(!version_gt("0.2.0", "0.2.0"));
        assert!(!version_gt("0.2.0", "0.2.1"));
        // leading v + pre-release suffix are ignored on both sides
        assert!(version_gt("v0.2.0", "0.2.0-pre"));
        assert!(!version_gt("0.2.0-pre", "v0.2.0"));
    }

    #[test]
    fn untrusted_download_host_rejected() {
        // Legitimate release and CDN URLs
        assert!(is_trusted_download(
            "https://github.com/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));
        assert!(is_trusted_download(
            "https://objects.githubusercontent.com/github-production-release-asset-262108/12345"
        ));
        assert!(is_trusted_download(
            "https://release-assets.githubusercontent.com/12345/suflyor-slint-setup.exe"
        ));
        // Host uppercase normalization test
        assert!(is_trusted_download(
            "https://GITHUB.COM/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));

        // Rejections: wrong repo, non-HTTPS, unknown host
        assert!(!is_trusted_download(
            "https://github.com/other/repo/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));
        assert!(!is_trusted_download("https://evil.example.com/x.exe"));
        assert!(!is_trusted_download(
            "http://github.com/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));

        // Domain-prefix spoofing
        assert!(!is_trusted_download(
            "https://github.com.evil.com/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));
        assert!(!is_trusted_download(
            "https://objects.githubusercontent.com.evil.com/asset.exe"
        ));

        // Userinfo spoofing
        assert!(!is_trusted_download(
            "https://github.com@evil.com/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));
        assert!(!is_trusted_download(
            "https://user:pass@github.com/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));

        // Case spoofing in repo path
        assert!(!is_trusted_download(
            "https://github.com/pavellizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));

        // Non-standard port
        assert!(!is_trusted_download(
            "https://github.com:8443/PavelLizunov/suflyor/releases/download/v0.2.0/suflyor-slint-setup.exe"
        ));

        // Invalid URL string
        assert!(!is_trusted_download("not a valid url"));
    }

    #[test]
    fn installer_asset_requires_exact_name() {
        let canonical =
            "https://github.com/PavelLizunov/suflyor/releases/download/v1/suflyor-slint-setup.exe";
        let assets = vec![
            GhAsset {
                name: "release-notes.txt".to_string(),
                browser_download_url: "https://x/notes.txt".to_string(),
                digest: None,
            },
            GhAsset {
                name: INSTALLER_ASSET.to_string(),
                browser_download_url: canonical.to_string(),
                digest: None,
            },
        ];
        if cfg!(target_os = "linux") {
            assert_eq!(pick_installer_url(&assets), "");
            assert!(run_installer(Path::new("must-not-start.exe")).is_err());
        } else {
            assert_eq!(pick_installer_url(&assets), canonical);
        }

        // A stray/renamed .exe must NOT be picked when the canonical asset is
        // absent — pre-fix, the `.or_else(... ends_with(".exe"))` fallback would
        // have returned this and run_installer would have spawned it.
        let stray = vec![GhAsset {
            name: "totally-not-the-installer.exe".to_string(),
            browser_download_url: "https://github.com/x/stray.exe".to_string(),
            digest: None,
        }];
        assert_eq!(pick_installer_url(&stray), "");

        assert_eq!(pick_installer_url(&[]), "");
    }
}
