use super::{strata_in_folder, valid_custom_gguf_path, FoundStrata, ManagedModel, RunningServer};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_SCAN_DEPTH: usize = 6;
const MAX_SCAN_DIRS: usize = 2000;

#[derive(Default)]
pub struct DiskModels {
    pub library: PathBuf,
    pub ggufs: Vec<PathBuf>,
    pub configs: Vec<FoundStrata>,
    /// Standalone MLX weight directories (`config.json` + complete `*.safetensors` + tokenizer).
    pub mlx_dirs: Vec<PathBuf>,
}

// The model disk is shared by chat, speech, diarization and question detection.
// Limit directory exclusions to the library's own component folders.
fn component_directory(name: &str) -> bool {
    matches!(
        name,
        "tts" | "diar" | "semantic-t-decision" | "stt" | "whisper.cpp" | "gigaam-v3"
    )
}

/// Also used for Hub results and for copies outside the managed folders.
pub(super) fn auxiliary_gguf(lower: &str) -> bool {
    let name = lower.rsplit('/').next().unwrap_or(lower);
    matches!(name, "nini-work.gguf" | "zac-keep2.gguf")
        || name.starts_with("t-decision-")
        || name.starts_with("nemotron-3-diarization.")
        || [
            "mmproj",
            "projector",
            "adapter",
            "drafter",
            "mtp-",
            "whisper",
        ]
        .iter()
        .any(|part| lower.contains(part))
}

fn is_component(path: &Path, root: &Path) -> bool {
    path.strip_prefix(root)
        .ok()
        .and_then(|relative| relative.iter().next())
        .is_some_and(|name| component_directory(&name.to_string_lossy().to_ascii_lowercase()))
        || path
            .file_name()
            .is_some_and(|name| auxiliary_gguf(&name.to_string_lossy().to_ascii_lowercase()))
}

impl DiskModels {
    /// An explicitly selected file may be outside the scanned roots. Never
    /// reinsert a component or a second alias of an already discovered file.
    pub fn include_custom_gguf(&mut self, value: &str) {
        let Some(path) = valid_custom_gguf_path(value) else {
            return;
        };
        let Ok(target) = path.canonicalize() else {
            return;
        };
        let root = self
            .library
            .canonicalize()
            .unwrap_or_else(|_| self.library.clone());
        if is_component(&path, &self.library) || is_component(&target, &root) {
            return;
        }
        if let Some(existing) = self
            .ggufs
            .iter_mut()
            .find(|p| **p == path || p.canonicalize().is_ok_and(|canonical| canonical == target))
        {
            // Preserve the exact spelling used by the active selection.
            *existing = path;
        } else {
            self.ggufs.push(path);
        }
    }
}

/// Standard user-owned local model roots checked alongside the configured
/// Suflyor library: LM Studio caches and Hugging Face Hub snapshots.
#[must_use]
pub fn well_known_model_directories(library: &Path) -> Vec<PathBuf> {
    let mut dirs_out = vec![library.to_path_buf()];
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".lmstudio/models",
            ".cache/lm-studio/models",
            ".cache/huggingface/hub",
        ] {
            let candidate = home.join(rel);
            if candidate.is_dir() && !dirs_out.contains(&candidate) {
                dirs_out.push(candidate);
            }
        }
    }
    dirs_out
}

/// Scan the configured library plus well-known local caches (LM Studio,
/// Hugging Face Hub) for GGUF files, Strata folders, and MLX weight sets.
#[must_use]
pub fn scan_local_model_directories(library: &Path, runtime_root: &Path) -> DiskModels {
    scan_local_model_directories_cancellable(library, runtime_root, None).unwrap_or_else(|| {
        DiskModels {
            library: library.to_path_buf(),
            ..DiskModels::default()
        }
    })
}

