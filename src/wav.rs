//! WAV (RIFF, PCM 16-bit, mono or stereo) written as the audio arrives. The header carries
//! the lengths, so it is rewritten every few seconds and at the end: a file cut off by a crash
//! or `kill -9` still plays up to the last rewrite.
//!
//! A LIST/INFO chunk before the samples names the software (ISFT) and, once the first sample
//! arrives, the start time (ICRD, RFC 3339 in local time). Room for the start time is
//! reserved at the start, so the header never changes size.

use std::io::{self, Seek, SeekFrom, Write};

use crate::clock::RFC3339_LEN;

const BYTES_PER_SAMPLE: u32 = 2;
const SOFTWARE: &str = concat!("audiotail ", env!("CARGO_PKG_VERSION"));
/// INFO strings end in a NUL, and chunks have an even length.
const fn info_len(text_len: usize) -> usize {
    (text_len + 2) / 2 * 2
}
const ICRD_LEN: usize = info_len(RFC3339_LEN);
const ISFT_LEN: usize = info_len(SOFTWARE.len());
/// The content of the LIST chunk: `INFO`, then the two strings with their chunk headers.
const LIST_LEN: usize = 4 + 8 + ICRD_LEN + 8 + ISFT_LEN;
/// RIFF and WAVE (12), fmt (24), LIST (8 + its content), and the data chunk's header (8).
pub const HEADER_LEN: usize = 12 + 24 + 8 + LIST_LEN + 8;
/// Where the ICRD string starts.
const ICRD_OFFSET: u64 = 12 + 24 + 8 + 4 + 8;
/// Where the data chunk's length is.
const DATA_LEN_OFFSET: u64 = HEADER_LEN as u64 - 4;
/// The RIFF size without the data: everything after the RIFF size field up to the samples.
const RIFF_BASE: u32 = HEADER_LEN as u32 - 8;
/// The largest data chunk whose RIFF size still fits in 32 bits, in whole frames of up to two
/// channels.
pub const MAX_DATA_LEN: u32 =
    (u32::MAX - RIFF_BASE) / (2 * BYTES_PER_SAMPLE) * (2 * BYTES_PER_SAMPLE);
/// How much audio, in seconds, may be written before the header is rewritten.
const HEADER_UPDATE_SECONDS: u32 = 2;

/// The header for `data_len` bytes of s16le at `sample_rate`, with `channels` interleaved,
/// and the start time not yet set.
pub fn header(sample_rate: u32, channels: u16, data_len: u32) -> Vec<u8> {
    let block_align = u32::from(channels) * BYTES_PER_SAMPLE;
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(RIFF_BASE + data_len).to_le_bytes());
    h.extend_from_slice(b"WAVE");
    h.extend_from_slice(b"fmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&channels.to_le_bytes());
    h.extend_from_slice(&sample_rate.to_le_bytes());
    h.extend_from_slice(&(sample_rate * block_align).to_le_bytes());
    h.extend_from_slice(&(block_align as u16).to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    h.extend_from_slice(b"LIST");
    h.extend_from_slice(&(LIST_LEN as u32).to_le_bytes());
    h.extend_from_slice(b"INFO");
    h.extend_from_slice(b"ICRD");
    h.extend_from_slice(&(ICRD_LEN as u32).to_le_bytes());
    h.resize(h.len() + ICRD_LEN, 0);
    h.extend_from_slice(b"ISFT");
    h.extend_from_slice(&(ISFT_LEN as u32).to_le_bytes());
    h.extend_from_slice(SOFTWARE.as_bytes());
    h.resize(h.len() + ISFT_LEN - SOFTWARE.len(), 0);
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_len.to_le_bytes());
    debug_assert_eq!(h.len(), HEADER_LEN);
    h
}

pub struct WavWriter<W> {
    inner: W,
    /// Bytes per second.
    byte_rate: u32,
    data_len: u32,
    since_header_update: u32,
}

impl<W: Write + Seek> WavWriter<W> {
    /// Writes a header with zero lengths; samples follow with [`WavWriter::write`].
    pub fn new(mut inner: W, sample_rate: u32, channels: u16) -> io::Result<Self> {
        inner.write_all(&header(sample_rate, channels, 0))?;
        Ok(Self {
            inner,
            byte_rate: sample_rate * u32::from(channels) * BYTES_PER_SAMPLE,
            data_len: 0,
            since_header_update: 0,
        })
    }

