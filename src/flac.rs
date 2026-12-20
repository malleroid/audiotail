//! FLAC (16-bit, mono or stereo) encoded frame by frame as the audio arrives. Like the WAV header, the
//! STREAMINFO block is rewritten every few seconds and at the end, so a file cut off by a
//! crash or `kill -9` still plays up to the last complete frame.
//!
//! A VORBIS_COMMENT block after STREAMINFO names the software and, once the first sample
//! arrives, the start time (`DATE=`, RFC 3339 in local time). Room for the start time is
//! reserved at the start, so the metadata never changes size.

use std::io::{self, Seek, SeekFrom, Write};

use crate::clock::RFC3339_LEN;

use flacenc::{
    bitsink::MemSink,
    component::{BitRepr, StreamInfo},
    config,
    error::{Verified, Verify},
    source::{Context, Fill, FrameBuf},
};

const BITS_PER_SAMPLE: usize = 16;
/// The highest rate the encoder accepts.
pub const MAX_SAMPLE_RATE: u32 = 96_000;
/// Where STREAMINFO starts: after `fLaC` and the 4-byte metadata block header.
const STREAM_INFO_OFFSET: u64 = 8;
const STREAM_INFO_LEN: u8 = 34;
const VENDOR: &str = concat!("audiotail ", env!("CARGO_PKG_VERSION"));
const DATE_KEY: &str = "DATE=";
/// Where the start time goes: after STREAMINFO, the VORBIS_COMMENT block's header, the vendor
/// string with its length, the comment count, the comment's length and `DATE=`.
const DATE_OFFSET: u64 =
    STREAM_INFO_OFFSET + STREAM_INFO_LEN as u64 + 4 + 4 + VENDOR.len() as u64 + 4 + 4 + 5;
/// How much audio, in seconds, may be written before STREAMINFO is rewritten.
const HEADER_UPDATE_SECONDS: usize = 2;

pub struct FlacWriter<W> {
    inner: W,
    config: Verified<config::Encoder>,
    /// Rate, channels and bit depth; the rest is filled in when STREAMINFO is written.
    base_info: StreamInfo,
    sample_rate: usize,
    channels: usize,
    /// Frames per block.
    block_size: usize,
    /// Samples waiting for a full block, interleaved.
    pending: Vec<i32>,
    framebuf: FrameBuf,
    context: Context,
    frames: usize,
    /// Samples per channel written in frames.
    total_samples: usize,
    /// Smallest and largest frame written, in bytes.
    frame_sizes: Option<(usize, usize)>,
    /// Samples per channel written since STREAMINFO was last rewritten.
    since_header_update: usize,
    bytes: MemSink<u8>,
}

/// The last metadata block: VORBIS_COMMENT with the vendor string and a `DATE=` comment whose
/// value is blank until [`FlacWriter::set_started`].
fn vorbis_comment() -> Vec<u8> {
    let comment_len = DATE_KEY.len() + RFC3339_LEN;
    let mut body = Vec::new();
    // Vorbis comment lengths are little-endian, unlike the rest of FLAC.
    body.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
    body.extend_from_slice(VENDOR.as_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&(comment_len as u32).to_le_bytes());
    body.extend_from_slice(DATE_KEY.as_bytes());
    body.resize(body.len() + RFC3339_LEN, b' ');
    let len = body.len() as u32;
    // The last-block flag, type 4 (VORBIS_COMMENT), and a 24-bit big-endian length.
    let mut block = vec![0x84, (len >> 16) as u8, (len >> 8) as u8, len as u8];
    block.extend(body);
    block
}

fn encode_error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("FLAC encoding failed: {e}"))
}

