use super::{strata_in_folder, valid_custom_gguf_path, FoundStrata, ManagedModel};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct DiskModels {
    pub library: PathBuf,
    pub ggufs: Vec<PathBuf>,
    pub configs: Vec<FoundStrata>,
}

/// Look inside the selected library without following symlinks, junctions,
/// or the private implementation folders of installed engines.
pub fn scan_model_directory(library: &Path, runtime_root: &Path) -> DiskModels {
    let mut result = DiskModels {
        library: library.to_path_buf(),
        ..DiskModels::default()
    };
    let mut folders = vec![library.to_owned()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut has_terminal = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if entry
                    .metadata()
                    .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
                {
                    continue;
                }
            }
            if kind.is_dir() {
                has_terminal |= matches!(name.as_str(), "serve" | "terminal");
                if !name.starts_with('.')
                    && !matches!(
                        name.as_str(),
                        "strata-data" | "node_modules" | "site-packages" | "python" | "components"
                    )
                {
                    folders.push(path);
                }
            } else if kind.is_file()
                && name.ends_with(".gguf")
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
        if has_terminal {
            result.configs.extend(strata_in_folder(&folder));
        }
    }
    result.ggufs.sort();
    result.configs.sort_by(|a, b| a.config.cmp(&b.config));
    result.configs.dedup_by(|a, b| a.config == b.config);
    result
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
}