    /// Appends s16le samples, interleaved when there are two channels. Returns `false` when
    /// the file reached the WAV size limit; then only the frames that fit were written.
    pub fn write(&mut self, data: &[u8]) -> io::Result<bool> {
        debug_assert_eq!(data.len() % BYTES_PER_SAMPLE as usize, 0);
        let room = (MAX_DATA_LEN - self.data_len) as usize;
        let len = data.len().min(room);
        self.inner.write_all(&data[..len])?;
        // `len` fits in u32: it is at most `room`.
        self.data_len += len as u32;
        self.since_header_update += len as u32;
        if self.since_header_update >= self.byte_rate * HEADER_UPDATE_SECONDS {
            self.update_header()?;
        }
        Ok(len == data.len())
    }

    /// Writes the start time (RFC 3339, [`RFC3339_LEN`] bytes) into the room kept for it.
    pub fn set_started(&mut self, rfc3339: &str) -> io::Result<()> {
        let mut text = rfc3339.as_bytes().to_vec();
        text.resize(ICRD_LEN, 0);
        self.inner.seek(SeekFrom::Start(ICRD_OFFSET))?;
        self.inner.write_all(&text)?;
        self.seek_to_end()
    }

    /// Writes the current lengths into the header, and flushes.
    pub fn finish(&mut self) -> io::Result<()> {
        self.update_header()?;
        self.inner.flush()
    }

    fn update_header(&mut self) -> io::Result<()> {
        self.inner.seek(SeekFrom::Start(4))?;
        self.inner
            .write_all(&(RIFF_BASE + self.data_len).to_le_bytes())?;
        self.inner.seek(SeekFrom::Start(DATA_LEN_OFFSET))?;
        self.inner.write_all(&self.data_len.to_le_bytes())?;
        self.seek_to_end()?;
        self.since_header_update = 0;
        Ok(())
    }

    fn seek_to_end(&mut self) -> io::Result<()> {
        self.inner.seek(SeekFrom::Start(
            HEADER_LEN as u64 + u64::from(self.data_len),
        ))?;
        Ok(())
    }

    #[cfg(test)]
    fn with_data_len(mut self, data_len: u32) -> Self {
        self.data_len = data_len;
        self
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

    const D: usize = HEADER_LEN;

    fn lengths(file: &[u8]) -> (u32, u32) {
        (
            u32::from_le_bytes(file[4..8].try_into().unwrap()),
            u32::from_le_bytes(file[D - 4..D].try_into().unwrap()),
        )
    }

    #[test]
    fn header_bytes_at_16k() {
        let h = header(16_000, 1, 0);
        let fmt: [u8; 36] = [
            b'R', b'I', b'F', b'F', 0, 0, 0, 0, b'W', b'A', b'V', b'E', //
            b'f', b'm', b't', b' ', 16, 0, 0, 0, 1, 0, 1, 0, //
            0x80, 0x3e, 0, 0, // 16000
            0x00, 0x7d, 0, 0, // 32000 bytes/s
            2, 0, 16, 0,
        ];
        assert_eq!(h[..4], fmt[..4]);
        assert_eq!(h[8..36], fmt[8..]);
        assert_eq!(&h[36..40], b"LIST");
        assert_eq!(&h[44..48], b"INFO");
        assert_eq!(&h[48..52], b"ICRD");
        assert_eq!(h[52..56], 30u32.to_le_bytes());
        assert_eq!(h[56..86], [0; 30]);
        assert_eq!(&h[86..90], b"ISFT");
        let software = &h[94..D - 8];
        assert!(software.starts_with(b"audiotail "), "{software:?}");
        assert_eq!(software.len() % 2, 0);
        assert_eq!(&h[D - 8..D - 4], b"data");
        assert_eq!(lengths(&h), (D as u32 - 8, 0));
    }

    #[test]
    fn players_read_the_list_chunk_as_a_whole() {
        // The RIFF chunk walk: each chunk's size leads to the next one.
        let h = header(16_000, 1, 0);
        let mut at = 12;
        let mut ids = Vec::new();
        while at < h.len() {
            ids.push(String::from_utf8(h[at..at + 4].to_vec()).unwrap());
            let size = u32::from_le_bytes(h[at + 4..at + 8].try_into().unwrap()) as usize;
            at += 8 + size + size % 2;
        }
        assert_eq!(ids, ["fmt ", "LIST", "data"]);
        assert_eq!(at, D);
    }

    #[test]
    fn header_rate_fields_follow_the_rate() {
        for (rate, rate_bytes, byte_rate_bytes) in [
            (8_000u32, [0x40, 0x1f, 0, 0], [0x80, 0x3e, 0, 0]),
            (44_100, [0x44, 0xac, 0, 0], [0x88, 0x58, 0x01, 0]),
            (48_000, [0x80, 0xbb, 0, 0], [0x00, 0x77, 0x01, 0]),
            (192_000, [0x00, 0xee, 0x02, 0], [0x00, 0xdc, 0x05, 0]),
        ] {
            let h = header(rate, 1, 0);
            assert_eq!(h[24..28], rate_bytes, "{rate}");
            assert_eq!(h[28..32], byte_rate_bytes, "{rate}");
        }
    }

    #[test]
    fn header_carries_the_lengths() {
        let h = header(16_000, 1, 1000);
        assert_eq!(lengths(&h), (D as u32 - 8 + 1000, 1000));
    }

    #[test]
    fn a_new_file_has_zero_lengths() {
        let w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(file, header(16_000, 1, 0));
    }

    #[test]
    fn the_start_time_goes_into_its_room() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        w.write(&[1, 0]).unwrap();
        w.set_started("2026-01-05T09:03:07.045+09:00").unwrap();
        w.write(&[2, 0]).unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(&file[56..85], b"2026-01-05T09:03:07.045+09:00");
        assert_eq!(file[85], 0);
        // The samples continue where they were.
        assert_eq!(file[D..], [1, 0, 2, 0]);
    }