impl<W: Write + Seek> FlacWriter<W> {
    /// Writes the stream marker and a STREAMINFO block with zero lengths.
    pub fn new(inner: W, sample_rate: u32, channels: u16) -> io::Result<Self> {
        let channels = usize::from(channels);
        let config = config::Encoder::default()
            .into_verified()
            .map_err(|(_, e)| encode_error(e))?;
        let block_size = config.block_size;
        let sample_rate = sample_rate as usize;
        let base_info =
            StreamInfo::new(sample_rate, channels, BITS_PER_SAMPLE).map_err(encode_error)?;
        let framebuf = FrameBuf::with_size(channels, block_size).map_err(encode_error)?;
        let mut writer = Self {
            inner,
            config,
            base_info,
            sample_rate,
            channels,
            block_size,
            pending: Vec::with_capacity(block_size * channels),
            framebuf,
            context: Context::new(BITS_PER_SAMPLE, channels),
            frames: 0,
            total_samples: 0,
            frame_sizes: None,
            since_header_update: 0,
            bytes: MemSink::new(),
        };
        writer.inner.write_all(b"fLaC")?;
        // STREAMINFO, not the last block.
        writer.inner.write_all(&[0, 0, 0, STREAM_INFO_LEN])?;
        let info = writer.stream_info(false)?;
        writer.inner.write_all(&info)?;
        writer.inner.write_all(&vorbis_comment())?;
        Ok(writer)
    }

    /// Appends samples, interleaved when there are two channels; every full block becomes a
    /// frame in the file.
    pub fn write(&mut self, samples: &[i16]) -> io::Result<()> {
        debug_assert_eq!(samples.len() % self.channels, 0);
        let block_len = self.block_size * self.channels;
        let mut rest = samples;
        while !rest.is_empty() {
            let take = rest.len().min(block_len - self.pending.len());
            self.pending
                .extend(rest[..take].iter().map(|&s| i32::from(s)));
            rest = &rest[take..];
            if self.pending.len() == block_len {
                self.write_frame()?;
            }
        }
        if self.since_header_update >= self.sample_rate * HEADER_UPDATE_SECONDS {
            self.update_header(false)?;
        }
        Ok(())
    }

    /// Writes the start time (RFC 3339, [`RFC3339_LEN`] bytes) into the room kept for it.
    pub fn set_started(&mut self, rfc3339: &str) -> io::Result<()> {
        let mut text = rfc3339.as_bytes().to_vec();
        text.resize(RFC3339_LEN, b' ');
        self.inner.seek(SeekFrom::Start(DATE_OFFSET))?;
        self.inner.write_all(&text)?;
        self.inner.seek(SeekFrom::End(0))?;
        Ok(())
    }

