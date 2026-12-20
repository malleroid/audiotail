//! Two tracks for the file of `--tee` with `--mic`: the apps on the left channel and the
//! microphone (after `--mic-gain`) on the right, each resampled on its own, so that who spoke
//! can be told apart later. There is no limiter: it exists for the sum, and each source alone
//! stays in range (what goes over full scale is clipped when written).

use crate::resample::Resampler;

pub struct Tracks {
    mic_gain: f32,
    app: Resampler,
    mic: Resampler,
    app_out: Vec<f32>,
    mic_out: Vec<f32>,
    /// The microphone after its gain, before resampling.
    mic_in: Vec<f32>,
}

impl Tracks {
    pub fn new(input_rate: u32, output_rate: u32, mic_gain_db: f32) -> Self {
        Self {
            mic_gain: crate::mix::gain(mic_gain_db),
            app: Resampler::new(input_rate, output_rate),
            mic: Resampler::new(input_rate, output_rate),
            app_out: Vec::new(),
            mic_out: Vec::new(),
            mic_in: Vec::new(),
        }
    }

    pub fn input_rate(&self) -> u32 {
        self.app.input_rate()
    }

    /// Appends the two tracks, interleaved, to `out`. `mic` is as long as `app`, or empty when
    /// the capture has no microphone at the moment; the right channel is then silent.
    pub fn process(&mut self, app: &[f32], mic: &[f32], out: &mut Vec<f32>) {
        self.mic_in.clear();
        if mic.is_empty() {
            self.mic_in.resize(app.len(), 0.0);
        } else {
            debug_assert_eq!(app.len(), mic.len());
            self.mic_in.extend(mic.iter().map(|&m| m * self.mic_gain));
        }
        self.app_out.clear();
        self.mic_out.clear();
        self.app.process(app, &mut self.app_out);
        self.mic.process(&self.mic_in, &mut self.mic_out);
        // Both resamplers see as many samples at the same ratio, so they keep the same count.
        debug_assert_eq!(self.app_out.len(), self.mic_out.len());
        out.reserve(2 * self.app_out.len());
        for (&a, &m) in self.app_out.iter().zip(&self.mic_out) {
            out.push(a);
            out.push(m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(tracks: &mut Tracks, app: &[f32], mic: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        tracks.process(app, mic, &mut out);
        out
    }

    #[test]
    fn apps_go_left_and_the_microphone_right_after_its_gain() {
        let mut tracks = Tracks::new(48_000, 48_000, 20.0);
        let out = process(&mut tracks, &[0.1, -0.2], &[0.01, 0.02]);
        let expected = [0.1, 0.1, -0.2, 0.2];
        assert_eq!(out.len(), expected.len());
        for (o, e) in out.iter().zip(expected) {
            assert!((o - e).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn missing_microphone_samples_are_silence() {
        let mut tracks = Tracks::new(48_000, 48_000, 0.0);
        assert_eq!(
            process(&mut tracks, &[0.5, 0.25], &[]),
            [0.5, 0.0, 0.25, 0.0]
        );
    }

    #[test]
    fn both_channels_are_resampled_alike() {
        let mut tracks = Tracks::new(48_000, 16_000, 0.0);
        let app = vec![0.25; 4800];
        let mut out = Vec::new();
        for piece in app.chunks(480) {
            tracks.process(piece, piece, &mut out);
        }
        assert_eq!(tracks.input_rate(), 48_000);
        assert_eq!(out.len() % 2, 0);
        // A steady level comes out the same on both channels once the filter has filled.
        let (left, right): (Vec<f32>, Vec<f32>) =
            out.chunks(2).map(|frame| (frame[0], frame[1])).unzip();
        assert_eq!(left, right);
        assert!((left.last().unwrap() - 0.25).abs() < 1e-3);
    }
}
