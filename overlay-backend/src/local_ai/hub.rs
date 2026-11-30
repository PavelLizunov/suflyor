//! Public GGUF discovery and revision-pinned downloads for the user's model library.
use super::{
    bail_if_cancelled, curl_resumable, default_root, ensure_disk_space, file_len,
    sha256_hex_with_progress, Progress,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};
use url::Url;

const HUB: &str = "https://huggingface.co";

#[derive(Clone)]
pub struct HubFile {
    pub path: String,
    pub size: u64,
    sha256: String,
}

impl HubFile {
    /// The manifest SHA-256 used by [`download_variant`]. A caller that pins an
    /// exact revision can compare this before downloading.
    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}
#[derive(Clone)]
pub struct HubVariant {
    pub quant: String,
    pub files: Vec<HubFile>,
    pub total_size: u64,
}
#[derive(Clone)]
pub struct HubListing {
    pub id: String,
    pub revision: String,
    pub variants: Vec<HubVariant>,
}
#[derive(Deserialize)]
pub struct HubRepoHit {
    pub id: String,
}
pub enum HubTarget {
    Repo {
        id: String,
    },
    File {
        id: String,
        revision: String,
        path: String,
    },
}

fn safe_part(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
    !part.is_empty()
        && part.len() <= 200
        && !part.starts_with('.')
        && !part.ends_with(['.', ' '])
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(&b))
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}
pub fn parse_hub_target(input: &str) -> Result<HubTarget> {
    let text = input.trim();
    let text = text
        .strip_prefix("https://huggingface.co/")
        .or_else(|| text.strip_prefix("https://hf.co/"))
        .or_else(|| text.strip_prefix("hf.co/"))
        .unwrap_or(text);
    let text = text
        .strip_suffix("?download=true")
        .unwrap_or(text)
        .trim_end_matches('/');
    let parts: Vec<_> = text.split('/').collect();
    ensure!(
        parts.len() >= 2 && parts.iter().all(|p| safe_part(p)),
        "invalid model link"
    );
    let id = parts[..2].join("/");
    match &parts[..] {
        [_, _] => Ok(HubTarget::Repo { id }),
        [_, _, "resolve" | "blob", rev, names @ ..]
            if names
                .last()
                .is_some_and(|p| p.to_ascii_lowercase().ends_with(".gguf")) =>
        {
            Ok(HubTarget::File {
                id,
                revision: rev.to_string(),
                path: names.join("/"),
            })
        }
        _ => anyhow::bail!("expected a Hub repository or GGUF file"),
    }
}

async fn metadata<T: serde::de::DeserializeOwned>(url: Url) -> Result<T> {
    let mut reply = crate::ai::control::http_client()
        .get(url)
        .timeout(Duration::from_secs(12))
        .send()
        .await?
        .error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 8 * 1024 * 1024,
            "model catalogue too large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&body)?)
}

pub async fn search_repos(term: &str) -> Result<Vec<HubRepoHit>> {
    let mut url = Url::parse(&format!("{HUB}/api/models"))?;
    url.query_pairs_mut().extend_pairs([
        ("search", term),
        ("filter", "gguf"),
        ("sort", "downloads"),
        ("limit", "24"),
    ]);
    metadata(url).await
}

#[derive(Deserialize)]
struct Manifest {
    sha: String,
    siblings: Vec<Sibling>,
}
#[derive(Deserialize)]
struct Sibling {
    rfilename: String,
    size: Option<u64>,
    lfs: Option<Lfs>,
}
#[derive(Deserialize)]
struct Lfs {
    sha256: Option<String>,
}

pub async fn fetch_listing(input: &str) -> Result<HubListing> {
    let (id, rev) = match parse_hub_target(input)? {
        HubTarget::Repo { id } => (id, "main".into()),
        HubTarget::File { id, revision, .. } => (id, revision),
    };
    let url = Url::parse(&format!("{HUB}/api/models/{id}/revision/{rev}?blobs=true"))?;
    let m: Manifest = metadata(url).await?;
    ensure!(
        digest(&m.sha, 40) && (!digest(&rev, 40) || rev.eq_ignore_ascii_case(&m.sha)),
        "unexpected Hub revision"
    );
    Ok(HubListing {
        id,
        revision: m.sha,
        variants: variants(m.siblings),
    })
}

