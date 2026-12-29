//! Lossless cold storage, separate from the rolling recording directory.
//! Canonical 16-bit PCM WAV recordings compress to standard FLAC (`*.flac`);
//! non-canonical files fall back to gzip (`*.wav.gz`), and legacy `.wav.gz`
//! archives remain fully readable, restorable, and removable. Opus recordings
//! are archived as verified byte-for-byte copies (`*.opus`) without transcoding.
//! Stage all channels and the playback mask before publishing any of them.
//! Keep every source until the entire destination is verified and durable.
//! A retry after interrupted publication compares existing copies byte for byte.
use crate::recorder::{MIC_OPUS, MIC_WAV, SYSTEM_OPUS, SYSTEM_WAV};
use anyhow::{ensure, Context, Result};
use flac_codec::{
    byteorder::LittleEndian,
    decode::{FlacByteReader, Metadata},
    encode::{FlacByteWriter, Options as FlacOptions},
};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const CHANNELS: [(&str, &str, &str); 2] = [
    (MIC_WAV, "mic.flac", MIC_OPUS),
    (SYSTEM_WAV, "system.flac", SYSTEM_OPUS),
];
const SIDECAR_FILES: [&str; 1] = [crate::recorder::TTS_MASK_FILE];
const CANONICAL_WAV_HEADER_LEN: u64 = 44;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PcmWavSpec {
    channels: u8,
    sample_rate: u32,
    bits_per_sample: u32,
    data_bytes: u64,
}