/// Cancellable variant of [`scan_local_model_directories`]. Returns `None` if
/// `cancel` became true before completion so callers never publish partial disk
/// scan results over previous good ones.
#[must_use]
pub fn scan_local_model_directories_cancellable(
    library: &Path,
    runtime_root: &Path,
    cancel: Option<&AtomicBool>,
) -> Option<DiskModels> {
    let mut combined = DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    };
    let mut seen_gguf = HashSet::new();
    let mut seen_mlx = HashSet::new();
    for root in well_known_model_directories(library) {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        let part = scan_model_directory_cancellable(&root, runtime_root, cancel)?;
        for g in part.ggufs {
            if seen_gguf.insert(g.canonicalize().unwrap_or_else(|_| g.clone())) {
                combined.ggufs.push(g);
            }
        }
        for m in part.mlx_dirs {
            if seen_mlx.insert(m.canonicalize().unwrap_or_else(|_| m.clone())) {
                combined.mlx_dirs.push(m);
            }
        }
        combined.configs.extend(part.configs);
    }
    combined.ggufs.sort();
    combined.mlx_dirs.sort();
    combined.configs.sort_by(|a, b| a.config.cmp(&b.config));
    combined.configs.dedup_by(|a, b| a.config == b.config);
    Some(combined)
}

fn path_contained_in_root(path: &Path, canonical_root: Option<&Path>) -> bool {
    let Some(root) = canonical_root else {
        return false;
    };
    std::fs::canonicalize(path)
        .ok()
        .is_some_and(|target| target.is_file() && target.starts_with(root))
}

#[cfg(windows)]
fn is_windows_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}

#[cfg(not(windows))]
fn is_windows_reparse_point(_path: &Path) -> bool {
    false
}

/// Verify that `path` is a safe file contained inside `canonical_root` (no
/// symlink or Windows file reparse-point escape outside the scanned root)
/// BEFORE opening it for content validation.
fn is_safe_contained_file(path: &Path, canonical_root: Option<&Path>) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let is_symlink_or_reparse = meta.file_type().is_symlink() || is_windows_reparse_point(path);
    if is_symlink_or_reparse {
        path_contained_in_root(path, canonical_root)
    } else if meta.file_type().is_file() {
        // Also confirm canonical path stays within root (guards parent links).
        canonical_root.is_none_or(|root| {
            std::fs::canonicalize(path)
                .ok()
                .is_some_and(|target| target.is_file() && target.starts_with(root))
        })
    } else {
        false
    }
}

/// Look inside the selected library without following symlinks, junctions,
/// or the private implementation folders of installed engines.
pub fn scan_model_directory(library: &Path, runtime_root: &Path) -> DiskModels {
    scan_model_directory_cancellable(library, runtime_root, None).unwrap_or_else(|| DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    })
}

fn scan_model_directory_cancellable(
    library: &Path,
    runtime_root: &Path,
    cancel: Option<&AtomicBool>,
) -> Option<DiskModels> {
    let mut result = DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    };
    let canonical_library = std::fs::canonicalize(library).ok();
    let mut folders: Vec<(PathBuf, usize)> = vec![(library.to_owned(), 0)];
    let mut visited_dirs: usize = 0;
    while let Some((folder, depth)) = folders.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        if depth > MAX_SCAN_DEPTH || visited_dirs >= MAX_SCAN_DIRS {
            continue;
        }
        visited_dirs += 1;
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut has_terminal = false;
        let mut has_config_json = false;
        let mut has_safetensors = false;
        let mut has_tokenizer = false;
        let mut safetensors_index: Option<PathBuf> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && is_windows_reparse_point(&path) {
                continue;
            }
            if kind.is_dir() {
                has_terminal |= matches!(name.as_str(), "serve" | "terminal");
                if depth < MAX_SCAN_DEPTH
                    && !(depth == 0 && component_directory(&name))
                    && !name.starts_with('.')
                    && !matches!(
                        name.as_str(),
                        "strata-data"
                            | "node_modules"
                            | "site-packages"
                            | "python"
                            | "components"
                            | "blobs"
                            | "refs"
                            | ".locks"
                    )
                {
                    folders.push((path, depth + 1));
                }
            } else if kind.is_file() || kind.is_symlink() {
                if !is_safe_contained_file(&path, canonical_library.as_deref()) {
                    continue;
                }
                if name == "config.json" {
                    has_config_json = true;
                } else if name == "model.safetensors.index.json" {
                    safetensors_index = Some(path.clone());
                } else if name.ends_with(".safetensors") {
                    has_safetensors = true;
                } else if name == "tokenizer.json" || name == "tokenizer_config.json" {
                    has_tokenizer = true;
                }
                if name.ends_with(".gguf")
                    && !auxiliary_gguf(&name)
                    && !path
                        .canonicalize()
                        .ok()
                        .zip(canonical_library.as_ref())
                        .is_some_and(|(target, root)| is_component(&target, root))
                    && ![
                        ManagedModel::Legacy4B,
                        ManagedModel::Fallback12B,
                        ManagedModel::Primary26B,
                    ]
                    .iter()
                    .any(|model| path == runtime_root.join("llama.cpp").join(model.file_name()))
                    && complete_shard_set(&path, canonical_library.as_deref())
                    && valid_custom_gguf_path(&path.to_string_lossy()).is_some()
                {
                    result.ggufs.push(path);
                }
            }
        }
        if has_terminal {
            for cfg in strata_in_folder(&folder) {
                if is_safe_contained_file(&cfg.config, canonical_library.as_deref()) {
                    result.configs.push(cfg);
                }
            }
        }
        if has_config_json
            && has_safetensors
            && has_tokenizer
            && mlx_weight_set_complete(
                &folder,
                safetensors_index.as_deref(),
                canonical_library.as_deref(),
            )
        {
            result.mlx_dirs.push(folder);
        }
    }
    result.ggufs.sort();
    result.mlx_dirs.sort();
    result.configs.sort_by(|a, b| a.config.cmp(&b.config));
    result.configs.dedup_by(|a, b| a.config == b.config);
    Some(result)
}

