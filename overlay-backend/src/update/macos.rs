use super::{fetch_latest_release, version_gt, GhRelease, REPO};
use anyhow::{ensure, Context, Result};
use reqwest::{redirect::Policy, Url};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_DMG_BYTES: u64 = 1024 * 1024 * 1024;
const DMG_FOOTER_SIZE: u64 = 512;
const USER_AGENT: &str = concat!("suflyor-updater/", env!("CARGO_PKG_VERSION"));

pub enum Release {
    Current(String),
    NoImage(String),
    NoChecksum(String),
    Available(MacUpdate),
}

pub struct MacUpdate {
    version: String,
    name: String,
    url: String,
    checksum: String,
}

impl MacUpdate {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub async fn open_disk_image(self) -> Result<()> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(300))
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() < 5 && trusted_cdn(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("untrusted macOS update redirect")
                }
            }))
            .build()?;
        let mut response = client
            .get(&self.url)
            .send()
            .await?
            .error_for_status()
            .context("disk image server returned an error status")?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "incomplete disk image response"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|size| size <= MAX_DMG_BYTES),
            "disk image exceeds download limit"
        );
        let directory = tempfile::Builder::new()
            .prefix("suflyor-update-")
            .tempdir()?;
        let path = directory.path().join(&self.name);
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        let mut hasher = Sha256::new();
        let mut bytes = 0;
        while let Some(chunk) = response.chunk().await? {
            bytes += chunk.len() as u64;
            ensure!(bytes <= MAX_DMG_BYTES, "disk image exceeds download limit");
            file.write_all(&chunk)?;
            hasher.update(&chunk);
        }
        validate_image(&mut file, bytes, hasher, &self.checksum)?;
        drop(file);

        let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let quarantine = format!("0081;{seconds:x};Suflyor;");
        ensure!(
            Command::new("/usr/bin/xattr")
                .args(["-w", "com.apple.quarantine", &quarantine])
                .arg(&path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success(),
            "could not quarantine the disk image"
        );
        ensure!(
            Command::new("/usr/bin/open")
                .args(["-a", "/System/Library/CoreServices/DiskImageMounter.app"])
                .arg(&path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success(),
            "could not open the disk image"
        );
        let _ = directory.keep();
        Ok(())
    }
}

pub fn failure_kind(error: &anyhow::Error) -> &'static str {
    if let Some(http) = error.downcast_ref::<reqwest::Error>() {
        if http.is_timeout() {
            "network timeout"
        } else if http.is_connect() {
            "connection or TLS handshake"
        } else if http.is_status() {
            "HTTP status"
        } else if http.is_redirect() {
            "redirect rejected"
        } else if http.is_decode() {
            "invalid response"
        } else {
            "HTTP transfer"
        }
    } else if error.downcast_ref::<std::io::Error>().is_some() {
        "local I/O"
    } else {
        "invalid metadata or unsuccessful disk image verification or handoff"
    }
}

pub async fn check_latest(current: &str) -> Result<Release> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(15))
        .redirect(Policy::none())
        .build()?;
    let release = fetch_latest_release(&client).await?;
    select_update(release, current, cfg!(target_arch = "aarch64"))
}

fn select_update(release: GhRelease, current: &str, apple_silicon: bool) -> Result<Release> {
    let tag = &release.tag_name;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    ensure!(
        version.len() <= 32
            && version.split('.').count() == 3
            && version.split('.').all(|part| {
                part.bytes().all(|byte| byte.is_ascii_digit()) && part.parse::<u64>().is_ok()
            }),
        "invalid stable release version"
    );
    let version = version.to_owned();
    if !version_gt(&version, current) {
        return Ok(Release::Current(version));
    }
    if !apple_silicon {
        return Ok(Release::NoImage(version));
    }
    let name = format!("Suflyor-{version}-macos-arm64.dmg");
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
    let mut candidates = release.assets.iter().filter(|asset| asset.name == name);
    let Some(asset) = candidates.next() else {
        return Ok(Release::NoImage(version));
    };
    ensure!(
        candidates.next().is_none() && asset.browser_download_url == url,
        "invalid macOS release asset"
    );
    let Some(checksum) = asset.digest.as_deref().and_then(parse_checksum) else {
        return Ok(Release::NoChecksum(version));
    };
    Ok(Release::Available(MacUpdate {
        version,
        name,
        url,
        checksum,
    }))
}

