//! Streaming Ogg Opus for the recorder's mono 16 kHz channels (RFC 7845).
//! The capture clock counts input samples. Ogg counts decoded samples at 48 kHz,
//! including codec lookahead. Pre-skip and the last page trim restore the input
//! timeline even for a clip shorter than one frame.

use crate::recorder::SAMPLE_RATE;
use anyhow::{ensure, Context, Result};
use ogg::{PacketReader, PacketWriteEndInfo, PacketWriter};
use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

const FRAME: usize = SAMPLE_RATE as usize / 50; // 20 ms
const SCALE: u64 = 48_000 / SAMPLE_RATE as u64;
const PAGE_FRAMES: usize = 50;

pub(crate) struct Writer {
    encoder: Encoder,
    packets: PacketWriter<'static, BufWriter<File>>,
    serial: u32,
    delay: usize,
    frame: [i16; FRAME],
    used: usize,
    encoded: u64,
}

impl Writer {
    pub(crate) fn create(path: &Path) -> Result<Self> {
        let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)?;
        encoder.set_bitrate(Bitrate::Bits(20_000))?;
        encoder.set_vbr(true)?;
        encoder.set_dtx(true)?;
        let delay = usize::try_from(encoder.get_lookahead()?)?;
        let pre_skip = u16::try_from(delay as u64 * SCALE)?;
        let mut serial = [0; 4];
        getrandom::getrandom(&mut serial)
            .map_err(|_| anyhow::anyhow!("Ogg stream ID unavailable"))?;
        let serial = u32::from_le_bytes(serial);

