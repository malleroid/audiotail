//! `--stop-after-silence`: ends the recording once no sound has been heard for a while.
//!
//! Silence is measured in wall-clock time since the last chunk with sound, so it also covers
//! the time when the apps play nothing or their processes are gone and no chunk arrives at all.
//! Until the first sound, nothing is counted: starting before a meeting does not stop it.

use std::time::{Duration, Instant};

/// A peak below this (-60 dBFS) is silence, so that the faint noise some call apps keep
/// sending does not count as sound.
pub const THRESHOLD: f32 = 0.001;

/// Whether a chunk has sound: a peak at or above [`THRESHOLD`].
pub fn has_sound(chunk: &[f32]) -> bool {
    chunk.iter().any(|&s| s.abs() >= THRESHOLD)
}

pub struct AutoStop {
    limit: Duration,
    last_sound: Option<Instant>,
}

impl AutoStop {
    /// Stops after `limit` of silence.
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            last_sound: None,
        }
    }

    /// Feeds a chunk that arrived at `now`.
    pub fn observe(&mut self, chunk: &[f32], now: Instant) {
        if has_sound(chunk) {
            self.last_sound = Some(now);
        }
    }

    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// How much more silence stops the recording, or `None` before the first sound.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.last_sound.map(|last| {
            self.limit
                .saturating_sub(now.saturating_duration_since(last))
        })
    }

    /// Whether the silence has lasted the limit by `now`.
    pub fn should_stop(&self, now: Instant) -> bool {
        self.last_sound
            .is_some_and(|last| now.saturating_duration_since(last) >= self.limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);
    const SOUND: [f32; 4] = [0.0, 0.2, -0.3, 0.0];
    const QUIET: [f32; 4] = [0.0, 0.000_5, -0.000_5, 0.0];

    #[test]
    fn stops_after_the_limit_of_silence_following_sound() {
        let start = Instant::now();
        let mut stop = AutoStop::new(15 * MINUTE);
        stop.observe(&SOUND, start);
        assert!(!stop.should_stop(start + 15 * MINUTE - Duration::from_millis(1)));
        assert!(stop.should_stop(start + 15 * MINUTE));
    }

    #[test]
    fn sound_restarts_the_count() {
        let start = Instant::now();
        let mut stop = AutoStop::new(15 * MINUTE);
        stop.observe(&SOUND, start);
        stop.observe(&SOUND, start + 14 * MINUTE);
        assert!(!stop.should_stop(start + 28 * MINUTE));
        assert!(stop.should_stop(start + 29 * MINUTE));
    }

    #[test]
    fn quiet_chunks_do_not_restart_the_count() {
        let start = Instant::now();
        let mut stop = AutoStop::new(MINUTE);
        stop.observe(&SOUND, start);
        for second in 1..60 {
            stop.observe(&QUIET, start + Duration::from_secs(second));
            stop.observe(&[0.0; 4], start + Duration::from_secs(second));
        }
        assert!(stop.should_stop(start + MINUTE));
    }

    #[test]
    fn silence_from_the_start_never_stops() {
        let start = Instant::now();
        let mut stop = AutoStop::new(MINUTE);
        for minute in 0..100 {
            stop.observe(&QUIET, start + minute * MINUTE);
        }
        assert!(!stop.should_stop(start + 1000 * MINUTE));
        // The first sound starts the count.
        stop.observe(&SOUND, start + 1000 * MINUTE);
        assert!(stop.should_stop(start + 1001 * MINUTE));
    }

    #[test]
    fn remaining_counts_down_from_the_last_sound() {
        let start = Instant::now();
        let mut stop = AutoStop::new(15 * MINUTE);
        assert_eq!(stop.remaining(start), None);
        stop.observe(&SOUND, start);
        assert_eq!(stop.remaining(start + MINUTE), Some(14 * MINUTE));
        assert_eq!(stop.remaining(start + 20 * MINUTE), Some(Duration::ZERO));
    }

    #[test]
    fn time_without_any_chunk_counts_as_silence() {
        // The processes went away right after the last sound: no chunk arrives any more, and
        // only the clock moves on.
        let start = Instant::now();
        let mut stop = AutoStop::new(MINUTE);
        stop.observe(&SOUND, start);
        assert!(stop.should_stop(start + MINUTE));
    }

    #[test]
    fn peak_at_minus_60_dbfs_is_sound_and_below_is_silence() {
        assert!(has_sound(&[0.0, 0.001, 0.0]));
        assert!(has_sound(&[-0.001]));
        assert!(!has_sound(&[0.000_999, -0.000_999]));
        assert!(!has_sound(&[0.0; 480]));
        assert!(!has_sound(&[]));
        assert!(!has_sound(&[f32::NAN]));
        assert!(has_sound(&[0.5]));
    }
}