fn parse_checksum(digest: &str) -> Option<String> {
    let hex = digest.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_lowercase())
}

fn trusted_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

fn validate_image(
    image: &mut (impl Read + Seek),
    bytes: u64,
    hasher: Sha256,
    checksum: &str,
) -> Result<()> {
    ensure!(
        digest_hex(hasher) == checksum,
        "disk image SHA-256 mismatch"
    );
    ensure!(bytes > DMG_FOOTER_SIZE, "disk image is truncated");
    image
        .seek(SeekFrom::Start(bytes - DMG_FOOTER_SIZE))
        .context("seek to disk image footer")?;
    let mut magic = [0; 4];
    image
        .read_exact(&mut magic)
        .context("read disk image footer")?;
    ensure!(&magic == b"koly", "invalid disk image footer");
    Ok(())
}

fn digest_hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::GhAsset;
    use std::io::Cursor;

    fn fixture() -> GhRelease {
        let name = "Suflyor-9.0.1-macos-arm64.dmg".to_owned();
        GhRelease {
            tag_name: "v9.0.1".to_owned(),
            html_url: String::new(),
            assets: vec![GhAsset {
                browser_download_url: format!(
                    "https://github.com/{REPO}/releases/download/v9.0.1/{name}"
                ),
                name,
                digest: Some(format!("sha256:{}", "AB".repeat(32))),
            }],
        }
    }

    #[test]
    fn selects_only_newer_arm64_stable_image() -> Result<()> {
        assert!(matches!(
            select_update(fixture(), "9.0.1", true)?,
            Release::Current(_)
        ));
        assert!(matches!(
            select_update(fixture(), "9.0.0", false)?,
            Release::NoImage(_)
        ));
        let Release::Available(update) = select_update(fixture(), "9.0.1-rc.3", true)? else {
            anyhow::bail!("expected a verified macOS update");
        };
        assert_eq!(update.version(), "9.0.1");
        assert_eq!(update.checksum, "ab".repeat(32));
        let mut release = fixture();
        release.tag_name.push_str("-rc.1");
        assert!(select_update(release, "9.0.0", true).is_err());
        Ok(())
    }

    #[test]
    fn refuses_missing_wrong_or_unverifiable_assets() -> Result<()> {
        let mut release = fixture();
        release.assets[0].name = "suflyor-slint-setup.exe".to_owned();
        assert!(matches!(
            select_update(release, "9.0.0", true)?,
            Release::NoImage(_)
        ));
        let mut release = fixture();
        release.assets[0]
            .browser_download_url
            .push_str("?redirect=elsewhere");
        assert!(select_update(release, "9.0.0", true).is_err());
        let mut release = fixture();
        release.assets[0].digest = Some("sha256:not-a-digest".to_owned());
        assert!(matches!(
            select_update(release, "9.0.0", true)?,
            Release::NoChecksum(_)
        ));
        let mut release = fixture();
        release.assets[0].digest = None;
        assert!(matches!(
            select_update(release, "9.0.0", true)?,
            Release::NoChecksum(_)
        ));
        Ok(())
    }

    #[test]
    fn follows_only_exact_https_cdn_hosts() -> Result<()> {
        assert!(trusted_cdn(&Url::parse(
            "https://release-assets.githubusercontent.com/resource"
        )?));
        for url in [
            "http://release-assets.githubusercontent.com/resource",
            "https://release-assets.githubusercontent.com.example.org/resource",
            "https://name@objects.githubusercontent.com/resource",
            "https://objects.githubusercontent.com:444/resource",
            "https://github.com/other/repository/releases/download/v9/disk.dmg",
        ] {
            assert!(!trusted_cdn(&Url::parse(url)?));
        }
        Ok(())
    }

    #[test]
    fn verifies_checksum_and_disk_image_footer() {
        let mut data = vec![0; 1024];
        data[512..516].copy_from_slice(b"koly");
        let hash = Sha256::new_with_prefix(&data);
        let digest = digest_hex(hash.clone());
        assert!(validate_image(&mut Cursor::new(&data), 1024, hash.clone(), &digest).is_ok());
        assert!(validate_image(&mut Cursor::new(&data), 1024, hash, &"0".repeat(64)).is_err());
        data[512] = 0;
        let hash = Sha256::new_with_prefix(&data);
        let digest = digest_hex(hash.clone());
        assert!(validate_image(&mut Cursor::new(&data), 1024, hash, &digest).is_err());
    }
}
