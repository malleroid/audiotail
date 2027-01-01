//! When to start the capture over: the default input changed while the microphone is
//! recorded (which also covers unplugging it, as macOS then picks another default), or audio
//! that was coming stopped coming.

use std::time::Duration;

/// How long audio may stop coming before the capture is started over. Far longer than an IO
/// cycle (about 10 ms), and short enough that little is lost.
pub const STALL_LIMIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// The default input is no longer the device recorded as the microphone.
    InputChanged,
    /// No chunk for [`STALL_LIMIT`] after chunks had been coming.
    Stalled,
    /// Pointing the tap at other processes failed.
    TapUpdateFailed,
}

impl Restart {
    /// The `reason` of the `capture_restarted` event.
    pub fn reason(self) -> &'static str {
        match self {
            Self::InputChanged => "input_changed",
            Self::Stalled => "stalled",
            Self::TapUpdateFailed => "tap_update_failed",
        }
    }
}

/// Whether to start the capture over. `mic` is the device the capture records as the
/// microphone and `default_input` the default input now (both `None` without `--mic`, or when
/// unknown); `since_chunk` is the time since the last chunk, `None` before the first one of
/// this capture (a capture may wait for the apps' first sound before it runs).
pub fn needs_restart(
    mic: Option<u32>,
    default_input: Option<u32>,
    since_chunk: Option<Duration>,
) -> Option<Restart> {
    if let (Some(mic), Some(default)) = (mic, default_input)
        && mic != default
    {
        return Some(Restart::InputChanged);
    }
    if since_chunk.is_some_and(|d| d >= STALL_LIMIT) {
        return Some(Restart::Stalled);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn a_new_default_input_restarts() {
        assert_eq!(
            needs_restart(Some(70), Some(81), Some(Duration::ZERO)),
            Some(Restart::InputChanged)
        );
        assert_eq!(
            needs_restart(Some(70), Some(70), Some(Duration::ZERO)),
            None
        );
    }

    #[test]
    fn an_unknown_default_input_is_left_to_the_stall_check() {
        assert_eq!(needs_restart(Some(70), None, Some(Duration::ZERO)), None);
        assert_eq!(
            needs_restart(Some(70), None, Some(3 * S)),
            Some(Restart::Stalled)
        );
    }

    #[test]
    fn audio_that_stops_coming_restarts() {
        assert_eq!(needs_restart(None, None, Some(S)), None);
        assert_eq!(
            needs_restart(None, None, Some(STALL_LIMIT)),
            Some(Restart::Stalled)
        );
    }

    #[test]
    fn a_capture_that_has_not_started_is_not_stalled() {
        assert_eq!(needs_restart(None, None, None), None);
        assert_eq!(needs_restart(Some(70), Some(70), None), None);
    }
}