    /// Writes the samples left over as a last, shorter frame, and the final STREAMINFO with
    /// the MD5 of all samples. Then flushes.
    pub fn finish(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            self.write_frame()?;
        }
        self.update_header(true)?;
        self.inner.flush()
    }

    fn write_frame(&mut self) -> io::Result<()> {
        (&mut self.framebuf, &mut self.context)
            .fill_interleaved(&self.pending)
            .map_err(encode_error)?;
        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &self.framebuf,
            self.frames,
            &self.base_info,
        )
        .map_err(encode_error)?;
        self.bytes.clear();
        frame.write(&mut self.bytes).map_err(encode_error)?;
        self.inner.write_all(self.bytes.as_slice())?;

        let size = self.bytes.as_slice().len();
        self.frame_sizes = Some(match self.frame_sizes {
            None => (size, size),
            Some((min, max)) => (min.min(size), max.max(size)),
        });
        self.frames += 1;
        let frames = self.pending.len() / self.channels;
        self.total_samples += frames;
        self.since_header_update += frames;
        self.pending.clear();
        Ok(())
    }

    /// STREAMINFO for the frames written so far. The MD5 is left zero ("not computed") until
    /// the end, as it cannot match a file that is still growing.
    fn stream_info(&mut self, with_md5: bool) -> io::Result<Vec<u8>> {
        let mut info = self.base_info.clone();
        // A fixed block size; the last frame may be shorter, as the reference encoder allows.
        info.set_block_sizes(self.block_size, self.block_size)
            .map_err(encode_error)?;
        let (min, max) = self.frame_sizes.unwrap_or((0, 0));
        info.set_frame_sizes(min, max).map_err(encode_error)?;
        info.set_total_samples(self.total_samples);
        if with_md5 {
            info.set_md5_digest(&self.context.md5_digest());
        }
        self.bytes.clear();
        info.write(&mut self.bytes).map_err(encode_error)?;
        Ok(self.bytes.as_slice().to_vec())
    }

    fn update_header(&mut self, with_md5: bool) -> io::Result<()> {
        let info = self.stream_info(with_md5)?;
        self.inner.seek(SeekFrom::Start(STREAM_INFO_OFFSET))?;
        self.inner.write_all(&info)?;
        self.inner.seek(SeekFrom::End(0))?;
        self.since_header_update = 0;
        Ok(())
    }

    #[cfg(test)]
    fn get_ref(&self) -> &W {
        &self.inner
    }

    #[cfg(test)]
    fn into_inner(self) -> W {
        self.inner
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A deterministic test signal: two tones and some pseudo-random noise.
    fn signal(len: usize) -> Vec<i16> {
        let mut seed = 0x1234_5678u32;
        (0..len)
            .map(|n| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = f64::from((seed >> 16) as i16) / 32768.0;
                let t = n as f64;
                let v = 0.4 * (t * 0.05).sin() + 0.2 * (t * 0.31).sin() + 0.05 * noise;
                (v * 32767.0).round() as i16
            })
            .collect()
    }

    fn encode(rate: u32, samples: &[i16], chunk: usize) -> Vec<u8> {
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), rate, 1).unwrap();
        for piece in samples.chunks(chunk) {
            w.write(piece).unwrap();
        }
        w.finish().unwrap();
        w.into_inner().into_inner()
    }

    /// Decodes with claxon (an independent decoder). Stops at the first error, as a file cut
    /// off mid-frame ends in one.
    fn decode(file: &[u8]) -> (claxon::metadata::StreamInfo, Vec<i16>) {
        let mut reader = claxon::FlacReader::new(Cursor::new(file)).unwrap();
        let info = reader.streaminfo();
        let mut samples = Vec::new();
        let mut blocks = reader.blocks();
        let mut buffer = Vec::new();
        while let Ok(Some(block)) = blocks.read_next_or_eof(std::mem::take(&mut buffer)) {
            assert_eq!(block.channels(), info.channels);
            // Interleaved again, as written.
            for i in 0..block.duration() {
                for ch in 0..block.channels() {
                    samples.push(block.sample(ch, i) as i16);
                }
            }
            buffer = block.into_buffer();
        }
        (info, samples)
    }

    #[test]
    fn stereo_decodes_to_the_same_interleaved_samples() {
        let left = signal(2 * 4096 + 300);
        // Unrelated to the left channel, as the apps and the microphone are.
        let right: Vec<i16> = signal(left.len() + 7)[7..].iter().map(|s| s / 3).collect();
        let samples: Vec<i16> = left
            .iter()
            .zip(&right)
            .flat_map(|(&l, &r)| [l, r])
            .collect();
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), 48_000, 2).unwrap();
        for piece in samples.chunks(320) {
            w.write(piece).unwrap();
        }
        w.finish().unwrap();
        let (info, decoded) = decode(&w.into_inner().into_inner());
        assert_eq!(info.channels, 2);
        assert_eq!(info.samples, Some(left.len() as u64));
        assert_eq!(decoded, samples);
    }

    #[test]
    fn decodes_to_the_same_samples() {
        for rate in [8_000, 16_000, 44_100, 48_000, MAX_SAMPLE_RATE] {
            // Not a multiple of the block size, so the last frame is shorter.
            let samples = signal(3 * 4096 + 1000);
            let (info, decoded) = decode(&encode(rate, &samples, 160));
            assert_eq!(info.sample_rate, rate);
            assert_eq!(info.channels, 1);
            assert_eq!(info.bits_per_sample, 16);
            assert_eq!(info.samples, Some(samples.len() as u64));
            assert_eq!(decoded, samples, "{rate}");
        }
    }

    #[test]
    fn the_start_time_is_a_date_comment() {
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        w.write(&signal(5000)).unwrap();
        w.set_started("2026-01-05T09:03:07.045+09:00").unwrap();
        w.write(&signal(100)).unwrap();
        w.finish().unwrap();
        let file = w.into_inner().into_inner();
        let reader = claxon::FlacReader::new(Cursor::new(&file)).unwrap();
        assert!(reader.vendor().unwrap().starts_with("audiotail "));
        let tags: Vec<(&str, &str)> = reader.tags().collect();
        assert_eq!(tags, [("DATE", "2026-01-05T09:03:07.045+09:00")]);
        let (info, decoded) = decode(&file);
        assert_eq!(info.samples, Some(5100));
        assert_eq!(decoded.len(), 5100);
    }

    #[test]
    fn full_scale_values_survive() {
        let samples = [i16::MIN, i16::MAX, 0, -1, 1, i16::MAX, i16::MIN];
        let (_, decoded) = decode(&encode(16_000, &samples, 3));
        assert_eq!(decoded, samples);
    }

    #[test]
    fn chunk_size_does_not_change_the_file() {
        let samples = signal(2 * 4096 + 17);
        let whole = encode(16_000, &samples, samples.len());
        assert_eq!(encode(16_000, &samples, 1), whole);
        assert_eq!(encode(16_000, &samples, 4096), whole);
        assert_eq!(encode(16_000, &samples, 5000), whole);
    }

    #[test]
    fn an_empty_recording_is_a_valid_file() {
        let (info, decoded) = decode(&encode(16_000, &[], 1));
        // claxon reads a zero count as "unknown".
        assert_eq!(info.samples, None);
        assert!(decoded.is_empty());
    }

    #[test]
    fn md5_is_set_only_at_the_end() {
        let samples = signal(5 * 16_000);
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        w.write(&samples).unwrap();
        let (info, _) = decode(w.get_ref().get_ref());
        assert_eq!(info.md5sum, [0; 16]);
        w.finish().unwrap();
        let (info, _) = decode(&w.into_inner().into_inner());
        assert_ne!(info.md5sum, [0; 16]);
    }

    #[test]
    fn stream_info_is_rewritten_every_two_seconds_of_audio() {
        let rate = 16_000;
        let samples = signal(10 * rate);
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), rate as u32, 1).unwrap();
        // Just under two seconds in whole blocks: STREAMINFO still says zero.
        let blocks_under_two_seconds = (2 * rate - 1) / 4096;
        w.write(&samples[..blocks_under_two_seconds * 4096])
            .unwrap();
        assert_eq!(decode(w.get_ref().get_ref()).0.samples, None);
        // The block that crosses two seconds triggers the rewrite.
        w.write(&samples[blocks_under_two_seconds * 4096..(blocks_under_two_seconds + 1) * 4096])
            .unwrap();
        let written = (blocks_under_two_seconds + 1) * 4096;
        assert_eq!(
            decode(w.get_ref().get_ref()).0.samples,
            Some(written as u64)
        );
    }

    #[test]
    fn a_file_cut_off_mid_frame_plays_up_to_the_last_full_frame() {
        let rate = 16_000;
        let samples = signal(6 * rate);
        let mut w = FlacWriter::new(Cursor::new(Vec::new()), rate as u32, 1).unwrap();
        // 20 blocks; STREAMINFO was last rewritten after the 20th.
        let counted = 20 * 4096;
        w.write(&samples[..counted]).unwrap();
        let counted_len = w.get_ref().get_ref().len();
        // Two more blocks, too few for another rewrite.
        w.write(&samples[counted..counted + 2 * 4096]).unwrap();
        // As after `kill -9` in the middle of writing the second of them: no finish.
        let mut file = w.get_ref().get_ref().clone();
        let first_extra_frame_end = {
            let mut probe = FlacWriter::new(Cursor::new(Vec::new()), rate as u32, 1).unwrap();
            probe.write(&samples[..counted + 4096]).unwrap();
            probe.get_ref().get_ref().len()
        };
        assert!(first_extra_frame_end > counted_len);
        file.truncate(first_extra_frame_end + 100);

        let (info, decoded) = decode(&file);
        assert_eq!(info.samples, Some(counted as u64));
        // The frame written after the last rewrite still decodes; the cut one does not.
        assert_eq!(decoded.len(), counted + 4096);
        assert_eq!(decoded, samples[..decoded.len()]);
    }
}