        // A session owns fresh files only. Never truncate a recording or follow a link.
        let mut packets = PacketWriter::new(BufWriter::new(crate::paths::create_private(path)?));
        let mut head = b"OpusHead\x01\x01".to_vec(); // version 1, one channel
        head.extend(pre_skip.to_le_bytes());
        head.extend(SAMPLE_RATE.to_le_bytes());
        head.extend([0, 0, 0]); // zero gain, mapping family 0
        packets.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)?;
        let tags = b"OpusTags\x07\0\0\0Suflyor\0\0\0\0";
        packets.write_packet(&tags[..], serial, PacketWriteEndInfo::EndPage, 0)?;
        Ok(Self {
            encoder,
            packets,
            serial,
            delay,
            frame: [0; FRAME],
            used: 0,
            encoded: 0,
        })
    }

    pub(crate) fn write(&mut self, mut pcm: &[i16]) -> Result<()> {
        while !pcm.is_empty() {
            let n = pcm.len().min(FRAME - self.used);
            self.frame[self.used..self.used + n].copy_from_slice(&pcm[..n]);
            self.used += n;
            pcm = &pcm[n..];
            if self.used == FRAME {
                self.emit(None)?;
            }
        }
        Ok(())
    }

    fn emit(&mut self, end: Option<u64>) -> Result<()> {
        // Keep even one-byte DTX packets. Omitting them would shorten the track.
        let packet = self.encoder.encode_vec(&self.frame, 1275)?;
        self.used = 0;
        self.encoded += FRAME as u64;
        let boundary = if end.is_some() {
            PacketWriteEndInfo::EndStream
        } else if self.encoded.is_multiple_of((FRAME * PAGE_FRAMES) as u64) {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        self.packets.write_packet(
            packet,
            self.serial,
            boundary,
            end.unwrap_or(self.encoded) * SCALE,
        )?;
        if boundary != PacketWriteEndInfo::NormalPacket {
            self.packets.inner_mut().flush()?;
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        let end = self.encoded + (self.used + self.delay) as u64;
        while self.encoded + (FRAME as u64) < end {
            self.frame[self.used..].fill(0);
            self.emit(None)?;
        }
        self.frame[self.used..].fill(0);
        self.emit(Some(end))
    }
}

/// Look back at most two maximum-sized Ogg pages. A process killed mid-write
/// can leave a torn page. Only the last complete, CRC-checked page counts.
/// Our writer always puts whole packets on each page.
fn last_granule(file: &mut File, serial: u32) -> Result<u64> {
    const MAX_PAGE: u64 = 27 + 255 + 255 * 255;
    let size = file.metadata()?.len();
    let mut tail = vec![0; size.min(2 * MAX_PAGE) as usize];
    file.seek(SeekFrom::Start(size - tail.len() as u64))?;
    file.read_exact(&mut tail)?;

    for (offset, _) in tail
        .windows(4)
        .enumerate()
        .rev()
        .filter(|(_, s)| *s == b"OggS")
    {
        let mut page = PacketReader::new(Cursor::new(&tail[offset..]));
        page.seek_bytes(SeekFrom::Start(0))?;
        if let Ok(Some(packet)) = page.read_packet() {
            if packet.stream_serial() == serial && packet.absgp_page() > 0 {
                return Ok(packet.absgp_page());
            }
        }
    }
    anyhow::bail!("no complete Opus audio page")
}

pub(crate) struct Reader {
    packets: PacketReader<BufReader<File>>,
    decoder: Decoder,
    serial: u32,
    length: u64,
    remaining: u64,
    skip: usize,
    frame: [i16; FRAME],
    pos: usize,
}

impl Reader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut packets = PacketReader::new(BufReader::new(&mut file));
        let head = packets.read_packet_expected()?;
        let serial = head.stream_serial();
        let data = &head.data;
        ensure!(
            head.first_in_stream()
                && data.len() == 19
                && data.starts_with(b"OpusHead\x01\x01")
                && data[16..] == [0, 0, 0],
            "unsupported Opus recording"
        );
        let pre_skip = u64::from(u16::from_le_bytes([data[10], data[11]]));
        let tags = packets.read_packet_expected()?;
        ensure!(
            tags.stream_serial() == serial && tags.data.starts_with(b"OpusTags"),
            "missing Opus tags"
        );
        let audio_start = packets.into_inner().stream_position()?;
        let end = last_granule(&mut file, serial)?;
        ensure!(
            end >= pre_skip && end.is_multiple_of(SCALE) && pre_skip.is_multiple_of(SCALE),
            "invalid Opus timeline"
        );
        let length = (end - pre_skip) / SCALE;
        let mut packets = PacketReader::new(BufReader::new(file));
        packets.seek_bytes(SeekFrom::Start(audio_start))?;
        Ok(Self {
            packets,
            decoder: Decoder::new(SAMPLE_RATE, Channels::Mono)?,
            serial,
            length,
            remaining: length,
            skip: (pre_skip / SCALE) as usize,
            frame: [0; FRAME],
            pos: FRAME,
        })
    }

    pub(crate) fn len_samples(&self) -> u64 {
        self.length
    }

    pub(crate) fn read_chunk(&mut self, max_samples: usize) -> Result<Vec<i16>> {
        let count = self.remaining.min(max_samples as u64) as usize;
        let mut out = Vec::with_capacity(count.min(SAMPLE_RATE as usize * 60));
        while out.len() < count {
            if self.pos == FRAME {
                let packet = self
                    .packets
                    .read_packet_expected()
                    .context("incomplete Opus recording")?;
                ensure!(
                    packet.stream_serial() == self.serial && !packet.data.is_empty(),
                    "unexpected Opus packet"
                );
                let n = self.decoder.decode(&packet.data, &mut self.frame, false)?;
                ensure!(n == FRAME, "unexpected Opus frame size");
                self.pos = self.skip.min(n);
                self.skip -= self.pos;
            }
            let n = (FRAME - self.pos).min(count - out.len());
            out.extend_from_slice(&self.frame[self.pos..self.pos + n]);
            self.pos += n;
        }
        self.remaining -= count as u64;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn pre_skip_and_final_trim_preserve_lengths_across_frame_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        for n in [1, 215, 216, 217, 319, 320, 321, 15_999, 16_000, 16_001] {
            let path = dir.path().join(format!("{n}.opus"));
            let mut writer = Writer::create(&path).unwrap();
            for part in vec![0; n].chunks(113) {
                writer.write(part).unwrap();
            }
            writer.finish().unwrap();
            let mut reader = Reader::open(&path).unwrap();
            assert_eq!(reader.len_samples(), n as u64);
            assert_eq!(reader.read_chunk(n + 10).unwrap().len(), n);
            assert!(reader.read_chunk(1).unwrap().is_empty());
        }
    }

    #[test]
    fn interrupted_recording_keeps_complete_pages_even_with_a_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.opus");
        let mut writer = Writer::create(&path).unwrap();
        let delay = writer.delay;
        writer.write(&[0; 32000]).unwrap();
        let prefix = std::fs::metadata(&path).unwrap().len();
        writer.write(&[0; 1000]).unwrap();
        writer.finish().unwrap();
        assert!(Writer::create(&path).is_err());
        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 3).unwrap();
        for size in [file.metadata().unwrap().len(), prefix] {
            file.set_len(size).unwrap();
            let mut reader = Reader::open(&path).unwrap();
            assert_eq!(reader.read_chunk(40000).unwrap().len(), 32000 - delay);
            assert!(reader.read_chunk(1).unwrap().is_empty());
        }
    }
}
