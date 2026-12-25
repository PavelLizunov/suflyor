use super::{strata_in_folder, valid_custom_gguf_path, FoundStrata, ManagedModel, RunningServer};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const MAX_SCAN_DEPTH: usize = 6;
const MAX_SCAN_DIRS: usize = 2000;

#[derive(Default)]
pub struct DiskModels {
    pub library: PathBuf,
    pub ggufs: Vec<PathBuf>,
    pub configs: Vec<FoundStrata>,
    /// Standalone MLX weight directories (`config.json` + `*.safetensors` + tokenizer).
    pub mlx_dirs: Vec<PathBuf>,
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
    let mut combined = DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    };
    let mut seen_gguf = HashSet::new();
    let mut seen_mlx = HashSet::new();
    for root in well_known_model_directories(library) {
        let part = scan_model_directory(&root, runtime_root);
        for g in part.ggufs {
            if seen_gguf.insert(g.clone()) {
                combined.ggufs.push(g);
            }
        }
        for m in part.mlx_dirs {
            if seen_mlx.insert(m.clone()) {
                combined.mlx_dirs.push(m);
            }
        }
        combined.configs.extend(part.configs);
    }
    combined.ggufs.sort();
    combined.mlx_dirs.sort();
    combined.configs.sort_by(|a, b| a.config.cmp(&b.config));
    combined.configs.dedup_by(|a, b| a.config == b.config);
    combined
}

/// Look inside the selected library without following symlinks, junctions,
/// or the private implementation folders of installed engines.
pub fn scan_model_directory(library: &Path, runtime_root: &Path) -> DiskModels {
    let mut result = DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    };
    let canonical_library = std::fs::canonicalize(library).ok();
    let mut folders: Vec<(PathBuf, usize)> = vec![(library.to_owned(), 0)];
    let mut visited_dirs: usize = 0;
    while let Some((folder, depth)) = folders.pop() {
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
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if kind.is_dir()
                    && entry
                        .metadata()
                        .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
                {
                    continue;
                }
            }
            if kind.is_dir() {
                has_terminal |= matches!(name.as_str(), "serve" | "terminal");
                if depth < MAX_SCAN_DEPTH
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
                let is_safe_file = if kind.is_file() {
                    true
                } else {
                    // Allow regular-file symlinks (such as Hugging Face Hub
                    // `snapshots/<rev>/* -> ../../blobs/<hash>`) only when the
                    // target resolves to a file inside this same root.
                    canonical_library.as_ref().is_some_and(|root| {
                        std::fs::canonicalize(&path)
                            .ok()
                            .is_some_and(|target| target.is_file() && target.starts_with(root))
                    })
                };
                if !is_safe_file {
                    continue;
                }
                if name == "config.json" {
                    has_config_json = true;
                } else if name.ends_with(".safetensors") {
                    has_safetensors = true;
                } else if name == "tokenizer.json" || name == "tokenizer_config.json" {
                    has_tokenizer = true;
                }
                if name.ends_with(".gguf")
                    && ![
                        "mmproj",
                        "projector",
                        "adapter",
                        "drafter",
                        "mtp-",
                        "whisper",
                    ]
                    .iter()
                    .any(|part| name.contains(part))
                    && ![
                        ManagedModel::Legacy4B,
                        ManagedModel::Fallback12B,
                        ManagedModel::Primary26B,
                    ]
                    .iter()
                    .any(|model| path == runtime_root.join("llama.cpp").join(model.file_name()))
                    && complete_shard_set(&path)
                    && valid_custom_gguf_path(&path.to_string_lossy()).is_some()
                {
                    result.ggufs.push(path);
                }
            }
        }
        if has_terminal {
            result.configs.extend(strata_in_folder(&folder));
        }
        if has_config_json && has_safetensors && has_tokenizer {
            result.mlx_dirs.push(folder);
        }
    }
    result.ggufs.sort();
    result.mlx_dirs.sort();
    result.configs.sort_by(|a, b| a.config.cmp(&b.config));
    result.configs.dedup_by(|a, b| a.config == b.config);
    result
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

/// Detect whether a disk weight file/folder likely matches a model already
/// advertised by a running local server, so UI can warn against loading a
/// duplicate copy into VRAM/RAM.
#[must_use]
pub fn possible_running_conflict<'a>(
    path: &Path,
    servers: &'a [RunningServer],
) -> Option<&'a RunningServer> {
    let stem = path.file_stem()?.to_str()?;
    let disk_tokens: HashSet<String> = normalized_model_tokens(stem).into_iter().collect();
    if disk_tokens.len() < 2 {
        return None;
    }
    for server in servers {
        for model_id in &server.models {
            let server_tokens: HashSet<String> =
                normalized_model_tokens(model_id).into_iter().collect();
            let overlap = disk_tokens.intersection(&server_tokens).count();
            // Require at least two meaningful tokens (e.g. family + size like "qwen3" + "8b")
            // covering at least half of the smaller token set.
            let min_side = disk_tokens.len().min(server_tokens.len());
            if overlap >= 2 && overlap * 2 >= min_side {
                return Some(server);
            }
        }
    }
    None
}

fn complete_shard_set(path: &Path) -> bool {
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
            valid_custom_gguf_path(
                &path
                    .with_file_name(format!("{base}-{i:05}-of-{count:05}.gguf"))
                    .to_string_lossy(),
            )
            .is_some()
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
    fn discovers_complete_mlx_weight_directories() {
        let root = tempfile::tempdir().unwrap();
        let mlx = root.path().join("gemma-4-26b-mlx");
        std::fs::create_dir(&mlx).unwrap();
        std::fs::write(mlx.join("config.json"), b"{}").unwrap();
        std::fs::write(mlx.join("model.safetensors"), b"ST").unwrap();
        std::fs::write(mlx.join("tokenizer.json"), b"{}").unwrap();

        let incomplete = root.path().join("incomplete-mlx");
        std::fs::create_dir(&incomplete).unwrap();
        std::fs::write(incomplete.join("config.json"), b"{}").unwrap();

        let disk = scan_model_directory(root.path(), root.path());
        assert_eq!(disk.mlx_dirs, vec![mlx]);
    }

    #[test]
    fn detects_possible_duplicate_load_conflict_with_running_server() {
        let servers = vec![RunningServer {
            name: "Ollama".into(),
            port: 11434,
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen3:8b".into()],
            strata_ready: false,
            process_name: Some("ollama".into()),
        }];
        let matching = Path::new("/models/Qwen3-8B-Instruct-Q4_K_M.gguf");
        let unrelated = Path::new("/models/mistral-small-24b.gguf");
        assert_eq!(
            possible_running_conflict(matching, &servers).map(|s| s.port),
            Some(11434)
        );
        assert!(possible_running_conflict(unrelated, &servers).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn discovers_in_root_hf_snapshot_symlinks_but_rejects_external_symlinks() {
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

        let disk = scan_model_directory(root.path(), root.path());
        assert_eq!(disk.ggufs, vec![in_root_link]);
    }
}