/// Parse a Hugging Face safetensors shard filename such as
/// `model-00001-of-00004.safetensors` into `(prefix, shard_index, shard_total)`.
fn parse_safetensors_shard(name: &str) -> Option<(&str, usize, usize)> {
    let stem = name.strip_suffix(".safetensors")?;
    let (before_of, total_str) = stem.rsplit_once("-of-")?;
    let (prefix, index_str) = before_of.rsplit_once('-')?;
    if prefix.is_empty()
        || index_str.len() < 4
        || total_str.len() < 4
        || !index_str.chars().all(|c| c.is_ascii_digit())
        || !total_str.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let index: usize = index_str.parse().ok()?;
    let total: usize = total_str.parse().ok()?;
    if total == 0 || index == 0 || index > total {
        return None;
    }
    Some((prefix, index, total))
}

/// If a sharded MLX folder has `model.safetensors.index.json`, verify that all
/// referenced shard files exist safely inside the scanned root. Even without an
/// index file, detect `*-NNNNN-of-MMMMM.safetensors` sharded weights and verify
/// that every shard `1..=MMMMM` is present and safely contained.
fn mlx_weight_set_complete(
    folder: &Path,
    index_path: Option<&Path>,
    canonical_root: Option<&Path>,
) -> bool {
    if let Some(index_path) = index_path {
        let Ok(text) = std::fs::read_to_string(index_path) else {
            return false;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
            return false;
        };
        let Some(weight_map) = json.get("weight_map").and_then(|v| v.as_object()) else {
            return false;
        };
        let mut shards: HashSet<&str> = HashSet::new();
        for v in weight_map.values() {
            if let Some(file) = v.as_str() {
                // Reject path traversal in weight_map filenames.
                if file.contains('/') || file.contains('\\') || file.contains("..") {
                    return false;
                }
                shards.insert(file);
            }
        }
        return !shards.is_empty()
            && shards
                .into_iter()
                .all(|shard| is_safe_contained_file(&folder.join(shard), canonical_root));
    }

    // No index file: inspect `.safetensors` entries directly. If any follow the
    // multi-shard naming scheme `*-NNNNN-of-MMMMM.safetensors`, require every
    // shard `1..=MMMMM` to be present and safely contained (never accept a
    // partial sharded download just because the index file was omitted).
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    let mut single_file_present = false;
    let mut shard_groups: std::collections::HashMap<(String, usize), HashSet<usize>> =
        std::collections::HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".safetensors") {
            continue;
        }
        if !is_safe_contained_file(&path, canonical_root) {
            return false;
        }
        if let Some((prefix, index, total)) = parse_safetensors_shard(&lower) {
            shard_groups
                .entry((prefix.to_string(), total))
                .or_default()
                .insert(index);
        } else {
            single_file_present = true;
        }
    }
    if !shard_groups.is_empty() {
        return shard_groups.iter().all(|((_, total), indices)| {
            indices.len() == *total && (1..=*total).all(|i| indices.contains(&i))
        });
    }
    single_file_present
}

