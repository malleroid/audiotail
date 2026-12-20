//! Mixes the microphone into the apps' audio: both are added at their own level (the
//! microphone after `--mic-gain`), and a peak limiter on the sum keeps it below clipping. The
//! limiter only acts when the sum gets close to full scale, so normal levels pass unchanged.

/// The highest peak the limiter lets through: -1 dBFS.
pub const CEILING: f32 = 0.891_250_9;
/// How fast the limiter's gain returns to 1 after a peak, in seconds (to about 63 %).
const RELEASE_SECONDS: f64 = 0.1;

pub struct Mixer {
    mic_gain: f32,
    gain: f32,
    release: f32,
}

/// A level change of `db` decibels as a factor.
pub fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

impl Mixer {
    /// A mixer for audio at `sample_rate`, raising the microphone by `mic_gain_db`.
    pub fn new(sample_rate: f64, mic_gain_db: f32) -> Self {
        Self {
            mic_gain: gain(mic_gain_db),
            gain: 1.0,
            release: (-1.0 / (RELEASE_SECONDS * sample_rate)).exp() as f32,
        }
    }

    /// Appends `app + mic × gain`, limited, to `out`. Both inputs have the same length.
    pub fn mix(&mut self, app: &[f32], mic: &[f32], out: &mut Vec<f32>) {
        debug_assert_eq!(app.len(), mic.len());
        out.reserve(app.len());
        for (&a, &m) in app.iter().zip(mic) {
            let a = if a.is_finite() { a } else { 0.0 };
            let m = if m.is_finite() { m } else { 0.0 };
            out.push(self.limit(a + m * self.mic_gain));
        }
    }

    /// A peak limiter without look-ahead: the gain drops at once to keep the sample at the
    /// ceiling, and recovers smoothly afterwards.
    fn limit(&mut self, x: f32) -> f32 {
        self.gain = 1.0 - (1.0 - self.gain) * self.release;
        let peak = x.abs() * self.gain;
        if peak > CEILING {
            self.gain = CEILING / x.abs();
        }
        x * self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn mix(mixer: &mut Mixer, app: &[f32], mic: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        mixer.mix(app, mic, &mut out);
        out
    }

    #[test]
    fn quiet_sources_are_simply_added() {
        let mut mixer = Mixer::new(RATE, 0.0);
        let out = mix(&mut mixer, &[0.1, -0.2, 0.3], &[0.05, 0.05, -0.1]);
        let expected = [0.15, -0.15, 0.2];
        for (o, e) in out.iter().zip(expected) {
            assert!((o - e).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn mic_gain_is_in_decibels() {
        let mut up = Mixer::new(RATE, 20.0);
        assert!((mix(&mut up, &[0.0], &[0.01])[0] - 0.1).abs() < 1e-6);
        let mut down = Mixer::new(RATE, -6.0);
        assert!((mix(&mut down, &[0.0], &[0.2])[0] - 0.1002).abs() < 1e-3);
    }

    #[test]
    fn the_sum_never_goes_over_the_ceiling() {
        let mut mixer = Mixer::new(RATE, 0.0);
        let n = 48_000;
        let app: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.9).collect();
        let mic: Vec<f32> = (0..n).map(|i| (i as f32 * 0.13).sin() * 0.8).collect();
        let out = mix(&mut mixer, &app, &mic);
        let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak <= CEILING + 1e-6, "{peak}");
        assert!(peak > CEILING - 0.01, "{peak}");
    }

    #[test]
    fn the_gain_recovers_after_a_peak() {
        let mut mixer = Mixer::new(RATE, 0.0);
        mix(&mut mixer, &[1.0], &[1.0]);
        // Right after the peak, quiet audio is still turned down...
        let just_after = mix(&mut mixer, &[0.1], &[0.0])[0];
        assert!(just_after < 0.05, "{just_after}");
        // ...and after a second it is back to its own level.
        let quiet = vec![0.1; 48_000];
        let out = mix(&mut mixer, &quiet, &vec![0.0; 48_000]);
        assert!(
            (out.last().unwrap() - 0.1).abs() < 1e-4,
            "{}",
            out.last().unwrap()
        );
    }

    #[test]
    fn non_finite_input_is_treated_as_silence() {
        let mut mixer = Mixer::new(RATE, 0.0);
        let out = mix(&mut mixer, &[f32::NAN, 0.1], &[0.1, f32::INFINITY]);
        assert!((out[0] - 0.1).abs() < 1e-6, "{out:?}");
        assert!((out[1] - 0.1).abs() < 1e-6, "{out:?}");
    }
}
