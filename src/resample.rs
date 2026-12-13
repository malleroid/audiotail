//! Sample-rate conversion for a mono f32 stream.
//!
//! Each output sample is the input convolved with a Blackman-windowed sinc low-pass, centered
//! on the output sample's position between input samples (band-limited interpolation). The
//! filter's coefficients for a fractional position are interpolated linearly between
//! `PHASES` precomputed positions per input sample.
//!
//! The Blackman window keeps the stopband at about −75 dB or lower. The last `taps / 2`
//! input samples are held back as look-ahead; they come out with the next call.

use std::f64::consts::PI;

/// Where the filter's cutoff (−6 dB) sits, as a fraction of the lower Nyquist frequency.
const CUTOFF: f64 = 0.925;
/// Width of the transition band, as a fraction of the lower Nyquist frequency. With the
/// cutoff above, the passband ends at 0.85 and the stopband starts at 1.0 (the Nyquist).
const TRANSITION: f64 = 0.15;
/// Transition width of a Blackman-windowed sinc, in units of `fs / taps`.
const BLACKMAN_TRANSITION: f64 = 5.5;
/// Precomputed filter positions per input sample.
const PHASES: usize = 256;

pub struct Resampler {
    input_rate: u32,
    kind: Kind,
}

enum Kind {
    Passthrough,
    Convert(Converter),
}

struct Converter {
    /// `PHASES + 1` rows of `taps` coefficients; row `p` is the filter for an output that
    /// lies `p / PHASES` of an input sample past the window's center.
    table: Vec<f32>,
    taps: usize,
    /// `input_rate / output_rate` reduced: output `k` sits at input position
    /// `base + k * step_num / step_den`.
    step_num: u64,
    step_den: u64,
    base: u64,
    k: u64,
    /// Input samples, preceded by `taps / 2` zeros so that output 0 lines up with input 0.
    /// `history[0]` is padded position `history_start`.
    history: Vec<f32>,
    history_start: u64,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        assert!(
            input_rate > 0 && output_rate > 0,
            "sample rates must be positive"
        );
        let kind = if input_rate == output_rate {
            Kind::Passthrough
        } else {
            Kind::Convert(Converter::new(input_rate, output_rate))
        };
        Self { input_rate, kind }
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Converts the next part of the stream and appends the result to `out`. Feeding a
    /// stream in pieces gives the same samples as feeding it at once. Non-finite input
    /// samples are treated as silence.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        match &mut self.kind {
            Kind::Passthrough => out.extend(input.iter().map(|&s| finite_or_zero(s))),
            Kind::Convert(converter) => converter.process(input, out),
        }
    }
}

impl Converter {
    fn new(input_rate: u32, output_rate: u32) -> Self {
        let lower_nyquist = f64::from(input_rate.min(output_rate)) / 2.0;
        let fs = f64::from(input_rate);
        let cutoff = CUTOFF * lower_nyquist / fs;
        let transition = TRANSITION * lower_nyquist / fs;
        // Odd, so that a whole-sample position has a center tap.
        let taps = ((BLACKMAN_TRANSITION / transition).ceil() as usize) | 1;
        let table = (0..=PHASES)
            .flat_map(|p| lowpass(taps, cutoff, p as f64 / PHASES as f64))
            .collect();

        let divisor = gcd(u64::from(input_rate), u64::from(output_rate));
        Self {
            table,
            taps,
            step_num: u64::from(input_rate) / divisor,
            step_den: u64::from(output_rate) / divisor,
            base: 0,
            k: 0,
            history: vec![0.0; taps / 2],
            history_start: 0,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.history
            .extend(input.iter().map(|&s| finite_or_zero(s)));
        let history_end = self.history_start + self.history.len() as u64;
        let taps = self.taps as u64;

        loop {
            let offset = self.k * self.step_num;
            let index = self.base + offset / self.step_den;
            // The window for `index` covers padded positions `index..index + taps`.
            if index + taps > history_end {
                break;
            }
            let window = &self.history[(index - self.history_start) as usize..][..self.taps];
            let position = (offset % self.step_den) as f64 / self.step_den as f64 * PHASES as f64;
            let phase = position as usize;
            let weight = (position - phase as f64) as f32;
            let y0 = dot(window, self.row(phase));
            let sample = if weight == 0.0 {
                y0
            } else {
                y0 + weight * (dot(window, self.row(phase + 1)) - y0)
            };
            out.push(sample);

            self.k += 1;
            if self.k == self.step_den {
                self.k = 0;
                self.base += self.step_num;
            }
        }

        let next_index = self.base + self.k * self.step_num / self.step_den;
        let consumed = (next_index - self.history_start) as usize;
        self.history.drain(..consumed);
        self.history_start = next_index;
    }

    fn row(&self, phase: usize) -> &[f32] {
        &self.table[phase * self.taps..][..self.taps]
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, h)| x * h).sum()
}