/// Header layout shared by strict archive verification and crash repair.
/// Repair cannot trust either of the two length fields.
pub(crate) fn pcm16_layout(hdr: &[u8; 44]) -> Option<(u16, u32)> {
    let u16_at = |i: usize| u16::from_le_bytes([hdr[i], hdr[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([hdr[i], hdr[i + 1], hdr[i + 2], hdr[i + 3]]);
    let channels = u16_at(22);
    let sample_rate = u32_at(24);
    let align = u16_at(32);
    (&hdr[0..4] == b"RIFF"
        && &hdr[8..16] == b"WAVEfmt "
        && &hdr[36..40] == b"data"
        && u32_at(16) == 16
        && u16_at(20) == 1
        && (1..=8).contains(&channels)
        && (1..1 << 20).contains(&sample_rate)
        && u16_at(34) == 16
        && align == channels * 2
        && u32_at(28) == sample_rate * u32::from(align))
    .then_some((channels, sample_rate))
}

fn canonical_pcm16_wav_spec(wav: &Path) -> Result<Option<PcmWavSpec>> {
    let mut file = File::open(wav)?;
    let len = file.metadata()?.len();
    if len <= CANONICAL_WAV_HEADER_LEN || len - 8 > u64::from(u32::MAX) {
        return Ok(None);
    }
    let mut hdr = [0u8; 44];
    file.read_exact(&mut hdr)?;
    let Some((channels, sample_rate)) = pcm16_layout(&hdr) else {
        return Ok(None);
    };
    let data_bytes = len - CANONICAL_WAV_HEADER_LEN;
    if hdr[4..8] != ((len - 8) as u32).to_le_bytes()
        || hdr[40..44] != (data_bytes as u32).to_le_bytes()
        || !data_bytes.is_multiple_of(2 * u64::from(channels))
    {
        return Ok(None);
    }
    Ok(Some(PcmWavSpec {
        channels: channels as u8,
        sample_rate,
        bits_per_sample: 16,
        data_bytes,
    }))
}

fn write_canonical_wav_header(out: &mut impl Write, spec: PcmWavSpec) -> Result<()> {
    let data_size = u32::try_from(spec.data_bytes).context("WAV exceeds 4 GiB limit")?;
    let riff_size = data_size
        .checked_add(36)
        .context("WAV RIFF header exceeds 4 GiB limit")?;
    let block_align = u16::from(spec.channels) * 2;
    let byte_rate = spec
        .sample_rate
        .checked_mul(u32::from(block_align))
        .context("WAV byte rate overflow")?;
    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes());
    hdr[22..24].copy_from_slice(&u16::from(spec.channels).to_le_bytes());
    hdr[24..28].copy_from_slice(&spec.sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&(spec.bits_per_sample as u16).to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_size.to_le_bytes());
    out.write_all(&hdr)?;
    Ok(())
}

fn dir_has_archived_audio(dir: &Path) -> bool {
    CHANNELS.iter().any(|(wav_name, flac_name, opus_name)| {
        // Missing files are absent; unreadable or unexpected paths (including
        // dangling links) stay archived so journal/live audio is kept.
        normal(&dir.join(flac_name), false).unwrap_or(true)
            || normal(&dir.join(format!("{wav_name}.gz")), false).unwrap_or(true)
            || normal(&dir.join(opus_name), false).unwrap_or(true)
    })
}

// Starting a new recording runs retention on another thread. Never wait
// for a long transcode on the recording thread or prune its source directory.
static BUSY: std::sync::LazyLock<parking_lot::Mutex<HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);
pub(crate) struct RecordingLease(PathBuf);
impl RecordingLease {
    pub(crate) fn acquire(live: &Path) -> Option<Self> {
        BUSY.lock()
            .insert(live.to_path_buf())
            .then(|| Self(live.to_path_buf()))
    }
}
impl Drop for RecordingLease {
    fn drop(&mut self) {
        BUSY.lock().remove(&self.0);
    }
}

pub(crate) fn is_transferring(root: &Path, id: &std::ffi::OsStr) -> bool {
    BUSY.lock().contains(&root.join("recordings").join(id))
}

pub(crate) fn has_archive(root: &Path, id: &std::ffi::OsStr) -> bool {
    let dir = root.join("archived-recordings").join(id);
    // Most sessions were never archived. One directory lookup instead of
    // probing both channels in all three formats on every retention pass.
    match normal(&dir, true) {
        Ok(true) => dir_has_archived_audio(&dir),
        Ok(false) => false,
        Err(_) => true, // unreadable paths and links still protect live data
    }
}

#[must_use]
pub fn session_has_archive(id: &str) -> bool {
    if !crate::session_admin::is_safe_id(id) {
        return false;
    }
    let Ok(root) = crate::paths::data_root().context("storage unavailable") else {
        return false;
    };
    has_archive(&root, std::ffi::OsStr::new(id))
}

#[must_use]
pub fn archived_session_ids() -> HashSet<String> {
    let Some(root) = crate::paths::data_root() else {
        return HashSet::new();
    };
    archived_session_ids_in(&root)
}

#[must_use]
pub(crate) fn archived_session_ids_in(root: &Path) -> HashSet<String> {
    let Ok(rd) = fs::read_dir(root.join("archived-recordings")) else {
        return HashSet::new();
    };
    rd.flatten()
        .filter(|e| {
            matches!(e.path().symlink_metadata(), Ok(meta) if meta.is_dir())
                && dir_has_archived_audio(&e.path())
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

pub fn inspect(id: &str) -> Result<Size> {
    sizes(
        &crate::paths::data_root().context("storage unavailable")?,
        id,
    )
}
pub fn change(id: &str, op: Operation) -> Result<()> {
    crate::recorder::wait_for_startup_repair();
    apply(
        &crate::paths::data_root().context("storage unavailable")?,
        id,
        op,
    )
}

pub(crate) fn plain_metadata(path: &Path, dir: bool) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::Error::other("unexpected recording link"));
        }
    }
    if (dir && metadata.is_dir()) || (!dir && metadata.is_file()) {
        Ok(metadata)
    } else {
        Err(io::Error::other("unexpected recording path"))
    }
}

