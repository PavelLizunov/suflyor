//! Lossless cold storage, separate from the rolling WAV retention directory.
//! Canonical 16-bit PCM WAV recordings compress to standard FLAC (`*.flac`);
//! non-canonical files fall back to gzip (`*.wav.gz`), and legacy `.wav.gz`
//! archives remain fully readable, restorable, and removable.
//! Each channel commits independently. Retrying after interruption compares both
//! copies and only removes the source after a complete, verified round trip.
use anyhow::{bail, ensure, Context, Result};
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

const CHANNELS: [(&str, &str); 2] = [("mic.wav", "mic.flac"), ("system.wav", "system.flac")];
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

fn canonical_pcm16_wav_spec(wav: &Path) -> Result<Option<PcmWavSpec>> {
    let mut file = File::open(wav)?;
    let len = file.metadata()?.len();
    if len < CANONICAL_WAV_HEADER_LEN {
        return Ok(None);
    }
    let mut hdr = [0u8; 44];
    file.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"RIFF"
        || &hdr[8..12] != b"WAVE"
        || &hdr[12..16] != b"fmt "
        || &hdr[36..40] != b"data"
    {
        return Ok(None);
    }
    let fmt_size = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let audio_format = u16::from_le_bytes([hdr[20], hdr[21]]);
    let channels = u16::from_le_bytes([hdr[22], hdr[23]]);
    let sample_rate = u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]);
    let byte_rate = u32::from_le_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);
    let block_align = u16::from_le_bytes([hdr[32], hdr[33]]);
    let bits_per_sample = u16::from_le_bytes([hdr[34], hdr[35]]);
    let riff_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let data_size = u32::from_le_bytes([hdr[40], hdr[41], hdr[42], hdr[43]]);
    let data_bytes = len - CANONICAL_WAV_HEADER_LEN;
    if fmt_size != 16
        || audio_format != 1
        || !(1..=8).contains(&channels)
        || sample_rate == 0
        || sample_rate >= (1 << 20)
        || bits_per_sample != 16
        || block_align != channels * 2
        || u64::from(byte_rate) != u64::from(sample_rate) * u64::from(block_align)
        || u64::from(data_size) != data_bytes
        || u64::from(riff_size) != len - 8
        || data_bytes == 0
        || data_bytes % u64::from(block_align) != 0
    {
        return Ok(None);
    }
    Ok(Some(PcmWavSpec {
        channels: channels as u8,
        sample_rate,
        bits_per_sample: u32::from(bits_per_sample),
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
    CHANNELS.iter().any(|(wav_name, flac_name)| {
        // If storage is temporarily unreadable, err on the side of keeping the journal/live audio.
        dir.join(flac_name).try_exists().unwrap_or(true)
            || dir
                .join(format!("{wav_name}.gz"))
                .try_exists()
                .unwrap_or(true)
    })
}

pub(crate) fn has_archive(root: &Path, id: &std::ffi::OsStr) -> bool {
    dir_has_archived_audio(&root.join("archived-recordings").join(id))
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
        .filter(|e| e.path().is_dir() && dir_has_archived_audio(&e.path()))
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
    for (wav_name, flac_name) in CHANNELS {
        let wav = live.join(wav_name);
        let flac = cold.join(flac_name);
        let gz = cold.join(format!("{wav_name}.gz"));
        if normal(&wav, false)? {
            size.raw += wav.metadata()?.len();
        }
        if normal(&flac, false)? {
            size.packed += flac.metadata()?.len();
        }
        if normal(&gz, false)? {
            size.packed += gz.metadata()?.len();
        }
    }
    Ok(size)
}
fn verify_raw(a_path: &Path, b_path: &Path) -> Result<()> {
    let mut fa = File::open(a_path)?;
    let mut fb = File::open(b_path)?;
    let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let n = fa.read(&mut a)?;
        if n == 0 {
            ensure!(fb.read(&mut b)? == 0, "sidecar length mismatch");
            break;
        }
        fb.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], "sidecar mismatch");
    }
    Ok(())
}
fn transfer_sidecar(live: &Path, cold: &Path, to_cold: bool) -> Result<()> {
    let (src, dst) = if to_cold { (live, cold) } else { (cold, live) };
    if !normal(src, false)? {
        return Ok(());
    }
    let parent = dst.parent().context("missing recording directory")?;
    if !normal(dst, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = File::open(src)?;
        io::copy(&mut input, tmp.as_file_mut())?;
        tmp.as_file().sync_all()?;
        verify_raw(src, tmp.path())?;
        tmp.persist_noclobber(dst)?;
    } else {
        verify_raw(src, dst)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    fs::remove_file(src)?;
    Ok(())
}
fn verify_gz(wav: &Path, gz: &Path) -> Result<()> {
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
fn verify_flac(wav: &Path, flac: &Path) -> Result<()> {
    let spec = canonical_pcm16_wav_spec(wav)?.context("non-canonical WAV for FLAC verification")?;
    let mut reader = FlacByteReader::endian(BufReader::new(File::open(flac)?), LittleEndian)
        .context("open FLAC for verification")?;
    ensure!(
        reader.sample_rate() == spec.sample_rate
            && reader.channel_count() == spec.channels
            && reader.bits_per_sample() == spec.bits_per_sample,
        "FLAC stream metadata mismatch"
    );
    let mut original = File::open(wav)?;
    original.seek(SeekFrom::Start(CANONICAL_WAV_HEADER_LEN))?;
    let (mut a, mut b) = (vec![0u8; 65536], vec![0u8; 65536]);
    loop {
        let n = original.read(&mut a)?;
        if n == 0 {
            ensure!(reader.read(&mut b)? == 0, "long FLAC archive");
            break;
        }
        reader.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], "FLAC recording mismatch");
    }
    Ok(())
}
fn transfer_gz(wav: &Path, gz: &Path, compress: bool) -> Result<()> {
    let (src, dst) = if compress { (wav, gz) } else { (gz, wav) };
    if !normal(src, false)? {
        return Ok(());
    }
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
        tmp.persist_noclobber(dst)?;
    } else {
        verify_gz(wav, gz)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    fs::remove_file(src)?;
    Ok(())
}
fn compress_to_flac(wav: &Path, flac: &Path, spec: PcmWavSpec) -> Result<()> {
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
        tmp.persist_noclobber(flac)?;
    } else {
        verify_flac(wav, flac)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    fs::remove_file(wav)?;
    Ok(())
}
fn restore_from_flac(wav: &Path, flac: &Path) -> Result<()> {
    if !normal(flac, false)? {
        return Ok(());
    }
    let parent = wav.parent().context("missing recording directory")?;
    if !normal(wav, false)? {
        ensure_session_dir(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let spec = {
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
            spec
        };
        let _ = spec;
        tmp.as_file().sync_all()?;
        verify_flac(tmp.path(), flac)?;
        tmp.persist_noclobber(wav)?;
    } else {
        verify_flac(wav, flac)?;
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    fs::remove_file(flac)?;
    Ok(())
}
fn apply(root: &Path, id: &str, op: Operation) -> Result<()> {
    let [live, cold] = dirs(root, id)?;
    for (wav_name, flac_name) in CHANNELS {
        let wav = live.join(wav_name);
        let flac = cold.join(flac_name);
        let gz = cold.join(format!("{wav_name}.gz"));
        match op {
            Operation::Compress => {
                if !normal(&wav, false)? {
                    continue;
                }
                if normal(&flac, false)? {
                    verify_flac(&wav, &flac)?;
                    fs::remove_file(&wav)?;
                } else if normal(&gz, false)? {
                    verify_gz(&wav, &gz)?;
                    fs::remove_file(&wav)?;
                } else if let Some(spec) = canonical_pcm16_wav_spec(&wav)? {
                    compress_to_flac(&wav, &flac, spec)?;
                } else {
                    transfer_gz(&wav, &gz, true)?;
                }
            }
            Operation::Restore => {
                if normal(&flac, false)? {
                    restore_from_flac(&wav, &flac)?;
                } else if normal(&gz, false)? {
                    transfer_gz(&wav, &gz, false)?;
                }
            }
            Operation::RemoveAudio => {
                for file in [&wav, &flac, &gz] {
                    if normal(file, false)? {
                        fs::remove_file(file)?;
                    }
                }
            }
        }
    }
    for name in SIDECAR_FILES {
        let live_sidecar = live.join(name);
        let cold_sidecar = cold.join(name);
        match op {
            Operation::Compress => transfer_sidecar(&live_sidecar, &cold_sidecar, true)?,
            Operation::Restore => transfer_sidecar(&live_sidecar, &cold_sidecar, false)?,
            Operation::RemoveAudio => {
                for file in [&live_sidecar, &cold_sidecar] {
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