/// Extract a human-readable model name for an MLX weight directory, turning
/// Hugging Face cache paths `.../models--org--repo/snapshots/<hash>` into
/// `org/repo` instead of showing the raw commit hash.
#[must_use]
pub fn mlx_dir_display_name(dir: &Path) -> String {
    if let Some(snapshots) = dir.parent() {
        if snapshots
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("snapshots"))
        {
            if let Some(repo_dir) = snapshots
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("models--"))
            {
                let formatted = repo_dir.replacen("--", "/", 1);
                if !formatted.is_empty() {
                    return formatted;
                }
            }
        }
    }
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_size_token(tok: &str) -> bool {
    let Some(num) = tok.strip_suffix('b') else {
        return false;
    };
    let digits = num
        .strip_prefix('e')
        .or_else(|| num.strip_prefix('a'))
        .unwrap_or(num);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn normalized_model_tokens(raw: &str) -> Vec<String> {
    let lower = raw
        .trim_end_matches(".gguf")
        .trim_end_matches(".bin")
        .to_ascii_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| {
            !tok.is_empty()
                && !matches!(
                    *tok,
                    "gguf"
                        | "mlx"
                        | "instruct"
                        | "chat"
                        | "it"
                        | "latest"
                        | "bf16"
                        | "fp16"
                        | "f16"
                        | "q4"
                        | "q5"
                        | "q6"
                        | "q8"
                        | "k"
                        | "m"
                        | "s"
                        | "xl"
                        | "iq4"
                        | "iq3"
                        | "iq2"
                        | "xs"
                        | "ud"
                        | "4bit"
                        | "8bit"
                        | "0"
                        | "00001"
                )
        })
        .map(str::to_owned)
        .collect()
}

struct TokenizedModel {
    tokens: HashSet<String>,
    sizes: HashSet<String>,
}

impl TokenizedModel {
    fn from_name(raw: &str) -> Self {
        let tokens: HashSet<String> = normalized_model_tokens(raw).into_iter().collect();
        let sizes: HashSet<String> = tokens
            .iter()
            .filter(|t| is_size_token(t))
            .cloned()
            .collect();
        Self { tokens, sizes }
    }

    fn matches(&self, other: &Self) -> bool {
        if self.tokens.len() < 2 || other.tokens.len() < 2 {
            return false;
        }
        // When both sides specify parameter-size tokens (e.g. `8b` vs `35b`),
        // require at least one matching size so `Qwen3.5-8B` and `Qwen3.5-35B`
        // do not falsely collide on shared family/version tokens.
        if !self.sizes.is_empty() && !other.sizes.is_empty() && self.sizes.is_disjoint(&other.sizes)
        {
            return false;
        }
        let overlap = self.tokens.intersection(&other.tokens).count();
        let min_side = self.tokens.len().min(other.tokens.len());
        overlap >= 2 && overlap * 2 >= min_side
    }
}

/// Pre-tokenized index of currently running (loaded) models built once per
/// inventory refresh/render so GGUF conflict checking does not re-tokenize
/// every running server for every disk file.
pub struct RunningModelIndex<'a> {
    entries: Vec<(&'a RunningServer, TokenizedModel)>,
}

impl<'a> RunningModelIndex<'a> {
    #[must_use]
    pub fn new(servers: &'a [RunningServer]) -> Self {
        let mut entries = Vec::new();
        for server in servers {
            // If the server explicitly reported its resident models (Ollama `/api/ps`),
            // check only those so idle installed tags do not trigger false duplicate warnings.
            let active_models: &[String] = match server.loaded_models.as_deref() {
                Some(loaded) => loaded,
                None => &server.models,
            };
            for model_id in active_models {
                let parsed = TokenizedModel::from_name(model_id);
                if parsed.tokens.len() >= 2 {
                    entries.push((server, parsed));
                }
            }
        }
        Self { entries }
    }

    #[must_use]
    pub fn find_conflict(&self, path: &Path) -> Option<&'a RunningServer> {
        let stem = path.file_stem()?.to_str()?;
        let disk = TokenizedModel::from_name(stem);
        if disk.tokens.len() < 2 {
            return None;
        }
        self.entries
            .iter()
            .find_map(|(server, running)| disk.matches(running).then_some(*server))
    }
}

/// Detect whether a disk weight file/folder likely matches a model already
/// loaded on a running local server, so UI can warn against loading a
/// duplicate copy into VRAM/RAM.
#[must_use]
pub fn possible_running_conflict<'a>(
    path: &Path,
    servers: &'a [RunningServer],
) -> Option<&'a RunningServer> {
    RunningModelIndex::new(servers).find_conflict(path)
}

