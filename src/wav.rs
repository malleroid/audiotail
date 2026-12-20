//! WAV (RIFF, PCM 16-bit, mono or stereo) written as the audio arrives. The header carries the lengths,
//! so it is rewritten every few seconds and at the end: a file cut off by a crash or
//! `kill -9` still plays up to the last rewrite.

use std::io::{self, Seek, SeekFrom, Write};

const HEADER_LEN: u64 = 44;
const BYTES_PER_SAMPLE: u32 = 2;
/// The largest data chunk whose RIFF size (36 + data) still fits in 32 bits, in whole frames
/// of up to two channels.
pub const MAX_DATA_LEN: u32 = (u32::MAX - 36) / (2 * BYTES_PER_SAMPLE) * (2 * BYTES_PER_SAMPLE);
/// How much audio, in seconds, may be written before the header is rewritten.
const HEADER_UPDATE_SECONDS: u32 = 2;

/// The 44-byte header for `data_len` bytes of s16le at `sample_rate`, with `channels`
/// interleaved.
pub fn header(sample_rate: u32, channels: u16, data_len: u32) -> [u8; HEADER_LEN as usize] {
    let block_align = u32::from(channels) * BYTES_PER_SAMPLE;
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * block_align).to_le_bytes());
    h[32..34].copy_from_slice(&(block_align as u16).to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes()); // bits per sample
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_len.to_le_bytes());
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

    /// Writes the current lengths into the header, and flushes.
    pub fn finish(&mut self) -> io::Result<()> {
        self.update_header()?;
        self.inner.flush()
    }

    fn update_header(&mut self) -> io::Result<()> {
        self.inner.seek(SeekFrom::Start(4))?;
        self.inner.write_all(&(36 + self.data_len).to_le_bytes())?;
        self.inner.seek(SeekFrom::Start(40))?;
        self.inner.write_all(&self.data_len.to_le_bytes())?;
        self.inner
            .seek(SeekFrom::Start(HEADER_LEN + u64::from(self.data_len)))?;
        self.since_header_update = 0;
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

    fn lengths(file: &[u8]) -> (u32, u32) {
        (
            u32::from_le_bytes(file[4..8].try_into().unwrap()),
            u32::from_le_bytes(file[40..44].try_into().unwrap()),
        )
    }

    #[test]
    fn header_bytes_at_16k() {
        let expected: [u8; 44] = [
            b'R', b'I', b'F', b'F', 36, 0, 0, 0, b'W', b'A', b'V', b'E', //
            b'f', b'm', b't', b' ', 16, 0, 0, 0, 1, 0, 1, 0, //
            0x80, 0x3e, 0, 0, // 16000
            0x00, 0x7d, 0, 0, // 32000 bytes/s
            2, 0, 16, 0, //
            b'd', b'a', b't', b'a', 0, 0, 0, 0,
        ];
        assert_eq!(header(16_000, 1, 0), expected);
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
        assert_eq!(lengths(&h), (1036, 1000));
    }

    #[test]
    fn a_new_file_has_zero_lengths() {
        let w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(file, header(16_000, 1, 0));
    }

    #[test]
    fn lengths_are_rewritten_every_two_seconds_of_audio() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 8_000, 1).unwrap();
        // Just under two seconds: the header still says zero.
        w.write(&vec![1; 31_998]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (36, 0));
        w.write(&[2, 2]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (36 + 32_000, 32_000));
        // Writing continues after the samples, not over the header.
        w.write(&[3, 3]).unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(file.len(), 44 + 32_002);
        assert_eq!(file[44..46], [1, 1]);
        assert_eq!(file[44 + 32_000..], [3, 3]);
    }

    #[test]
    fn finish_rewrites_the_lengths() {
        let mut w = WavWriter::new(Cursor::new(Vec::new()), 16_000, 1).unwrap();
        w.write(&[1, 0, 2, 0, 3, 0]).unwrap();
        w.finish().unwrap();
        let file = w.into_inner().into_inner();
        assert_eq!(lengths(&file), (42, 6));
        assert_eq!(file[44..], [1, 0, 2, 0, 3, 0]);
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
        assert_eq!(w.inner.get_ref()[44..48], [1, 0, 2, 0]);
    }

    #[test]
    fn size_limit_keeps_the_riff_size_in_32_bits() {
        assert!(u64::from(MAX_DATA_LEN) + 36 <= u64::from(u32::MAX));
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
        assert_eq!(lengths(w.inner.get_ref()), (36, 0));
        w.write(&[2, 2, 2, 2]).unwrap();
        assert_eq!(lengths(w.inner.get_ref()), (36 + 64_000, 64_000));
    }
}
