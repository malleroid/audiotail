/// Bytes in one s16le sample.
pub const BYTES_PER_SAMPLE: usize = 2;

/// A sample in -1.0..=1.0 as signed 16-bit; out-of-range values are clamped.
pub fn to_s16(sample: f32) -> i16 {
    // NaN clamps to NaN, and `as` turns NaN into 0.
    (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
}

/// Appends `samples` to `out` as signed 16-bit little-endian PCM.
pub fn append_s16le(samples: &[f32], out: &mut Vec<u8>) {
    out.reserve(samples.len() * 2);
    for &sample in samples {
        out.extend_from_slice(&to_s16(sample).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::append_s16le;

    fn convert(samples: &[f32]) -> Vec<i16> {
        let mut out = Vec::new();
        append_s16le(samples, &mut out);
        let (pairs, rest) = out.as_chunks::<2>();
        assert!(rest.is_empty());
        pairs.iter().map(|&b| i16::from_le_bytes(b)).collect()
    }

    #[test]
    fn full_scale_and_silence() {
        assert_eq!(convert(&[0.0, 1.0, -1.0]), [0, 32767, -32767]);
    }

    #[test]
    fn values_are_rounded() {
        assert_eq!(convert(&[0.5, -0.5]), [16384, -16384]);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        assert_eq!(convert(&[1.5, -2.0]), [32767, -32767]);
    }

    #[test]
    fn nan_becomes_silence() {
        assert_eq!(convert(&[f32::NAN]), [0]);
    }

    #[test]
    fn output_is_little_endian_and_appended() {
        let mut out = vec![0xaa];
        append_s16le(&[1.0], &mut out);
        assert_eq!(out, [0xaa, 0xff, 0x7f]);
    }
}
