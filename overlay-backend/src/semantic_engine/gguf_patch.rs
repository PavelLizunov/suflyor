use super::models::{ModelTier, LARGE_MODEL, SMALL_MODEL};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const TEMPLATE: &str = include_str!("systemone.jinja");
const ALIGNMENT: u64 = 32;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Verification {
    pub model_tier: Option<ModelTier>,
    file_name: String,
    byte_size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    pub patched_sha256: String,
}

fn model_stamp(metadata: &fs::Metadata) -> Result<(u64, Duration)> {
    ensure!(metadata.is_file(), "semantic model must be a regular file");
    Ok((
        metadata.len(),
        metadata.modified()?.duration_since(UNIX_EPOCH)?,
    ))
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(crate) fn sidecar_path(model: &Path) -> PathBuf {
    model.with_extension("verified.json")
}

impl Verification {
    fn for_file(
        path: &Path,
        model_tier: Option<ModelTier>,
        stamp: (u64, Duration),
        patched_sha256: String,
    ) -> Result<Self> {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid model filename")?;
        Ok(Self {
            model_tier,
            file_name: file_name.into(),
            byte_size: stamp.0,
            mtime_secs: stamp.1.as_secs(),
            mtime_nanos: stamp.1.subsec_nanos(),
            patched_sha256,
        })
    }

    pub(crate) fn load(model: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        File::open(sidecar_path(model))
            .ok()?
            .take(4096)
            .read_to_end(&mut bytes)
            .ok()?;
        let verified: Self = serde_json::from_slice(&bytes).ok()?;
        valid_sha256(&verified.patched_sha256).then_some(verified)
    }

    pub(crate) fn matches_file(&self, model: &Path) -> bool {
        model.file_name().and_then(|name| name.to_str()) == Some(&self.file_name)
            && fs::metadata(model)
                .ok()
                .and_then(|meta| model_stamp(&meta).ok())
                == Some((
                    self.byte_size,
                    Duration::new(self.mtime_secs, self.mtime_nanos),
                ))
    }

    fn write(&self, model: &Path) -> Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(parent_dir(model))?;
        serde_json::to_writer(temporary.as_file_mut(), self)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(sidecar_path(model))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn require_new_output(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => bail!("semantic patch output already exists"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn verify_patched_model(model: &Path, expected: &str) -> Result<()> {
    ensure!(valid_sha256(expected), "invalid expected patched SHA-256");
    let verification = Verification::load(model);
    if verification.as_ref().is_some_and(|record| {
        record.patched_sha256.eq_ignore_ascii_case(expected) && record.matches_file(model)
    }) {
        return Ok(());
    }
    let stamp = model_stamp(&fs::metadata(model)?)?;
    let digest =
        crate::local_ai::sha256_hex_of(model).context("read semantic model for verification")?;
    ensure!(
        digest.eq_ignore_ascii_case(expected),
        "semantic model checksum mismatch"
    );
    ensure!(
        stamp == model_stamp(&fs::metadata(model)?)?,
        "semantic model changed during verification"
    );
    let tier = [SMALL_MODEL, LARGE_MODEL]
        .iter()
        .find_map(|spec| {
            (model.file_name().and_then(|name| name.to_str()) == Some(spec.patched_file))
                .then_some(spec.tier)
        })
        .or_else(|| {
            verification
                .filter(|record| record.patched_sha256 == digest)
                .and_then(|record| record.model_tier)
        });
    Verification::for_file(model, tier, stamp, digest)?.write(model)
}

fn read_u32(source: &mut impl Read) -> Result<u32> {
    let mut bytes = [0; 4];
    source.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(source: &mut impl Read) -> Result<u64> {
    let mut bytes = [0; 8];
    source.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn skip_string(source: &mut BufReader<impl Read + Seek>) -> Result<()> {
    let length = read_u64(source)?;
    // Tokenizer arrays contain thousands of short strings. Keep the rest of
    // the input buffer instead of discarding and refilling it for every token.
    source.seek_relative(i64::try_from(length)?)?;
    Ok(())
}

fn skip_values(source: &mut BufReader<impl Read + Seek>, kind: u32, count: u64) -> Result<()> {
    let width = match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        8 => {
            for _ in 0..count {
                skip_string(source)?;
            }
            return Ok(());
        }
        9 if count == 1 => {
            let element = read_u32(source)?;
            let count = read_u64(source)?;
            ensure!(element != 9, "nested GGUF array");
            return skip_values(source, element, count);
        }
        _ => bail!("unsupported GGUF metadata type"),
    };
    let bytes = count
        .checked_mul(width)
        .context("GGUF metadata length overflow")?;
    source.seek_relative(i64::try_from(bytes)?)?;
    Ok(())
}

fn write_string(dest: &mut impl Write, text: &str) -> Result<()> {
    dest.write_all(&(text.len() as u64).to_le_bytes())?;
    dest.write_all(text.as_bytes())?;
    Ok(())
}

struct DigestWriter<Writer> {
    inner: Writer,
    digest: Sha256,
}

impl<Writer: Write> Write for DigestWriter<Writer> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(bytes)?;
        self.digest.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Verify the source and add the native SystemOne metadata without changing tensor bytes.
pub fn patch_systemone_metadata(
    source: &Path,
    output: &Path,
    expected_source_sha256: &str,
) -> Result<String> {
    patch_with_cancel(
        Input::Original(source),
        output,
        expected_source_sha256,
        || Ok(()),
    )
}

enum Input<'a> {
    Original(&'a Path),
    Download(tempfile::NamedTempFile, &'a str),
}

/// Only an owned, disposable download can be patched in place. The public
/// converter always leaves the caller's source unchanged.
pub(crate) fn patch_download(
    download: tempfile::NamedTempFile,
    output: &Path,
    expected_source_sha256: &str,
    expected_patched_sha256: &str,
    check_cancel: impl Fn() -> Result<()>,
) -> Result<String> {
    patch_with_cancel(
        Input::Download(download, expected_patched_sha256),
        output,
        expected_source_sha256,
        check_cancel,
    )
}

/// Keep the last `pending` bytes in memory. Each write ends exactly where
/// the corresponding read ended, so it never overwrites unread input.
fn copy_with_delay(
    source: &mut impl Read,
    dest: &mut impl Write,
    buffer: &mut [u8],
    pending: usize,
    mut length: u64,
    check_cancel: &impl Fn() -> Result<()>,
) -> Result<()> {
    ensure!(pending < buffer.len(), "GGUF insertion exceeds buffer");
    while length > 0 {
        check_cancel()?;
        let count = length.min((buffer.len() - pending) as u64) as usize;
        source.read_exact(&mut buffer[pending..pending + count])?;
        dest.write_all(&buffer[..count])?;
        buffer.copy_within(count..count + pending, 0);
        length -= count as u64;
    }
    Ok(())
}

fn patch_with_cancel(
    input: Input<'_>,
    output: &Path,
    expected_source_sha256: &str,
    check_cancel: impl Fn() -> Result<()>,
) -> Result<String> {
    require_new_output(output)?;
    ensure!(
        valid_sha256(expected_source_sha256),
        "invalid expected source SHA-256"
    );
    let file = match &input {
        Input::Original(path) => File::open(path)?,
        // An independent cursor is essential when reading and writing the
        // same file. NamedTempFile::reopen also checks the file identity.
        Input::Download(file, _) => file.reopen()?,
    };
    let mut source = BufReader::with_capacity(256 * 1024, file);
    let stamp = model_stamp(&source.get_ref().metadata()?)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        check_cancel()?;
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    let original_sha = crate::download::hex(&digest.finalize());
    ensure!(
        original_sha.eq_ignore_ascii_case(expected_source_sha256),
        "semantic source checksum mismatch"
    );
    let model_tier = [SMALL_MODEL, LARGE_MODEL]
        .iter()
        .find_map(|spec| (spec.source_sha256 == original_sha).then_some(spec.tier));
    source.rewind()?;
    let mut signature = [0; 8];
    source.read_exact(&mut signature)?;
    ensure!(&signature == b"GGUF\x03\0\0\0", "expected GGUF v3");
    let tensors = read_u64(&mut source)?;
    let keys = read_u64(&mut source)?;
    ensure!(
        keys <= 4096 && tensors <= 100_000,
        "GGUF header exceeds limits"
    );
    let metadata_start = source.stream_position()?;
    for _ in 0..keys {
        let length = read_u64(&mut source)?;
        ensure!(length <= 65535, "invalid GGUF key length");
        let mut key = vec![0; usize::try_from(length)?];
        source.read_exact(&mut key)?;
        let kind = read_u32(&mut source)?;
        match key.as_slice() {
            b"qwen35.decision.type" | b"tokenizer.chat_template.systemone" => {
                bail!("GGUF already contains decision metadata")
            }
            b"general.alignment" => ensure!(
                kind == 4 && u64::from(read_u32(&mut source)?) == ALIGNMENT,
                "unsupported GGUF alignment"
            ),
            _ => skip_values(&mut source, kind, 1)?,
        }
        ensure!(
            source.stream_position()? <= stamp.0,
            "truncated GGUF metadata"
        );
    }
    let metadata_end = source.stream_position()?;
    for _ in 0..tensors {
        skip_string(&mut source)?;
        let dimensions = read_u32(&mut source)?;
        ensure!(dimensions <= 4, "invalid GGUF tensor dimensions");
        source.seek_relative(i64::from(dimensions) * 8 + 12)?;
    }
    let tensor_info_end = source.stream_position()?;
    let data_start = tensor_info_end.next_multiple_of(ALIGNMENT);
    ensure!(data_start <= stamp.0, "truncated GGUF tensor header");

    let mut extra = Vec::new();
    let template = TEMPLATE.replace("\r\n", "\n");
    for (key, value) in [
        ("qwen35.decision.type", "openjev"),
        ("tokenizer.chat_template.systemone", template.as_str()),
    ] {
        write_string(&mut extra, key)?;
        extra.write_all(&8u32.to_le_bytes())?;
        write_string(&mut extra, value)?;
    }
    ensure!(
        stamp == model_stamp(&source.get_ref().metadata()?)?,
        "source GGUF changed during verification"
    );
    check_cancel()?;
    let (mut temporary, expected_patch) = match input {
        Input::Original(_) => (tempfile::NamedTempFile::new_in(parent_dir(output))?, None),
        Input::Download(mut file, expected) => {
            file.rewind()?;
            (file, Some(expected))
        }
    };
    let patched_sha = {
        let mut dest = DigestWriter {
            inner: BufWriter::new(temporary.as_file_mut()),
            digest: Sha256::new(),
        };
        dest.write_all(&signature)?;
        dest.write_all(&tensors.to_le_bytes())?;
        dest.write_all(&(keys + 2).to_le_bytes())?;
        source.seek(SeekFrom::Start(metadata_start))?;
        let metadata_len = metadata_end - metadata_start;
        ensure!(
            io::copy(&mut (&mut source).take(metadata_len), &mut dest)? == metadata_len,
            "truncated GGUF metadata"
        );
        let tensors_len = tensor_info_end - metadata_end;
        let end = tensor_info_end + extra.len() as u64;
        let padding = (end.next_multiple_of(ALIGNMENT) - end) as usize;
        if expected_patch.is_some() {
            // The metadata before the insertion has the same length. Move the
            // tensor directory and payload forward in one pass, replacing the
            // old padding with exactly enough zeros for the new alignment.
            let padded = extra.len() + padding;
            let old_padding = (data_start - tensor_info_end) as usize;
            ensure!(
                old_padding <= padded && padded < buffer.len(),
                "invalid GGUF insertion length"
            );
            buffer[..extra.len()].copy_from_slice(&extra);
            copy_with_delay(
                &mut source,
                &mut dest,
                &mut buffer,
                extra.len(),
                tensors_len,
                &check_cancel,
            )?;
            source.seek(SeekFrom::Start(data_start))?;
            buffer[extra.len()..padded].fill(0);
            dest.write_all(&buffer[..old_padding])?;
            buffer.copy_within(old_padding..padded, 0);
            let shift = padded - old_padding;
            copy_with_delay(
                &mut source,
                &mut dest,
                &mut buffer,
                shift,
                stamp.0 - data_start,
                &check_cancel,
            )?;
            dest.write_all(&buffer[..shift])?;
        } else {
            dest.write_all(&extra)?;
            ensure!(
                io::copy(&mut (&mut source).take(tensors_len), &mut dest)? == tensors_len,
                "truncated GGUF tensor header"
            );
            dest.write_all(&[0; ALIGNMENT as usize][..padding])?;
            source.seek(SeekFrom::Start(data_start))?;
            loop {
                check_cancel()?;
                let count = source.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                dest.write_all(&buffer[..count])?;
            }
        }
        dest.flush()?;
        crate::download::hex(&dest.digest.finalize())
    };
    if let Some(expected) = expected_patch {
        ensure!(
            patched_sha == expected,
            "unexpected patched semantic model checksum"
        );
    } else {
        ensure!(
            stamp == model_stamp(&source.get_ref().metadata()?)?,
            "source GGUF changed during patching"
        );
    }
    drop(source);
    temporary.as_file().sync_all()?;
    check_cancel()?;
    require_new_output(output)?;
    temporary.persist(output).map_err(|error| error.error)?;
    let write_receipt = || {
        Verification::for_file(
            output,
            model_tier,
            model_stamp(&fs::metadata(output)?)?,
            patched_sha.clone(),
        )?
        .write(output)
    };
    if let Err(error) = write_receipt() {
        let _ = fs::remove_file(output);
        return Err(error);
    }
    Ok(patched_sha)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn fixture_header(tensor_name: &str) -> Vec<u8> {
        let mut bytes = b"GGUF\x03\0\0\0".to_vec();
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        write_string(&mut bytes, "general.alignment").unwrap();
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&32u32.to_le_bytes());
        write_string(&mut bytes, tensor_name).unwrap();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&4u64.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.resize(bytes.len().next_multiple_of(32), 0);
        bytes
    }

    fn fixture(path: &Path) -> String {
        let mut bytes = fixture_header("fake_tensor");
        bytes.extend_from_slice(b"tensor data here");
        fs::write(path, bytes).unwrap();
        crate::local_ai::sha256_hex_of(path).unwrap()
    }

    #[test]
    fn patch_keeps_tensor_data_and_records_verified_output() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.gguf");
        let output = directory.path().join("patched.gguf");
        let expected = fixture(&source);
        let digest = patch_systemone_metadata(&source, &output, &expected).unwrap();
        assert_eq!(crate::local_ai::sha256_hex_of(&output).unwrap(), digest);
        let patched = fs::read(&output).unwrap();
        assert!(patched.ends_with(b"tensor data here"));
        assert_eq!(&patched[16..24], &3u64.to_le_bytes());
        assert!(Verification::load(&output).unwrap().matches_file(&output));
        assert!(patch_systemone_metadata(&source, &output, &expected).is_err());
        fs::remove_file(sidecar_path(&output)).unwrap();
        verify_patched_model(&output, &digest).unwrap();
        assert!(Verification::load(&output).unwrap().matches_file(&output));
        fs::write(&output, b"corrupt bytes").unwrap();
        assert!(verify_patched_model(&output, &digest).is_err());
    }

    #[test]
    fn bad_source_or_cancellation_never_publishes_output() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.gguf");
        let output = directory.path().join("patched.gguf");
        let expected = fixture(&source);
        assert!(patch_systemone_metadata(&source, &output, &"0".repeat(64)).is_err());
        assert!(
            patch_with_cancel(Input::Original(&source), &output, &expected, || bail!(
                "cancelled"
            ))
            .is_err()
        );
        assert!(!output.exists());
        assert!(!sidecar_path(&output).exists());
    }

    #[test]
    fn staged_patch_matches_separate_conversion_without_a_second_model_file() {
        // Vary the old padding so both possible aligned shifts are exercised.
        for (name, payload) in [
            ("fake_tensor", 0),
            ("fake_tensor", 543),
            ("fake_tensor", 544),
            ("fake_tensor", 545),
            ("a_longer_tensor_name", 1),
            ("a_longer_tensor_name", 575),
            ("a_longer_tensor_name", 576),
            ("a_longer_tensor_name", 577),
            ("a_longer_tensor_name", 2 * 1024 * 1024 + 31),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("source.gguf");
            let mut bytes = fixture_header(name);
            bytes.extend((0..payload).map(|n| (n % 251) as u8));
            fs::write(&source, &bytes).unwrap();
            let sha = crate::local_ai::sha256_hex_of(&source).unwrap();
            let reference = directory.path().join("reference.gguf");
            let expected = patch_systemone_metadata(&source, &reference, &sha).unwrap();
            assert_eq!(fs::read(&source).unwrap(), bytes);

            let work = tempfile::tempdir_in(directory.path()).unwrap();
            let staged = tempfile::NamedTempFile::new_in(work.path()).unwrap();
            // As with curl, write through a second handle.
            fs::write(staged.path(), &bytes).unwrap();
            let output = work.path().join("ready.gguf");
            let actual = patch_download(staged, &output, &sha, &expected, || {
                assert_eq!(fs::read_dir(work.path())?.count(), 1);
                Ok(())
            })
            .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(fs::read(&output).unwrap(), fs::read(reference).unwrap());
            assert!(Verification::load(&output).unwrap().matches_file(&output));
        }
    }

    #[test]
    fn failed_staged_patch_drops_partial_download_and_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("ready.gguf");
        let bad = "0".repeat(64);
        for (reject_download, cancel_during_write) in [(true, false), (false, false), (false, true)]
        {
            let staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            let path = staged.path().to_owned();
            fixture(&path);
            staged.as_file().set_len(2 * 1024 * 1024).unwrap();
            let sha = crate::local_ai::sha256_hex_of(&path).unwrap();
            let expected = if reject_download { &bad } else { &sha };
            let error = patch_download(staged, &output, expected, &bad, || {
                if cancel_during_write {
                    let mut input = File::open(&path)?;
                    input.seek(SeekFrom::Start(16))?;
                    if read_u64(&mut input)? == 3 {
                        bail!("cancelled during write");
                    }
                }
                Ok(())
            })
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                if reject_download {
                    "semantic source checksum mismatch"
                } else if cancel_during_write {
                    "cancelled during write"
                } else {
                    "unexpected patched semantic model checksum"
                }
            );
            assert!(!path.exists());
            assert!(!output.exists());
            assert!(!sidecar_path(&output).exists());
        }
    }

    #[test]
    fn tokenizer_strings_do_not_discard_the_read_buffer() {
        let mut tokens = Vec::new();
        for _ in 0..4096 {
            write_string(&mut tokens, "token").unwrap();
        }
        let end = tokens.len();
        tokens.extend_from_slice(b"next");
        let mut reader = BufReader::with_capacity(64 * 1024, io::Cursor::new(tokens));
        skip_values(&mut reader, 8, 4096).unwrap();
        assert_eq!(reader.stream_position().unwrap(), end as u64);
        assert_eq!(reader.buffer(), b"next");
    }

    #[test]
    fn template_keeps_trained_order_and_eight_labels() {
        let positions = [
            "{{- state",
            "{{- instructions",
            "set labels",
            "for opt in options",
            "<think>",
        ]
        .map(|part| TEMPLATE.find(part).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(TEMPLATE.contains("['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H']"));
    }
}