fn digest(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parts(stem: &str) -> Option<(&str, u32, u32)> {
    let (left, n) = stem.rsplit_once("-of-")?;
    let (base, i) = left.rsplit_once('-')?;
    if i.len() != 5 || n.len() != 5 {
        return None;
    }
    Some((base, i.parse().ok()?, n.parse().ok()?))
}

fn variants(siblings: Vec<Sibling>) -> Vec<HubVariant> {
    let mut groups: BTreeMap<(String, u32), Vec<(u32, HubFile)>> = BTreeMap::new();
    for f in siblings {
        let path = f.rfilename;
        let lower = path.to_ascii_lowercase();
        if !lower.ends_with(".gguf")
            || !path.split('/').all(safe_part)
            || [
                "mmproj",
                "projector",
                "adapter",
                "drafter",
                "mtp-",
                "whisper",
            ]
            .iter()
            .any(|w| lower.contains(w))
        {
            continue;
        }
        let Some(sha) = f.lfs.and_then(|l| l.sha256).filter(|s| digest(s, 64)) else {
            continue;
        };
        let Some(size) = f.size.filter(|n| *n >= 4) else {
            continue;
        };
        let stem = &path[..path.len() - 5];
        let (name, index, count) = parts(stem).unwrap_or((stem, 1, 1));
        if index == 0 || index > count || count > 4096 {
            continue;
        }
        groups.entry((name.to_owned(), count)).or_default().push((
            index,
            HubFile {
                path,
                size,
                sha256: sha,
            },
        ));
    }
    groups
        .into_iter()
        .filter_map(|((name, count), mut members)| {
            members.sort_by_key(|m| m.0);
            if members.len() != count as usize
                || members.iter().enumerate().any(|(i, m)| m.0 != i as u32 + 1)
            {
                return None;
            }
            let files: Vec<_> = members.into_iter().map(|(_, f)| f).collect();
            let total_size = files.iter().try_fold(0u64, |s, f| s.checked_add(f.size))?;
            let leaf = name.rsplit('/').next()?;
            let quant = leaf.rsplit('-').next().unwrap_or(leaf).to_string();
            Some(HubVariant {
                quant,
                files,
                total_size,
            })
        })
        .collect()
}

pub fn library_dir() -> PathBuf {
    crate::paths::configured_model_storage_root().unwrap_or_else(default_root)
}

fn matches_digest(
    path: &Path,
    file: &HubFile,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<bool> {
    let mut last_percent = None;
    let actual = sha256_hex_with_progress(path, |done| {
        bail_if_cancelled(cancel)?;
        let percent = done.saturating_mul(100) / file.size.max(1);
        if last_percent != Some(percent) {
            on(Progress::Bytes {
                label: "Checking GGUF".into(),
                done,
                total: file.size,
            });
            last_percent = Some(percent);
        }
        Ok(())
    })?;
    bail_if_cancelled(cancel)?;
    Ok(actual.eq_ignore_ascii_case(&file.sha256))
}

/// Keep partial sets outside the library scanner until every shard verifies.
pub fn download_variant(
    listing: &HubListing,
    variant: &HubVariant,
    library: &Path,
    cancel: &AtomicBool,
    on: &dyn Fn(Progress),
) -> Result<Vec<PathBuf>> {
    use sha2::{Digest, Sha256};
    bail_if_cancelled(cancel)?;
    let first = variant.files.first().context("empty variant")?;
    let key = crate::download::hex(&Sha256::digest(first.path.as_bytes()));
    let mut dir = library.join("hub");
    for part in listing.id.split('/') {
        ensure!(safe_part(part), "invalid repo");
        dir.push(part);
    }
    ensure!(digest(&listing.revision, 40), "invalid revision");
    dir.push(&listing.revision);
    let dest = dir.join(&key[..16]);
    let staging = dir.join(format!(".partial-{}", &key[..16]));
    let names: Vec<_> = variant
        .files
        .iter()
        .map(|f| Path::new(&f.path).file_name().context("missing file name"))
        .collect::<Result<_>>()?;
    let cached: Vec<_> = names.iter().map(|n| dest.join(n)).collect();
    let published = dest.is_dir();
    let mut missing = Vec::new();
    for ((file, name), path) in variant.files.iter().zip(names).zip(&cached) {
        bail_if_cancelled(cancel)?;
        if published
            && path.is_file()
            && file_len(path) == file.size
            && matches_digest(path, file, cancel, on)?
        {
            continue;
        }
        missing.push((file, name));
    }
    if missing.is_empty() {
        return Ok(cached);
    }
    std::fs::create_dir_all(&staging)?;
    let need = missing
        .iter()
        .map(|(f, n)| f.size.saturating_sub(file_len(&staging.join(n))))
        .sum();
    ensure_disk_space(&staging, need, on)?;
    for (file, n) in &missing {
        let tmp = staging.join(n);
        let url = Url::parse(&format!(
            "{HUB}/{}/resolve/{}/{}",
            listing.id, listing.revision, file.path
        ))?;
        curl_resumable(url.as_str(), &tmp, file.size, "GGUF", cancel, on)?;
        ensure!(file_len(&tmp) == file.size, "incomplete GGUF");
        if !matches_digest(&tmp, file, cancel, on)? {
            let _ = std::fs::remove_file(&tmp);
            anyhow::bail!("GGUF failed its SHA-256 integrity check");
        }
        ensure!(
            super::valid_custom_gguf_path(&tmp.to_string_lossy()).is_some(),
            "invalid GGUF header"
        );
    }
    bail_if_cancelled(cancel)?;
    if published {
        // A previously published set may have lost a shard. Replace only the
        // missing or corrupt files after all their replacements verify.
        for (_, name) in missing {
            std::fs::rename(staging.join(name), dest.join(name))?;
        }
        let _ = std::fs::remove_dir(&staging);
    } else {
        std::fs::rename(staging, dest)?;
    }
    Ok(cached)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repairs_a_corrupt_published_shard_from_fully_staged_bytes() -> Result<()> {
        use sha2::{Digest, Sha256};
        let library = tempfile::tempdir()?;
        let file = HubFile {
            path: "tiny.gguf".into(),
            size: 8,
            sha256: crate::download::hex(&Sha256::digest(b"GGUFtest")),
        };
        let key = crate::download::hex(&Sha256::digest(file.path.as_bytes()));
        let listing = HubListing {
            id: "owner/repo".into(),
            revision: "b".repeat(40),
            variants: vec![],
        };
        let root = library
            .path()
            .join("hub/owner/repo")
            .join(&listing.revision);
        let published = root.join(&key[..16]);
        let staged = root.join(format!(".partial-{}", &key[..16]));
        std::fs::create_dir_all(&published)?;
        std::fs::create_dir_all(&staged)?;
        std::fs::write(published.join(&file.path), b"GGUFbad!")?;
        std::fs::write(staged.join(&file.path), b"GGUFtest")?;
        let variant = HubVariant {
            quant: "test".into(),
            total_size: file.size,
            files: vec![file],
        };
        let paths = download_variant(
            &listing,
            &variant,
            library.path(),
            &AtomicBool::new(false),
            &|_| {},
        )?;
        assert_eq!(paths, vec![published.join("tiny.gguf")]);
        assert_eq!(std::fs::read(&paths[0])?, b"GGUFtest");
        Ok(())
    }

    #[test]
    fn cancelling_hash_verification_keeps_the_file_for_retry() -> Result<()> {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fixture.gguf");
        let bytes = vec![7_u8; 2 * 1024 * 1024];
        std::fs::write(&path, &bytes)?;
        let file = HubFile {
            path: "fixture.gguf".into(),
            size: bytes.len() as u64,
            sha256: super::super::sha256_hex_of(&path).context("fixture digest")?,
        };
        let cancel = AtomicBool::new(false);
        let result = matches_digest(&path, &file, &cancel, &|event| {
            if matches!(event, Progress::Bytes { done, total, .. } if done > 0 && done < total) {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(result.is_err_and(|e| e.to_string() == super::super::CANCEL_SENTINEL));
        cancel.store(false, Ordering::Relaxed);
        assert!(matches_digest(&path, &file, &cancel, &|_| {})?);
        Ok(())
    }

    fn file(name: &str) -> Sibling {
        Sibling {
            rfilename: name.into(),
            size: Some(123),
            lfs: Some(Lfs {
                sha256: Some("a".repeat(64)),
            }),
        }
    }
    #[test]
    fn requires_complete_verified_sets() {
        let rows = variants(vec![
            file("Q4/a-Q4-00002-of-00002.gguf"),
            file("Q4/a-Q4-00001-of-00002.gguf"),
            file("bad-00001-of-00002.gguf"),
            file("mmproj-f16.gguf"),
            file("../other.gguf"),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].total_size, 246);
        assert!(rows[0].files[0].path.contains("00001-of"));
    }
    #[test]
    fn accepts_repo_and_exact_revision_link() {
        assert!(
            matches!(parse_hub_target("Owner/Model"),Ok(HubTarget::Repo{id}) if id=="Owner/Model")
        );
        assert!(
            matches!(parse_hub_target("https://huggingface.co/Owner/Model/blob/rev/sub/test.gguf"),Ok(HubTarget::File{revision,path,..}) if revision=="rev" && path=="sub/test.gguf")
        );
        for bad in [
            "https://example.com/a/b",
            "../user",
            "a/NUL",
            "o/r/resolve/main/../x.gguf",
        ] {
            assert!(parse_hub_target(bad).is_err());
        }
    }
}