/// A Blackman-windowed sinc low-pass of odd length `len` with cutoff `cutoff` (in cycles per
/// sample), for an output `shift` (0..=1) of a sample past the center tap. Normalized to unity
/// gain at DC.
fn lowpass(len: usize, cutoff: f64, shift: f64) -> Vec<f32> {
    let center = (len / 2) as f64;
    // Wide enough that the window stays within its support for every shift.
    let half_width = center + 1.0;
    let taps: Vec<f64> = (0..len)
        .map(|n| {
            let t = n as f64 - center - shift;
            let sinc = if t == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * t).sin() / (PI * t)
            };
            let x = PI * t / half_width;
            let window = 0.42 + 0.5 * x.cos() + 0.08 * (2.0 * x).cos();
            sinc * window
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|&h| (h / sum) as f32).collect()
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn finite_or_zero(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resample_all(input_rate: u32, output_rate: u32, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        Resampler::new(input_rate, output_rate).process(input, &mut out);
        out
    }

    fn sine(rate: u32, freq: f64, seconds: f64) -> Vec<f32> {
        let len = (f64::from(rate) * seconds) as usize;
        (0..len)
            .map(|n| (2.0 * PI * freq * n as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    /// Output amplitude of a 0.5-amplitude sine, relative to the input, in dB. Skips the
    /// first and last 0.1 s so that the filter's start-up does not count.
    fn gain_db(input_rate: u32, output_rate: u32, freq: f64) -> f64 {
        let out = resample_all(input_rate, output_rate, &sine(input_rate, freq, 1.0));
        let skip = output_rate as usize / 10;
        let steady = &out[skip..out.len() - skip];
        let rms = (steady.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / steady.len() as f64)
            .sqrt();
        20.0 * (rms * 2.0_f64.sqrt() / 0.5).log10()
    }

    /// Everything in `out` but a sine at `freq` (aliases, interpolation images), relative to
    /// that sine, in dB. Skips the first and last 0.1 s.
    fn residual_db(out: &[f32], output_rate: u32, freq: f64) -> f64 {
        let skip = output_rate as usize / 10;
        let steady = &out[skip..out.len() - skip];
        let wave =
            |i: usize| (2.0 * PI * freq * (i + skip) as f64 / f64::from(output_rate)).sin_cos();
        // Least-squares fit of a sine and a cosine at `freq`.
        let (mut s, mut c, mut ss, mut cc, mut sc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, &v) in steady.iter().enumerate() {
            let (sn, cs) = wave(i);
            s += f64::from(v) * sn;
            c += f64::from(v) * cs;
            ss += sn * sn;
            cc += cs * cs;
            sc += sn * cs;
        }
        let det = ss * cc - sc * sc;
        let (a, b) = ((s * cc - c * sc) / det, (c * ss - s * sc) / det);
        let residual = steady
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let (sn, cs) = wave(i);
                (f64::from(v) - a * sn - b * cs).powi(2)
            })
            .sum::<f64>()
            / steady.len() as f64;
        10.0 * (residual / ((a * a + b * b) / 2.0)).log10()
    }

    #[test]
    fn output_length_follows_the_ratio() {
        for (input_rate, output_rate) in [(48_000, 16_000), (44_100, 16_000), (16_000, 48_000)] {
            let input = vec![0.0; input_rate as usize];
            let out = resample_all(input_rate, output_rate, &input);
            let expected = output_rate as usize;
            // Half a filter length of input (under 2.5 ms at these rates) is held back.
            let held_back = output_rate as usize / 400;
            assert!(
                out.len() <= expected && out.len() + held_back >= expected,
                "{input_rate} -> {output_rate}: {} samples",
                out.len()
            );
        }
    }

    /// Output sample `k` sits at input time `k * input_rate / output_rate`: an impulse comes
    /// out centered there, with no delay.
    #[test]
    fn output_is_aligned_with_the_input() {
        for (input_rate, output_rate, at, expected) in [
            (48_000, 16_000, 1_500, 500),
            (16_000, 48_000, 1_500, 4_500),
            (44_100, 16_000, 1_500, 544),
        ] {
            let mut input = vec![0.0; input_rate as usize / 2];
            input[at] = 1.0;
            let out = resample_all(input_rate, output_rate, &input);
            let peak = (0..out.len())
                .max_by(|&a, &b| out[a].total_cmp(&out[b]))
                .unwrap();
            assert_eq!(peak, expected, "{input_rate} -> {output_rate}");
        }
    }

    #[test]
    fn pieces_give_the_same_samples_as_one_call() {
        for (input_rate, output_rate) in [
            (48_000, 16_000),
            (44_100, 16_000),
            (16_000, 48_000),
            (192_000, 8_000),
            (8_000, 192_000),
            (44_100, 191_993),
        ] {
            let input = sine(input_rate, 440.0, 0.25);
            let whole = resample_all(input_rate, output_rate, &input);
            for piece in [1, 7, 512, 4096] {
                let mut resampler = Resampler::new(input_rate, output_rate);
                let mut pieces = Vec::new();
                for chunk in input.chunks(piece) {
                    resampler.process(chunk, &mut pieces);
                    resampler.process(&[], &mut pieces);
                }
                assert_eq!(
                    pieces, whole,
                    "{input_rate} -> {output_rate}, pieces of {piece}"
                );
            }
        }
    }

    #[test]
    fn dc_is_kept() {
        for (input_rate, output_rate) in [(48_000, 16_000), (44_100, 16_000)] {
            let out = resample_all(input_rate, output_rate, &vec![0.25; input_rate as usize]);
            let skip = output_rate as usize / 10;
            for &s in &out[skip..] {
                assert!(
                    (s - 0.25).abs() < 1e-5,
                    "{input_rate} -> {output_rate}: {s}"
                );
            }
        }
    }

    /// Passband: within ±0.05 dB from 100 Hz to 6 kHz (the passband ends at 6.8 kHz for a
    /// 16 kHz output).
    #[test]
    fn passband_is_flat() {
        for input_rate in [48_000, 44_100] {
            for freq in [100.0, 1_000.0, 3_000.0, 6_000.0] {
                let gain = gain_db(input_rate, 16_000, freq);
                assert!(gain.abs() < 0.05, "{input_rate}: {freq} Hz at {gain:.3} dB");
            }
        }
    }

    /// Stopband: tones above the 8 kHz output Nyquist would alias; they must come out at
    /// −72 dB or lower, including the window's first sidelobe just past 8 kHz.
    #[test]
    fn stopband_is_attenuated() {
        for input_rate in [48_000, 44_100] {
            let sweep = (0..=12).map(|i| 8_050.0 + 50.0 * f64::from(i));
            for freq in sweep.chain([9_000.0, 12_000.0, 20_000.0]) {
                let gain = gain_db(input_rate, 16_000, freq);
                assert!(gain < -72.0, "{input_rate}: {freq} Hz at {gain:.1} dB");
            }
        }
    }

    /// Everything but the tone itself (aliases, interpolation images) stays below −100 dB
    /// relative to the tone, also when output samples fall between input samples, when
    /// upsampling, and at the extremes of the allowed rates.
    #[test]
    fn passband_tone_comes_out_clean() {
        for (input_rate, output_rate, freq) in [
            (48_000, 16_000, 1_000.0),
            (48_000, 16_000, 5_000.0),
            (44_100, 16_000, 1_000.0),
            (44_100, 16_000, 5_000.0),
            (16_000, 48_000, 6_000.0),
            (192_000, 8_000, 3_000.0),
            (8_000, 192_000, 3_300.0),
        ] {
            let out = resample_all(input_rate, output_rate, &sine(input_rate, freq, 1.0));
            let db = residual_db(&out, output_rate, freq);
            assert!(
                db < -100.0,
                "{input_rate} -> {output_rate}: {freq} Hz residual at {db:.1} dB"
            );
        }
    }

    #[test]
    fn same_rate_passes_through() {
        let input = sine(48_000, 440.0, 0.1);
        assert_eq!(resample_all(48_000, 48_000, &input), input);
    }

    #[test]
    fn silence_stays_silent() {
        let out = resample_all(44_100, 16_000, &[0.0; 10_000]);
        assert!(out.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn non_finite_input_is_treated_as_silence() {
        let input = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY].repeat(5_000);
        for output_rate in [16_000, 48_000] {
            let out = resample_all(48_000, output_rate, &input);
            assert!(!out.is_empty());
            assert!(out.iter().all(|&s| s == 0.0));
        }
    }

    #[test]
    fn out_of_range_input_does_not_panic() {
        let input: Vec<f32> = (0..10_000)
            .map(|n| if n % 2 == 0 { 4.0 } else { -4.0 })
            .collect();
        let out = resample_all(44_100, 16_000, &input);
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn input_rate_is_reported() {
        assert_eq!(Resampler::new(44_100, 16_000).input_rate(), 44_100);
    }
}
