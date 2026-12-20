//! Keeps the stream in step with the clock: after the first sample, a stretch of time without
//! audio (no matching process, a recreated capture, dropped frames) is filled with silence, so
//! that the start time plus a position in the stream is when that audio was captured.
//!
//! Each chunk carries the host time of its first frame, so chunks that waited in the queue
//! while the main loop was busy are not mistaken for gaps. What is left to tell apart is the
//! audio device's clock running slightly off its nominal rate, at most about 100 ppm (0.36 s
//! an hour); gaps under [`GAP_THRESHOLD`] are left alone so that this drift is not filled bit
//! by bit, while any real gap is caught within a tenth of a second. A device that runs fast
//! puts the stream ahead of the clock by that drift; nothing is ever cut.

use std::time::Duration;

/// The smallest gap that is filled.
pub const GAP_THRESHOLD: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
pub enum Step {
    /// The first chunk: the stream starts here.
    Start,
    /// No audio from `offset` into the stream for `length`; fill it with silence.
    Gap {
        offset: Duration,
        length: Duration,
    },
    OnTime,
}

#[derive(Default)]
pub struct Timeline {
    /// The host time of the first sample, in nanoseconds.
    start: Option<u64>,
    /// The stream's length so far, in seconds.
    written: f64,
}

impl Timeline {
    /// Places a chunk whose first frame was captured at `at` (host time in nanoseconds).
    pub fn before_chunk(&mut self, at: u64) -> Step {
        let Some(start) = self.start else {
            self.start = Some(at);
            return Step::Start;
        };
        let elapsed = at.saturating_sub(start) as f64 / 1e9;
        let deficit = elapsed - self.written;
        if deficit < GAP_THRESHOLD.as_secs_f64() {
            return Step::OnTime;
        }
        let offset = self.position();
        self.written += deficit;
        Step::Gap {
            offset,
            length: Duration::from_secs_f64(deficit),
        }
    }

    /// Counts a chunk of `frames` at `rate` as written.
    pub fn after_chunk(&mut self, frames: usize, rate: f64) {
        self.written += frames as f64 / rate;
    }

    /// How long the stream is so far.
    pub fn position(&self) -> Duration {
        Duration::from_secs_f64(self.written)
    }
}

/// How many frames at `rate` fill `length`.
pub fn frames(length: Duration, rate: u32) -> u64 {
    (length.as_secs_f64() * f64::from(rate)).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const RATE: f64 = 48_000.0;
    /// 10 ms at 48 kHz.
    const CHUNK: usize = 480;

    #[test]
    fn steady_chunks_stay_in_step() {
        let mut t = Timeline::default();
        assert_eq!(t.before_chunk(5_000 * MS), Step::Start);
        t.after_chunk(CHUNK, RATE);
        for i in 1..1000 {
            // A little jitter either way does not matter.
            let jitter = if i % 2 == 0 { 2 * MS } else { 0 };
            assert_eq!(
                t.before_chunk(5_000 * MS + i * 10 * MS + jitter),
                Step::OnTime
            );
            t.after_chunk(CHUNK, RATE);
        }
        assert_eq!(t.position(), Duration::from_secs(10));
    }

    #[test]
    fn a_missing_stretch_is_a_gap_from_where_the_stream_stood() {
        let mut t = Timeline::default();
        t.before_chunk(0);
        t.after_chunk(CHUNK, RATE);
        // The next chunk comes 2 s later instead of 10 ms.
        let step = t.before_chunk(2_010 * MS);
        let Step::Gap { offset, length } = step else {
            panic!("{step:?}");
        };
        assert_eq!(offset, Duration::from_millis(10));
        assert!((length.as_secs_f64() - 2.0).abs() < 1e-9, "{length:?}");
        t.after_chunk(CHUNK, RATE);
        // Back in step right after.
        assert_eq!(t.before_chunk(2_020 * MS), Step::OnTime);
    }

    #[test]
    fn gaps_under_the_threshold_are_left_alone() {
        let mut t = Timeline::default();
        t.before_chunk(0);
        t.after_chunk(CHUNK, RATE);
        assert_eq!(t.before_chunk(10 * MS + 99 * MS), Step::OnTime);
        t.after_chunk(CHUNK, RATE);
        // The shortfall adds up until it passes the threshold.
        assert!(matches!(
            t.before_chunk(20 * MS + 101 * MS),
            Step::Gap { .. }
        ));
    }

    #[test]
    fn chunks_that_waited_in_the_queue_are_no_gap() {
        let mut t = Timeline::default();
        t.before_chunk(0);
        t.after_chunk(CHUNK, RATE);
        // The main loop was busy for a second; the chunks arrive late, but their own times
        // follow on.
        for i in 1..100 {
            assert_eq!(t.before_chunk(i * 10 * MS), Step::OnTime);
            t.after_chunk(CHUNK, RATE);
        }
    }

    #[test]
    fn a_clock_going_backwards_is_no_gap() {
        let mut t = Timeline::default();
        t.before_chunk(1_000 * MS);
        t.after_chunk(CHUNK, RATE);
        assert_eq!(t.before_chunk(0), Step::OnTime);
    }

    #[test]
    fn frames_round_to_the_nearest() {
        assert_eq!(frames(Duration::from_millis(1500), 16_000), 24_000);
        assert_eq!(frames(Duration::from_micros(31), 16_000), 0);
        assert_eq!(frames(Duration::from_micros(32), 16_000), 1);
    }
}
