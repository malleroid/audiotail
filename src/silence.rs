//! Spots a capture that stays digitally silent while the tapped processes play audio, which is
//! what a process tap does when the System Audio Recording permission is missing: no error, no
//! prompt, only zeros.

/// How long the capture must stay silent while the processes play before warning.
pub const SILENT_SECONDS: f64 = 3.0;

#[derive(Default)]
pub struct SilenceWatch {
    /// A non-zero sample has arrived, so the permission is there; never warn again.
    heard: bool,
    warned: bool,
    silent_seconds: f64,
}

impl SilenceWatch {
    /// Feeds a captured chunk. `playing` tells whether any tapped process is playing audio.
    /// Returns true once, when the capture has been all zeros for `SILENT_SECONDS` of
    /// playback and nothing has been heard since the start.
    pub fn observe(&mut self, chunk: &[f32], sample_rate: f64, playing: bool) -> bool {
        if self.heard || self.warned {
            return false;
        }
        if chunk.iter().any(|&s| s != 0.0) {
            self.heard = true;
            return false;
        }
        if !playing {
            self.silent_seconds = 0.0;
            return false;
        }
        self.silent_seconds += chunk.len() as f64 / sample_rate;
        if self.silent_seconds >= SILENT_SECONDS {
            self.warned = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    /// Feeds `seconds` of chunks of 480 samples, each filled with `sample`, and returns how
    /// many times the watch asked for a warning.
    fn feed(watch: &mut SilenceWatch, seconds: f64, sample: f32, playing: bool) -> usize {
        let chunk = [sample; 480];
        let chunks = (seconds * RATE / chunk.len() as f64).round() as usize;
        (0..chunks)
            .filter(|_| watch.observe(&chunk, RATE, playing))
            .count()
    }

    #[test]
    fn silence_while_playing_warns_after_the_limit() {
        let mut watch = SilenceWatch::default();
        assert_eq!(feed(&mut watch, SILENT_SECONDS - 0.1, 0.0, true), 0);
        assert_eq!(feed(&mut watch, 0.2, 0.0, true), 1);
    }

    #[test]
    fn warns_only_once() {
        let mut watch = SilenceWatch::default();
        assert_eq!(feed(&mut watch, SILENT_SECONDS * 4.0, 0.0, true), 1);
    }

    #[test]
    fn silence_while_nothing_plays_does_not_warn() {
        let mut watch = SilenceWatch::default();
        assert_eq!(feed(&mut watch, SILENT_SECONDS * 4.0, 0.0, false), 0);
    }

    #[test]
    fn a_pause_in_playback_restarts_the_count() {
        let mut watch = SilenceWatch::default();
        assert_eq!(feed(&mut watch, SILENT_SECONDS - 0.5, 0.0, true), 0);
        assert_eq!(feed(&mut watch, 0.1, 0.0, false), 0);
        assert_eq!(feed(&mut watch, SILENT_SECONDS - 0.5, 0.0, true), 0);
        assert_eq!(feed(&mut watch, 1.0, 0.0, true), 1);
    }

    #[test]
    fn audio_proves_the_permission_for_good() {
        let mut watch = SilenceWatch::default();
        assert_eq!(feed(&mut watch, 0.01, 0.001, true), 0);
        // A silent video later on does not look like a missing permission.
        assert_eq!(feed(&mut watch, SILENT_SECONDS * 4.0, 0.0, true), 0);
    }

    #[test]
    fn quiet_but_non_zero_audio_is_not_silence() {
        let mut watch = SilenceWatch::default();
        assert_eq!(
            feed(&mut watch, SILENT_SECONDS * 2.0, f32::MIN_POSITIVE, true),
            0
        );
    }
}
