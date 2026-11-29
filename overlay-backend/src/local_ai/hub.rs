//! Public GGUF discovery and revision-pinned downloads for the user's model library.
use super::{
    bail_if_cancelled, curl_resumable, default_root, ensure_disk_space, file_len, verify_sha256,
    Progress,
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
    std::fs::create_dir_all(&staging)?;
    let names: Vec<_> = variant
        .files
        .iter()
        .map(|f| Path::new(&f.path).file_name().context("missing file name"))
        .collect::<Result<_>>()?;
    let cached: Vec<_> = names.iter().map(|n| dest.join(n)).collect();
    if dest.is_dir() {
        for (file, path) in variant.files.iter().zip(&cached) {
            bail_if_cancelled(cancel)?;
            verify_sha256(path, &file.sha256, "GGUF")?;
        }
        return Ok(cached);
    }
    let need = variant
        .files
        .iter()
        .zip(&names)
        .map(|(f, n)| f.size.saturating_sub(file_len(&staging.join(n))))
        .sum();
    ensure_disk_space(&staging, need, on)?;
    for (file, n) in variant.files.iter().zip(names) {
        let tmp = staging.join(n);
        let url = Url::parse(&format!(
            "{HUB}/{}/resolve/{}/{}",
            listing.id, listing.revision, file.path
        ))?;
        curl_resumable(url.as_str(), &tmp, file.size, "GGUF", cancel, on)?;
        ensure!(file_len(&tmp) == file.size, "incomplete GGUF");
        if let Err(err) = verify_sha256(&tmp, &file.sha256, "GGUF") {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        ensure!(
            super::valid_custom_gguf_path(&tmp.to_string_lossy()).is_some(),
            "invalid GGUF header"
        );
    }
    bail_if_cancelled(cancel)?;
    std::fs::rename(staging, dest)?;
    Ok(cached)
}

#[cfg(test)]
mod tests {
    use super::*;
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
