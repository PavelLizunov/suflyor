//! Lossless cold storage, separate from the rolling WAV retention directory.
//! Each channel commits independently. Retrying after interruption compares both
//! copies and only removes the source after a complete, verified round trip.
use anyhow::{bail, ensure, Context, Result};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

const CHANNELS: [&str; 2] = ["mic.wav", "system.wav"];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Compress,
    Restore,
    RemoveAudio,
}
#[derive(Clone, Copy, Default)]
pub struct Size {
    pub raw: u64,
    pub packed: u64,
}

pub(crate) fn has_archive(root: &Path, id: &std::ffi::OsStr) -> bool {
    let dir = root.join("archived-recordings").join(id);
    CHANNELS.iter().any(|name| {
        // If storage is temporarily unreadable, err on the side of keeping the journal.
        dir.join(format!("{name}.gz")).try_exists().unwrap_or(true)
    })
}

pub fn inspect(id: &str) -> Result<Size> {
    sizes(
        &crate::paths::data_root().context("storage unavailable")?,
        id,
    )
}
pub fn change(id: &str, op: Operation) -> Result<()> {
    apply(
        &crate::paths::data_root().context("storage unavailable")?,
        id,
        op,
    )
}

fn normal(path: &Path, dir: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                if dir { m.is_dir() } else { m.is_file() },
                "unexpected recording path"
            );
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn dirs(root: &Path, id: &str) -> Result<[PathBuf; 2]> {
    ensure!(crate::session_admin::is_safe_id(id), "invalid session");
    let paths = [root.join("recordings"), root.join("archived-recordings")];
    for p in &paths {
        normal(p, true)?;
        normal(&p.join(id), true)?;
    }
    Ok(paths.map(|d| d.join(id)))
}
fn sizes(root: &Path, id: &str) -> Result<Size> {
    let [live, cold] = dirs(root, id)?;
    let mut size = Size::default();
    for name in CHANNELS {
        let wav = live.join(name);
        let gz = cold.join(format!("{name}.gz"));
        if normal(&wav, false)? {
            size.raw += wav.metadata()?.len();
        }
        if normal(&gz, false)? {
            size.packed += gz.metadata()?.len();
        }
    }
    Ok(size)
}
fn verify(wav: &Path, gz: &Path) -> Result<()> {
    let mut original = File::open(wav)?;
    let mut decoded = GzDecoder::new(File::open(gz)?);
    let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let n = original.read(&mut a)?;
        if n == 0 {
            ensure!(decoded.read(&mut b)? == 0, "long archive");
            break;
        }
        decoded.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], "recording mismatch");
    }
    Ok(())
}
fn transfer(wav: &Path, gz: &Path, compress: bool) -> Result<()> {
    let (src, dst) = if compress { (wav, gz) } else { (gz, wav) };
    if !normal(src, false)? {
        return Ok(());
    }
    let parent = dst.parent().context("missing recording directory")?;
    if !normal(dst, false)? {
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = File::open(src)?;
        if compress {
            let mut encoder = GzEncoder::new(tmp.as_file_mut(), Compression::fast());
            io::copy(&mut input, &mut encoder)?;
            encoder.finish()?;
            verify(wav, tmp.path())?;
        } else {
            let mut decoded = GzDecoder::new(input).take(u32::MAX as u64 + 1);
            ensure!(
                io::copy(&mut decoded, tmp.as_file_mut())? <= u32::MAX as u64,
                "invalid WAV size"
            );
            verify(tmp.path(), gz)?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dst)?;
    } else {
        verify(wav, gz)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    fs::remove_file(src)?;
    Ok(())
}
fn apply(root: &Path, id: &str, op: Operation) -> Result<()> {
    let [live, cold] = dirs(root, id)?;
    for name in CHANNELS {
        let wav = live.join(name);
        let gz = cold.join(format!("{name}.gz"));
        match op {
            Operation::Compress => transfer(&wav, &gz, true)?,
            Operation::Restore => transfer(&wav, &gz, false)?,
            Operation::RemoveAudio => {
                for file in [&wav, &gz] {
                    if normal(file, false)? {
                        fs::remove_file(file)?;
                    }
                }
            }
        }
    }
    for d in [live, cold] {
        if normal(&d, true)? {
            match fs::remove_dir(&d) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                    ) => {}
                Err(e) => bail!(e),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    #[test]
    fn lossless_retry_and_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("recordings/s");
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join(CHANNELS[0]);
        let data = vec![42u8; 210000];
        fs::write(&wav, &data).unwrap();
        apply(root, "s", Operation::Compress).unwrap();
        assert!(!wav.exists());
        assert!(sizes(root, "s").unwrap().packed < 10000);
        apply(root, "s", Operation::Compress).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(&wav, b"changed").unwrap();
        assert!(apply(root, "s", Operation::Restore).is_err());
        assert_eq!(fs::read(&wav).unwrap(), b"changed");
        fs::remove_file(&wav).unwrap();
        apply(root, "s", Operation::Restore).unwrap();
        assert_eq!(fs::read(&wav).unwrap(), data);
        apply(root, "s", Operation::RemoveAudio).unwrap();
        assert!(!wav.exists());
        assert!(apply(root, "..", Operation::RemoveAudio).is_err());
    }
    #[test]
    fn damaged_copy_never_replaces_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let gz = root.join("archived-recordings/s/system.wav.gz");
        fs::create_dir_all(gz.parent().unwrap()).unwrap();
        fs::write(&gz, b"invalid").unwrap();
        assert!(apply(root, "s", Operation::Restore).is_err());
        assert!(gz.exists());
        assert!(!root.join("recordings/s/system.wav").exists());
    }
}