fn complete_shard_set(path: &Path, canonical_root: Option<&Path>) -> bool {
    let Some((name, count)) = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit_once("-of-"))
    else {
        return true;
    };
    let Some((base, index)) = name.rsplit_once('-') else {
        return true;
    };
    if count.len() != 5 || index.len() != 5 || !index.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let Ok(count) = count.parse::<u32>() else {
        return true;
    };
    index == "00001"
        && count > 0
        && (1..=count).all(|i| {
            let shard = path.with_file_name(format!("{base}-{i:05}-of-{count:05}.gguf"));
            is_safe_contained_file(&shard, canonical_root)
                && valid_custom_gguf_path(&shard.to_string_lossy()).is_some()
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn discovers_new_files_and_complete_shards_but_not_projectors_or_removed_models() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("chat");
        std::fs::create_dir(&nested).unwrap();
        for name in ["test.gguf", "mmproj-test.gguf", "large-00001-of-00002.gguf"] {
            std::fs::write(nested.join(name), b"GGUF").unwrap();
        }
        let scan = || scan_model_directory(root.path(), root.path()).ggufs;
        assert_eq!(scan(), vec![nested.join("test.gguf")]);
        std::fs::remove_file(nested.join("test.gguf")).unwrap();
        std::fs::write(nested.join("large-00002-of-00002.gguf"), b"GGUF").unwrap();
        assert_eq!(scan(), vec![nested.join("large-00001-of-00002.gguf")]);
    }

    #[test]
    fn shared_storage_lists_chat_weights_but_not_speech_or_question_detection() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let assets = [
            "tts/zonos3-mini-nini-work/nini-work.gguf",
            "TTS/new-voice.gguf",
            "diar/nemotron-v3/Nemotron-3-Diarization.q8_0.gguf",
            "semantic-t-decision/T-Decision-1-0.8B-Q4_K_M-systemone.gguf",
            "stt/new-engine/model.gguf",
            "copies/NINI-WORK.gguf",
            "copies/zac-keep2.gguf",
            "copies/Nemotron-3-Diarization.q8_0.gguf",
            "copies/T-Decision-1-2B-Q6_K.gguf",
            "copies/mmproj-Gemma.gguf",
        ];
        let chat = ["chat/Nemotron-3-Nano.gguf", "chat/Qwen-Vision.gguf"];
        for path in assets.iter().chain(&chat) {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"GGUF").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join(assets[0]), root.join("alias.gguf")).unwrap();
        let mut disk = scan_model_directory(root, root);
        for path in assets.iter().chain(&chat) {
            disk.include_custom_gguf(&root.join(path).to_string_lossy());
        }
        disk.ggufs.sort();
        assert_eq!(disk.ggufs, chat.map(|name| root.join(name)));
    }

    #[test]
    fn discovers_complete_mlx_weight_directories_and_rejects_missing_indexed_shards() {
        let root = tempfile::tempdir().unwrap();
        let mlx = root.path().join("gemma-4-26b-mlx");
        std::fs::create_dir(&mlx).unwrap();
        std::fs::write(mlx.join("config.json"), b"{}").unwrap();
        std::fs::write(mlx.join("model.safetensors"), b"ST").unwrap();
        std::fs::write(mlx.join("tokenizer.json"), b"{}").unwrap();

        let partial_sharded = root.path().join("partial-sharded-mlx");
        std::fs::create_dir(&partial_sharded).unwrap();
        std::fs::write(partial_sharded.join("config.json"), b"{}").unwrap();
        std::fs::write(partial_sharded.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(
            partial_sharded.join("model-00001-of-00002.safetensors"),
            b"ST",
        )
        .unwrap();
        std::fs::write(
            partial_sharded.join("model.safetensors.index.json"),
            br#"{"weight_map":{"a":"model-00001-of-00002.safetensors","b":"model-00002-of-00002.safetensors"}}"#,
        )
        .unwrap();

        let incomplete = root.path().join("incomplete-mlx");
        std::fs::create_dir(&incomplete).unwrap();
        std::fs::write(incomplete.join("config.json"), b"{}").unwrap();

        let disk = scan_model_directory(root.path(), root.path());
        assert_eq!(disk.mlx_dirs, vec![mlx]);
    }

    #[test]
    fn mlx_display_name_extracts_hf_repo_instead_of_revision_hash() {
        let hf_snap = Path::new("/home/u/.cache/huggingface/hub/models--mlx-community--Qwen3-8B-4bit/snapshots/0123456789abcdef");
        assert_eq!(mlx_dir_display_name(hf_snap), "mlx-community/Qwen3-8B-4bit");
        let plain = Path::new("/models/gemma-4-26b-mlx");
        assert_eq!(mlx_dir_display_name(plain), "gemma-4-26b-mlx");
    }

    #[test]
    fn detects_possible_duplicate_load_conflict_and_avoids_size_mismatch_or_unloaded_ollama() {
        let servers = vec![RunningServer {
            name: "Ollama".into(),
            port: 11434,
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen3.5:8b".into(), "llama3:70b".into()],
            loaded_models: Some(vec!["qwen3.5:8b".into()]),
            strata_ready: false,
            process_name: Some("ollama".into()),
        }];
        let matching = Path::new("/models/Qwen3.5-8B-Instruct-Q4_K_M.gguf");
        let wrong_size = Path::new("/models/Qwen3.5-35B-Instruct-Q4_K_M.gguf");
        let unloaded_ollama = Path::new("/models/Llama3-70B-Instruct-Q4_K_M.gguf");
        let unrelated = Path::new("/models/mistral-small-24b.gguf");
        assert_eq!(
            possible_running_conflict(matching, &servers).map(|s| s.port),
            Some(11434)
        );
        assert!(
            possible_running_conflict(wrong_size, &servers).is_none(),
            "Qwen3.5-8B and Qwen3.5-35B must NOT collide on shared family tokens"
        );
        assert!(
            possible_running_conflict(unloaded_ollama, &servers).is_none(),
            "unloaded Ollama tag must not warn about duplicate memory load"
        );
        assert!(possible_running_conflict(unrelated, &servers).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_external_symlink_in_first_or_second_gguf_shard() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let blobs = root.path().join("models--org--demo").join("blobs");
        let snap = root
            .path()
            .join("models--org--demo")
            .join("snapshots")
            .join("rev1");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::create_dir_all(&snap).unwrap();
        let blob = blobs.join("abc123");
        std::fs::write(&blob, b"GGUF").unwrap();
        let in_root_link = snap.join("demo-q4.gguf");
        symlink(&blob, &in_root_link).unwrap();

        let outside_file = outside.path().join("secret.gguf");
        std::fs::write(&outside_file, b"GGUF").unwrap();
        let escape_link = snap.join("escape.gguf");
        symlink(&outside_file, &escape_link).unwrap();

        // Shard 1 inside library + shard 2 symlinking outside library -> MUST reject!
        std::fs::write(snap.join("split-00001-of-00002.gguf"), b"GGUF").unwrap();
        symlink(&outside_file, snap.join("split-00002-of-00002.gguf")).unwrap();

        let disk = scan_model_directory(root.path(), root.path());
        assert_eq!(disk.ggufs, vec![in_root_link]);
    }

    #[test]
    fn rejects_partial_sharded_mlx_without_index_file() {
        let root = tempfile::tempdir().unwrap();
        let partial = root.path().join("mlx-partial");
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("config.json"), b"{}").unwrap();
        std::fs::write(partial.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(partial.join("model-00001-of-00004.safetensors"), b"w1").unwrap();

        let complete_sharded = root.path().join("mlx-complete-sharded");
        std::fs::create_dir_all(&complete_sharded).unwrap();
        std::fs::write(complete_sharded.join("config.json"), b"{}").unwrap();
        std::fs::write(complete_sharded.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(
            complete_sharded.join("model-00001-of-00002.safetensors"),
            b"w1",
        )
        .unwrap();
        std::fs::write(
            complete_sharded.join("model-00002-of-00002.safetensors"),
            b"w2",
        )
        .unwrap();

        let single = root.path().join("mlx-single");
        std::fs::create_dir_all(&single).unwrap();
        std::fs::write(single.join("config.json"), b"{}").unwrap();
        std::fs::write(single.join("tokenizer.json"), b"{}").unwrap();
        std::fs::write(single.join("model.safetensors"), b"w").unwrap();

        let disk = scan_model_directory(root.path(), root.path());
        assert!(
            !disk.mlx_dirs.contains(&partial),
            "partial sharded MLX folder without index file must be rejected"
        );
        assert!(disk.mlx_dirs.contains(&complete_sharded));
        assert!(disk.mlx_dirs.contains(&single));
    }
}