fn normal(path: &Path, dir: bool) -> Result<bool> {
    match plain_metadata(path, dir) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn ensure_session_dir(dir: &Path) -> Result<()> {
    if let Some(root) = dir.parent() {
        crate::paths::storage::create_dir(root, true)?;
    }
    crate::paths::storage::create_dir(dir, true)?;
    Ok(())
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
    for (wav_name, flac_name, opus_name) in CHANNELS {
        let wav = live.join(wav_name);
        let opus = live.join(opus_name);
        let flac = cold.join(flac_name);
        let gz = cold.join(format!("{wav_name}.gz"));
        let archived_opus = cold.join(opus_name);
        for path in [wav, opus] {
            if normal(&path, false)? {
                size.raw += path.metadata()?.len();
            }
        }
        for path in [flac, gz, archived_opus] {
            if normal(&path, false)? {
                size.packed += path.metadata()?.len();
            }
        }
    }
    Ok(size)
}
fn verify_stream(
    mut expected: impl Read,
    mut actual: impl Read,
    long: &str,
    mismatch: &str,
) -> Result<()> {
    let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let n = expected.read(&mut a)?;
        if n == 0 {
            ensure!(actual.read(&mut b)? == 0, "{}", long);
            break;
        }
        actual.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], "{}", mismatch);
    }
    Ok(())
}
fn verify_raw(a_path: &Path, b_path: &Path, long: &str, mismatch: &str) -> Result<()> {
    verify_stream(File::open(a_path)?, File::open(b_path)?, long, mismatch)
}
fn stage_byte_copy(
    src: &Path,
    dst: &Path,
    long: &str,
    mismatch: &str,
) -> Result<Option<tempfile::NamedTempFile>> {
    let parent = dst.parent().context("missing recording directory")?;
    if !normal(dst, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = File::open(src)?;
        io::copy(&mut input, tmp.as_file_mut())?;
        tmp.as_file().sync_all()?;
        verify_raw(src, tmp.path(), long, mismatch)?;
        return Ok(Some(tmp));
    }
    verify_raw(src, dst, long, mismatch)?;
    Ok(None)
}
fn stage_sidecar(src: &Path, dst: &Path) -> Result<Option<tempfile::NamedTempFile>> {
    stage_byte_copy(src, dst, "sidecar length mismatch", "sidecar mismatch")
}
fn stage_opus(src: &Path, dst: &Path) -> Result<Option<tempfile::NamedTempFile>> {
    stage_byte_copy(
        src,
        dst,
        "Opus archive length mismatch",
        "Opus archive mismatch",
    )
}
fn verify_gz(wav: &Path, gz: &Path) -> Result<()> {
    verify_stream(
        File::open(wav)?,
        GzDecoder::new(File::open(gz)?),
        "long archive",
        "recording mismatch",
    )
}
fn verify_flac(wav: &Path, flac: &Path) -> Result<()> {
    let spec = canonical_pcm16_wav_spec(wav)?.context("non-canonical WAV for FLAC verification")?;
    let reader = FlacByteReader::endian(BufReader::new(File::open(flac)?), LittleEndian)
        .context("open FLAC for verification")?;
    ensure!(
        reader.sample_rate() == spec.sample_rate
            && reader.channel_count() == spec.channels
            && reader.bits_per_sample() == spec.bits_per_sample,
        "FLAC stream metadata mismatch"
    );
    let mut original = File::open(wav)?;
    original.seek(SeekFrom::Start(CANONICAL_WAV_HEADER_LEN))?;
    verify_stream(
        original,
        reader,
        "long FLAC archive",
        "FLAC recording mismatch",
    )
}
fn stage_gz(wav: &Path, gz: &Path, compress: bool) -> Result<Option<tempfile::NamedTempFile>> {
    let (src, dst) = if compress { (wav, gz) } else { (gz, wav) };
    let parent = dst.parent().context("missing recording directory")?;
    if !normal(dst, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = File::open(src)?;
        if compress {
            let mut encoder = GzEncoder::new(tmp.as_file_mut(), Compression::fast());
            io::copy(&mut input, &mut encoder)?;
            encoder.finish()?;
            verify_gz(wav, tmp.path())?;
        } else {
            let mut decoded = GzDecoder::new(input).take(u32::MAX as u64 + 1);
            ensure!(
                io::copy(&mut decoded, tmp.as_file_mut())? <= u32::MAX as u64,
                "invalid WAV size"
            );
            verify_gz(tmp.path(), gz)?;
        }
        tmp.as_file().sync_all()?;
        return Ok(Some(tmp));
    }
    verify_gz(wav, gz)?;
    Ok(None)
}
fn stage_flac(
    wav: &Path,
    flac: &Path,
    spec: PcmWavSpec,
) -> Result<Option<tempfile::NamedTempFile>> {
    let parent = flac.parent().context("missing recording directory")?;
    if !normal(flac, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        {
            let mut input = BufReader::new(File::open(wav)?);
            input.seek(SeekFrom::Start(CANONICAL_WAV_HEADER_LEN))?;
            let mut writer = FlacByteWriter::endian(
                BufWriter::new(tmp.as_file_mut()),
                LittleEndian,
                FlacOptions::default(),
                spec.sample_rate,
                spec.bits_per_sample,
                spec.channels,
                Some(spec.data_bytes),
            )
            .context("create FLAC encoder")?;
            let copied = io::copy(&mut input, &mut writer)?;
            ensure!(copied == spec.data_bytes, "truncated WAV input");
            writer.finalize().context("finalize FLAC stream")?;
        }
        tmp.as_file().sync_all()?;
        verify_flac(wav, tmp.path())?;
        return Ok(Some(tmp));
    }
    verify_flac(wav, flac)?;
    Ok(None)
}
fn stage_wav(wav: &Path, flac: &Path) -> Result<Option<tempfile::NamedTempFile>> {
    let parent = wav.parent().context("missing recording directory")?;
    if !normal(wav, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        {
            let reader = FlacByteReader::endian(BufReader::new(File::open(flac)?), LittleEndian)
                .context("open FLAC archive")?;
            ensure!(reader.bits_per_sample() == 16, "unsupported FLAC bit depth");
            let channels = reader.channel_count();
            let sample_rate = reader.sample_rate();
            let total_samples = reader
                .total_samples()
                .context("FLAC missing total sample count")?;
            let data_bytes = total_samples
                .checked_mul(u64::from(channels) * 2)
                .context("FLAC PCM byte length overflow")?;
            ensure!(
                data_bytes + CANONICAL_WAV_HEADER_LEN <= u64::from(u32::MAX),
                "invalid WAV size"
            );
            let spec = PcmWavSpec {
                channels,
                sample_rate,
                bits_per_sample: 16,
                data_bytes,
            };
            {
                let mut out = BufWriter::new(tmp.as_file_mut());
                write_canonical_wav_header(&mut out, spec)?;
                let mut limited = reader.take(data_bytes + 1);
                let copied = io::copy(&mut limited, &mut out)?;
                ensure!(copied == data_bytes, "FLAC decoded sample count mismatch");
                out.flush()?;
            }
        }
        tmp.as_file().sync_all()?;
        verify_flac(tmp.path(), flac)?;
        return Ok(Some(tmp));
    }
    verify_flac(wav, flac)?;
    Ok(None)
}
fn apply(root: &Path, id: &str, op: Operation) -> Result<()> {
    let [live, cold] = dirs(root, id)?;
    let _lease = RecordingLease::acquire(&live).context("recording in use")?;
    let compress = op == Operation::Compress;
    let mut staged = Vec::new();
    let mut retire = Vec::new();
    // The mask is published first and retired first. Until cleanup of the last
    // channel, a retry is still discoverable by the audio-only archive list.
    for name in SIDECAR_FILES {
        let (a, b) = (live.join(name), cold.join(name));
        if op == Operation::RemoveAudio {
            for path in [a, b] {
                if normal(&path, false)? {
                    retire.push(path);
                }
            }
            continue;
        }
        let (src, dst) = if compress { (&a, &b) } else { (&b, &a) };
        if normal(src, false)? {
            if let Some(file) = stage_sidecar(src, dst)? {
                staged.push((file, dst.clone()));
            }
            retire.push(src.clone());
        }
    }
    for (wav_name, flac_name, opus_name) in CHANNELS {
        let wav = live.join(wav_name);
        let opus = live.join(opus_name);
        let flac = cold.join(flac_name);
        let gz = cold.join(format!("{wav_name}.gz"));
        let archived_opus = cold.join(opus_name);
        let has_wav = normal(&wav, false)?;
        let has_opus = normal(&opus, false)?;
        let has_flac = normal(&flac, false)?;
        let has_gz = normal(&gz, false)?;
        let has_archived_opus = normal(&archived_opus, false)?;
        if op != Operation::RemoveAudio {
            ensure!(
                u8::from(has_flac) + u8::from(has_gz) + u8::from(has_archived_opus) <= 1,
                "conflicting archives"
            );
            ensure!(!(has_wav && has_opus), "conflicting recordings");
            ensure!(
                !(has_wav && has_archived_opus || has_opus && (has_flac || has_gz)),
                "conflicting recordings"
            );
        }
        match op {
            Operation::Compress => {
                if has_opus {
                    if let Some(file) = stage_opus(&opus, &archived_opus)? {
                        staged.push((file, archived_opus));
                    }
                    retire.push(opus);
                } else if has_wav {
                    if has_flac {
                        verify_flac(&wav, &flac)?;
                    } else if has_gz {
                        verify_gz(&wav, &gz)?;
                    } else if let Some(spec) = canonical_pcm16_wav_spec(&wav)? {
                        if let Some(file) = stage_flac(&wav, &flac, spec)? {
                            staged.push((file, flac));
                        }
                    } else if let Some(file) = stage_gz(&wav, &gz, true)? {
                        staged.push((file, gz));
                    }
                    retire.push(wav);
                }
            }
            Operation::Restore => {
                if has_archived_opus {
                    if let Some(file) = stage_opus(&archived_opus, &opus)? {
                        staged.push((file, opus));
                    }
                    retire.push(archived_opus);
                } else if has_flac {
                    if let Some(file) = stage_wav(&wav, &flac)? {
                        staged.push((file, wav));
                    }
                    retire.push(flac);
                } else if has_gz {
                    if let Some(file) = stage_gz(&wav, &gz, false)? {
                        staged.push((file, wav));
                    }
                    retire.push(gz);
                }
            }
            Operation::RemoveAudio => {
                for path in [wav, opus, flac, gz, archived_opus] {
                    if normal(&path, false)? {
                        retire.push(path);
                    }
                }
            }
        }
    }
    for (file, dest) in staged {
        file.persist_noclobber(dest)?;
    }
    #[cfg(unix)]
    if op != Operation::RemoveAudio && !retire.is_empty() {
        let dest = if compress { &cold } else { &live };
        File::open(dest)?.sync_all()?;
        File::open(dest.parent().context("missing storage root")?)?.sync_all()?;
    }
    for path in retire {
        fs::remove_file(path)?;
    }
    for d in [live, cold] {
        if normal(&d, true)? {
            remove_if_empty(&d)?;
        }
    }
    Ok(())
}