    #[test]
    fn lengths_are_rewritten_every_two_seconds_of_audio() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 8_000, 1).unwrap();
        // Just under two seconds: the header still says zero.
        w.write(&vec![1; 31_998]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (D as u32 - 8, 0));
        w.write(&[2, 2]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (D as u32 - 8 + 32_000, 32_000));
        // Writing continues after the samples, not over the header.
        w.write(&[3, 3]).unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(file.len(), D + 32_002);
        assert_eq!(file[D..D + 2], [1, 1]);
        assert_eq!(file[D + 32_000..], [3, 3]);
    }

    #[test]
    fn finish_rewrites_the_lengths() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        w.write(&[1, 0, 2, 0, 3, 0]).unwrap();
        w.finish().unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(lengths(&file), (D as u32 - 8 + 6, 6));
        assert_eq!(file[D..], [1, 0, 2, 0, 3, 0]);
    }

    #[test]
    fn writing_stops_at_the_size_limit() {
        let w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        let mut w = w.with_data_len(MAX_DATA_LEN - 4);
        // The cursor stands right after the header; only the length bookkeeping is faked.
        assert!(!w.write(&[1, 0, 2, 0, 3, 0]).unwrap());
        assert_eq!(w.data_len, MAX_DATA_LEN);
        assert!(!w.write(&[4, 0]).unwrap());
        assert_eq!(w.data_len, MAX_DATA_LEN);
        assert_eq!(w.inner.get_ref()[D..D + 4], [1, 0, 2, 0]);
    }

    #[test]
    fn size_limit_keeps_the_riff_size_in_32_bits() {
        assert!(u64::from(MAX_DATA_LEN) + u64::from(RIFF_BASE) <= u64::from(u32::MAX));
        assert_eq!(MAX_DATA_LEN % 4, 0);
    }

    #[test]
    fn stereo_header_doubles_the_byte_rate_and_block_align() {
        let h = header(48_000, 2, 0);
        assert_eq!(h[22..24], [2, 0]);
        assert_eq!(h[28..32], 192_000u32.to_le_bytes());
        assert_eq!(h[32..34], [4, 0]);
        assert_eq!(h[34..36], [16, 0]);
    }

    #[test]
    fn stereo_lengths_are_rewritten_every_two_seconds_of_audio() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 8_000, 2).unwrap();
        w.write(&vec![1; 63_996]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (D as u32 - 8, 0));
        w.write(&[2, 2, 2, 2]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (D as u32 - 8 + 64_000, 64_000));
    }
}
