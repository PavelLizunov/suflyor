use super::{bail_if_cancelled, curl_resumable, file_len, free_bytes_on_volume, verify_sha256};
use anyhow::{ensure, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const SOURCE: &str = "https://huggingface.co/ai-babai/gigaam-v4-onnx/resolve/b383b237364db47ff2e0682cde51be5396c97b7b/ctc-e2e";
const LABEL: &str = "GigaAM v4";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GigaamV4Precision {
    Int8,
    Int4,
}

#[derive(Clone, Copy)]
struct Artifact {
    source: &'static str,
    filename: &'static str,
    size: u64,
    sha256: &'static str,
}

const FRONTEND: Artifact = Artifact {
    source: "preprocessor.onnx",
    filename: "preprocessor.onnx",
    size: 456_066,
    sha256: "16766f24ee0b35f680854a1798e65dfc011fe818094b3e29c9fc3a86871d3a7b",
};
const VOCAB: Artifact = Artifact {
    source: "tokens.txt",
    filename: "tokens.txt",
    size: 843,
    sha256: "c6a37fab667d53c37e66835c90083808daa116c3993c5e93ce518b5a3896de6e",
};

impl GigaamV4Precision {
    pub fn directory(self, root: &Path) -> PathBuf {
        root.join(match self {
            Self::Int8 => "gigaam-v4-int8",
            Self::Int4 => "gigaam-v4-int4",
        })
    }

    fn model(self) -> Artifact {
        match self {
            Self::Int8 => Artifact {
                source: "model.int8.onnx",
                filename: "v4-ctc-int8.onnx",
                size: 242_080_937,
                sha256: "0f61ec8ca69517cb68e24531c5000053b80ab84cf7071cc294571edfae493462",
            },
            Self::Int4 => Artifact {
                source: "model.int4.onnx",
                filename: "v4-ctc-int4.onnx",
                size: 151_972_923,
                sha256: "35670961667f8cd01a02a07245384225d993e86591688b37d2c2a722c92db220",
            },
        }
    }

    fn artifacts(self) -> [Artifact; 3] {
        [FRONTEND, VOCAB, self.model()]
    }

    pub fn download_bytes(self) -> u64 {
        self.artifacts().iter().map(|asset| asset.size).sum()
    }

    pub fn installed_in(self, dir: &Path) -> bool {
        self.artifacts()
            .iter()
            .all(|asset| file_len(&dir.join(asset.filename)) == asset.size)
    }

    pub fn installed_precision(dir: &Path) -> Option<Self> {
        [Self::Int8, Self::Int4]
            .into_iter()
            .find(|precision| precision.installed_in(dir))
    }

    // Configuration and restored installations can bypass the download UI.
    // Check contents before opening an ONNX graph, without deleting user files.
    pub(crate) fn verify_for_load(self, dir: &Path) -> Result<()> {
        for asset in self.artifacts() {
            ensure!(
                super::sha256_hex_of(&dir.join(asset.filename)).as_deref() == Some(asset.sha256),
                "GigaAM v4 package failed integrity verification"
            );
        }
        Ok(())
    }

    pub(crate) fn model_path(self, dir: &Path) -> PathBuf {
        dir.join(self.model().filename)
    }

    pub fn install(
        self,
        root: &Path,
        cancel: &AtomicBool,
        progress: &dyn Fn(super::Progress),
    ) -> Result<PathBuf> {
        let dir = self.directory(root);
        std::fs::create_dir_all(&dir)?;
        let total = self.download_bytes();
        let remaining = self
            .artifacts()
            .iter()
            .map(|asset| {
                if file_len(&dir.join(asset.filename)) == asset.size {
                    0
                } else {
                    asset
                        .size
                        .saturating_sub(file_len(&asset.partial_path(&dir)))
                }
            })
            .sum::<u64>();
        ensure!(
            free_bytes_on_volume(&dir).is_none_or(|free| free >= remaining),
            "Not enough disk space for GigaAM v4"
        );
        let mut verified = 0;
        let report = |done| {
            progress(super::Progress::Bytes {
                label: LABEL.into(),
                done,
                total,
            });
        };
        for asset in self.artifacts() {
            bail_if_cancelled(cancel)?;
            let path = dir.join(asset.filename);
            if file_len(&path) == asset.size {
                verify_sha256(&path, asset.sha256, LABEL)?;
            } else {
                let partial = asset.partial_path(&dir);
                curl_resumable(
                    &format!("{SOURCE}/{}?download=true", asset.source),
                    &partial,
                    asset.size,
                    LABEL,
                    cancel,
                    &|event| {
                        if let super::Progress::Bytes { done, .. } = event {
                            report(verified + done.min(asset.size));
                        }
                    },
                )?;
                verify_sha256(&partial, asset.sha256, LABEL)?;
                bail_if_cancelled(cancel)?;
                std::fs::rename(partial, path)?;
            }
            verified += asset.size;
            report(verified);
        }
        Ok(dir)
    }
}

impl Artifact {
    fn partial_path(self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.part", self.filename))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn checking_a_corrupt_managed_file_allows_a_clean_retry() {
        let root = tempfile::tempdir().unwrap();
        let precision = GigaamV4Precision::Int4;
        let dir = precision.directory(root.path());
        std::fs::create_dir(&dir).unwrap();
        let frontend = dir.join(FRONTEND.filename);
        std::fs::write(&frontend, vec![0u8; FRONTEND.size as usize]).unwrap();
        let error = precision
            .install(root.path(), &AtomicBool::new(false), &|_| {})
            .unwrap_err();
        assert!(error.to_string().contains("SHA-256"));
        assert!(!frontend.exists());
    }

    #[test]
    fn v4_precisions_have_separate_directories_and_require_all_files() {
        let root = tempfile::tempdir().unwrap();
        let int8 = GigaamV4Precision::Int8;
        let int4 = GigaamV4Precision::Int4;
        let dir = int8.directory(root.path());
        assert_ne!(dir, int4.directory(root.path()));
        assert_ne!(dir, super::super::gigaam_default_dir(root.path()));
        std::fs::create_dir(&dir).unwrap();
        for asset in int8.artifacts() {
            assert_eq!(GigaamV4Precision::installed_precision(&dir), None);
            std::fs::File::create(dir.join(asset.filename))
                .unwrap()
                .set_len(asset.size)
                .unwrap();
        }
        assert_eq!(GigaamV4Precision::installed_precision(&dir), Some(int8));
        assert!(!int4.installed_in(&dir));
        assert!(int8.verify_for_load(&dir).is_err());
        assert!(int8.installed_in(&dir));
        assert!(!super::super::repair_gigaam_vocab(&dir).unwrap());
    }
}