pub(crate) fn remove_if_empty(dir: &Path) -> io::Result<()> {
    use io::ErrorKind::{DirectoryNotEmpty, NotFound};
    match fs::remove_dir(dir) {
        Err(e) if matches!(e.kind(), DirectoryNotEmpty | NotFound) => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn write_test_wav(path: &Path, samples: &[i16]) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples {
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn canonical_pcm_wav_round_trips_byte_for_byte_through_flac() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("recordings/s-flac");
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("mic.wav");
        // Smooth speech-like waveform + quiet intervals.
        let samples: Vec<i16> = (0..32_000)
            .map(|i| {
                if (i / 4000) % 2 == 0 {
                    0
                } else {
                    (((i as f64 * 0.08).sin() * 6000.0) + ((i as f64 * 0.19).cos() * 2500.0)) as i16
                }
            })
            .collect();
        write_test_wav(&wav, &samples);
        let original_bytes = fs::read(&wav).unwrap();

        apply(root, "s-flac", Operation::Compress).unwrap();
        assert!(!wav.exists());
        let flac = root.join("archived-recordings/s-flac/mic.flac");
        assert!(flac.is_file());
        assert!(!root.join("archived-recordings/s-flac/mic.wav.gz").exists());
        assert!(sizes(root, "s-flac").unwrap().packed < original_bytes.len() as u64 / 2);
        assert!(archived_session_ids_in(root).contains("s-flac"));

        // Conflict guard: a different live WAV must never be overwritten on Restore.
        fs::create_dir_all(&dir).unwrap();
        write_test_wav(&wav, &[1, 2, 3, 4]);
        assert!(apply(root, "s-flac", Operation::Restore).is_err());
        fs::remove_file(&wav).unwrap();

        apply(root, "s-flac", Operation::Restore).unwrap();
        assert!(!flac.exists());
        assert_eq!(fs::read(&wav).unwrap(), original_bytes);
    }

    #[test]
    fn recording_retention_skips_in_progress_transfer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("recordings");
        let live = root.join("s");
        fs::create_dir_all(&live)?;
        fs::write(live.join("mic.wav"), b"fixture")?;
        let lease = RecordingLease::acquire(&live).unwrap();
        assert_eq!(
            crate::recorder::prune_old_recordings_in(&root, 0, std::time::Duration::ZERO)?,
            0
        );
        assert!(apply(tmp.path(), "s", Operation::RemoveAudio).is_err());
        assert!(live.join("mic.wav").exists());
        drop(lease);
        apply(tmp.path(), "s", Operation::Compress)?;
        Ok(())
    }

    #[test]
    fn failed_second_channel_keeps_the_complete_source_and_allows_retry() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let live = root.join("recordings/test");
        let cold = root.join("archived-recordings/test");
        fs::create_dir_all(&live)?;
        fs::create_dir_all(&cold)?;
        let mask = crate::recorder::TTS_MASK_FILE;
        fs::write(live.join(mask), b"mask")?;
        write_test_wav(&live.join("mic.wav"), &[9; 4096]);
        let mic = fs::read(live.join("mic.wav"))?;
        fs::write(live.join("system.wav"), b"other channel")?;
        let gz = cold.join("system.wav.gz");
        fs::write(&gz, b"broken")?;
        assert!(apply(root, "test", Operation::Compress).is_err());
        assert_eq!(fs::read(live.join("mic.wav"))?, mic);
        assert!(live.join(mask).exists() && !cold.join("mic.flac").exists());
        fs::remove_file(&gz)?;
        apply(root, "test", Operation::Compress)?;
        let good = fs::read(&gz)?;
        fs::write(&gz, b"broken")?;
        assert!(apply(root, "test", Operation::Restore).is_err());
        assert!(cold.join("mic.flac").exists() && cold.join(mask).exists());
        assert!(!live.join("mic.wav").exists() && !live.join(mask).exists());
        fs::write(&gz, good)?;
        // Simulate a crash between the first and last published files.
        fs::write(live.join(mask), b"mask")?;
        fs::write(live.join("mic.wav"), &mic)?;
        apply(root, "test", Operation::Restore)?;
        assert_eq!(fs::read(live.join("mic.wav"))?, mic);
        assert_eq!(fs::read(live.join("system.wav"))?, b"other channel");
        assert_eq!(fs::read(live.join(mask))?, b"mask");
        assert!(!cold.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_archive_marker_keeps_live_audio() -> Result<()> {
        use std::ffi::OsStr;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let live = root.join("recordings/keep");
        let cold = root.join("archived-recordings/keep");
        fs::create_dir_all(&live)?;
        fs::create_dir_all(&cold)?;
        fs::write(live.join("mic.wav"), b"precious")?;
        // A dangling archive link is not readable audio; treating it as absent
        // would let retention prune the only playable copy.
        symlink(cold.join("missing-target"), cold.join("mic.flac"))?;
        assert!(has_archive(root, OsStr::new("keep")));
        assert!(archived_session_ids_in(root).contains("keep"));
        let newer = root.join("recordings/newer");
        fs::create_dir_all(&newer)?;
        fs::write(newer.join("mic.wav"), b"new")?;
        File::options()
            .write(true)
            .open(newer.join("mic.wav"))?
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))?;
        assert_eq!(
            crate::recorder::prune_old_recordings_in(
                &root.join("recordings"),
                1,
                std::time::Duration::ZERO
            )?,
            0
        );
        assert_eq!(fs::read(live.join("mic.wav"))?, b"precious");
        assert!(apply(root, "keep", Operation::Restore).is_err());
        assert_eq!(fs::read(live.join("mic.wav"))?, b"precious");
        Ok(())
    }

    #[test]
    fn archive_probe_skips_missing_dirs_but_keeps_each_cold_format() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("archived-recordings/session");
        let id = std::ffi::OsStr::new("session");
        assert!(!has_archive(tmp.path(), id));
        fs::create_dir_all(&dir)?;
        assert!(!has_archive(tmp.path(), id));
        for name in ["mic.flac", "system.wav.gz", "system.opus"] {
            fs::write(dir.join(name), b"archive")?;
            assert!(has_archive(tmp.path(), id));
            fs::remove_file(dir.join(name))?;
        }
        fs::remove_dir(&dir)?;
        fs::write(&dir, b"unexpected file")?;
        assert!(has_archive(tmp.path(), id));
        Ok(())
    }

    #[test]
    fn lossless_retry_and_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("recordings/s");
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join(CHANNELS[0].0);
        // Non-WAV raw bytes exercise the gzip fallback + legacy `.wav.gz` path.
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

        let flac = root.join("archived-recordings/s2/system.flac");
        fs::create_dir_all(flac.parent().unwrap()).unwrap();
        fs::write(&flac, b"not-a-flac").unwrap();
        assert!(apply(root, "s2", Operation::Restore).is_err());
        assert!(flac.exists());
        assert!(!root.join("recordings/s2/system.wav").exists());
    }
    #[test]
    fn mixed_wav_and_opus_archive_round_trip_with_mask() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let live = root.join("recordings/s-mixed");
        let cold = root.join("archived-recordings/s-mixed");
        fs::create_dir_all(&live).unwrap();
        let wav = live.join("mic.wav");
        let opus = live.join(SYSTEM_OPUS);
        let mask = live.join(crate::recorder::TTS_MASK_FILE);
        write_test_wav(&wav, &[12, -12, 34, -34, 0, 0, 50, -50]);
        let wav_bytes = fs::read(&wav).unwrap();
        let opus_bytes = b"OggS archive copy bytes \x00\x01\x02".to_vec();
        let mask_bytes = b"{\"source\":\"system\",\"start_sample\":10,\"end_sample\":50}\n";
        fs::write(&opus, &opus_bytes).unwrap();
        fs::write(&mask, mask_bytes).unwrap();

        apply(root, "s-mixed", Operation::Compress).unwrap();
        assert!(!live.exists());
        assert!(cold.join("mic.flac").is_file());
        assert_eq!(fs::read(cold.join(SYSTEM_OPUS)).unwrap(), opus_bytes);
        assert_eq!(
            fs::read(cold.join(crate::recorder::TTS_MASK_FILE)).unwrap(),
            mask_bytes
        );
        let size = sizes(root, "s-mixed").unwrap();
        assert_eq!(size.raw, 0);
        assert!(size.packed > opus_bytes.len() as u64);
        assert!(archived_session_ids_in(root).contains("s-mixed"));

        apply(root, "s-mixed", Operation::Restore).unwrap();
        assert!(!cold.exists());
        assert_eq!(fs::read(&wav).unwrap(), wav_bytes);
        assert_eq!(fs::read(&opus).unwrap(), opus_bytes);
        assert_eq!(fs::read(&mask).unwrap(), mask_bytes);
        assert!(!archived_session_ids_in(root).contains("s-mixed"));
    }

    #[test]
    fn opus_only_archive_is_detected_sized_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let live = root.join("recordings/s-opus");
        let cold = root.join("archived-recordings/s-opus");
        fs::create_dir_all(&live).unwrap();
        let mic_bytes = vec![17u8; 4096];
        let sys_bytes = vec![91u8; 8192];
        fs::write(live.join(MIC_OPUS), &mic_bytes).unwrap();
        fs::write(live.join(SYSTEM_OPUS), &sys_bytes).unwrap();

        let before = sizes(root, "s-opus").unwrap();
        assert_eq!(before.raw, (mic_bytes.len() + sys_bytes.len()) as u64);
        assert_eq!(before.packed, 0);
        apply(root, "s-opus", Operation::Compress).unwrap();
        assert!(!live.exists());
        assert_eq!(fs::read(cold.join(MIC_OPUS)).unwrap(), mic_bytes);
        assert_eq!(fs::read(cold.join(SYSTEM_OPUS)).unwrap(), sys_bytes);
        let after = sizes(root, "s-opus").unwrap();
        assert_eq!(after.raw, 0);
        assert_eq!(after.packed, before.raw);
        assert!(has_archive(root, std::ffi::OsStr::new("s-opus")));
        assert!(archived_session_ids_in(root).contains("s-opus"));

        apply(root, "s-opus", Operation::Restore).unwrap();
        assert!(!cold.exists());
        assert_eq!(fs::read(live.join(MIC_OPUS)).unwrap(), mic_bytes);
        assert_eq!(fs::read(live.join(SYSTEM_OPUS)).unwrap(), sys_bytes);
        apply(root, "s-opus", Operation::RemoveAudio).unwrap();
        assert!(!live.exists());
    }

    #[test]
    fn opus_and_format_conflicts_leave_all_copies_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // A different live copy must not be overwritten by Restore.
        let live = root.join("recordings/s-restore");
        let cold = root.join("archived-recordings/s-restore");
        fs::create_dir_all(&live).unwrap();
        fs::create_dir_all(&cold).unwrap();
        fs::write(live.join(MIC_OPUS), b"live").unwrap();
        fs::write(cold.join(MIC_OPUS), b"archived").unwrap();
        assert!(apply(root, "s-restore", Operation::Restore).is_err());
        assert_eq!(fs::read(live.join(MIC_OPUS)).unwrap(), b"live");
        assert_eq!(fs::read(cold.join(MIC_OPUS)).unwrap(), b"archived");

        // A live Opus plus a legacy WAV archive is ambiguous, not a deletion.
        let live = root.join("recordings/s-cross");
        let cold = root.join("archived-recordings/s-cross");
        fs::create_dir_all(&live).unwrap();
        fs::create_dir_all(&cold).unwrap();
        fs::write(live.join(MIC_OPUS), b"opus").unwrap();
        fs::write(cold.join("mic.flac"), b"flac").unwrap();
        assert!(apply(root, "s-cross", Operation::Compress).is_err());
        assert_eq!(fs::read(live.join(MIC_OPUS)).unwrap(), b"opus");
        assert_eq!(fs::read(cold.join("mic.flac")).unwrap(), b"flac");
        assert!(!cold.join(MIC_OPUS).exists());

        // Two live formats or two archived formats for one channel also abort.
        let live = root.join("recordings/s-live");
        let cold = root.join("archived-recordings/s-live");
        fs::create_dir_all(&live).unwrap();
        fs::write(live.join(MIC_OPUS), b"opus").unwrap();
        fs::write(live.join("mic.wav"), b"wav").unwrap();
        assert!(apply(root, "s-live", Operation::Compress).is_err());
        assert_eq!(fs::read(live.join(MIC_OPUS)).unwrap(), b"opus");
        assert_eq!(fs::read(live.join("mic.wav")).unwrap(), b"wav");
        assert!(!cold.exists());

        let live = root.join("recordings/s-cold-conflict");
        let cold = root.join("archived-recordings/s-cold-conflict");
        fs::create_dir_all(&live).unwrap();
        fs::create_dir_all(&cold).unwrap();
        fs::write(cold.join(MIC_OPUS), b"a").unwrap();
        fs::write(cold.join("mic.flac"), b"b").unwrap();
        assert!(apply(root, "s-cold-conflict", Operation::Compress).is_err());
        assert_eq!(fs::read(cold.join(MIC_OPUS)).unwrap(), b"a");
        assert_eq!(fs::read(cold.join("mic.flac")).unwrap(), b"b");
    }

    #[test]
    fn tts_mask_sidecar_moves_with_channels_and_cleans_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let live_dir = root.join("recordings/s-mask");
        let cold_dir = root.join("archived-recordings/s-mask");
        fs::create_dir_all(&live_dir).unwrap();
        let wav = live_dir.join("system.wav");
        let mask = live_dir.join(crate::recorder::TTS_MASK_FILE);
        let mask_body = b"{\"source\":\"system\",\"start_sample\":10,\"end_sample\":50}\n";
        write_test_wav(&wav, &[12, -12, 34, -34, 0, 0, 50, -50]);
        fs::write(&mask, mask_body).unwrap();

        apply(root, "s-mask", Operation::Compress).unwrap();
        assert!(
            !live_dir.exists(),
            "live dir must be removed after compress"
        );
        assert!(cold_dir.join("system.flac").is_file());
        assert_eq!(
            fs::read(cold_dir.join(crate::recorder::TTS_MASK_FILE)).unwrap(),
            mask_body
        );
        assert!(archived_session_ids_in(root).contains("s-mask"));

        apply(root, "s-mask", Operation::Restore).unwrap();
        assert!(!cold_dir.exists(), "cold dir must be removed after restore");
        assert!(wav.is_file());
        assert_eq!(fs::read(&mask).unwrap(), mask_body);
        assert!(!archived_session_ids_in(root).contains("s-mask"));

        apply(root, "s-mask", Operation::RemoveAudio).unwrap();
        assert!(
            !live_dir.exists(),
            "RemoveAudio must remove tts-mask and live dir"
        );
        assert!(!cold_dir.exists());
    }
}
