//! The line shown on stderr while recording: elapsed time, size, a level meter and the time
//! left before stopping on silence.

use std::time::Duration;

use crate::auto_stop::THRESHOLD;

/// Cells in the level meter, covering -60 to 0 dBFS.
const METER_CELLS: usize = 10;

pub enum AutoStopState {
    Off,
    /// The count starts at the first sound.
    WaitingForSound,
    In(Duration),
}

pub struct Status {
    pub elapsed: Duration,
    /// Bytes in the file, or written to stdout.
    pub bytes: u64,
    /// The highest absolute sample since the last update.
    pub peak: f32,
    pub auto_stop: AutoStopState,
}

/// The line, cut to fit in `width` columns without wrapping. Only ASCII is used, so that the
/// width is the length whatever the terminal's setting for ambiguous-width characters.
pub fn line(status: &Status, width: usize, color: bool) -> String {
    let rec = if color { "\x1b[1;31mREC\x1b[0m" } else { "REC" };
    let mut text = format!(
        "{}  {}  [{}]",
        clock(status.elapsed),
        size(status.bytes),
        meter(status.peak)
    );
    match status.auto_stop {
        AutoStopState::Off => {}
        AutoStopState::WaitingForSound => text.push_str("  auto-stop waits for sound"),
        AutoStopState::In(left) => {
            text.push_str(&format!("  stops after {} more silence", clock(left)));
        }
    }
    // The last column is left free: writing there makes some terminals wrap.
    let room = width.saturating_sub(1 + "REC ".len());
    text.truncate(room);
    format!("{rec} {}", text.trim_end())
}

/// `mm:ss`, or `h:mm:ss` from an hour on.
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", b / 1e3)
    } else if bytes < 1_000_000_000 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.2} GB", b / 1e9)
    }
}

/// `#` for each 6 dB above -60 dBFS; silence (below the auto-stop threshold) is empty.
fn meter(peak: f32) -> String {
    let cells = if peak.is_nan() || peak < THRESHOLD {
        0
    } else {
        let db = 20.0 * peak.min(1.0).log10();
        let filled = ((db + 60.0) / 60.0 * METER_CELLS as f32).ceil();
        (filled as usize).clamp(1, METER_CELLS)
    };
    format!("{}{}", "#".repeat(cells), "-".repeat(METER_CELLS - cells))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(auto_stop: AutoStopState) -> Status {
        Status {
            elapsed: Duration::from_secs(754),
            bytes: 3_250_000,
            peak: 0.1,
            auto_stop,
        }
    }

    #[test]
    fn line_shows_everything_that_applies() {
        assert_eq!(
            line(&status(AutoStopState::Off), 200, false),
            "REC 12:34  3.2 MB  [#######---]"
        );
        assert_eq!(
            line(&status(AutoStopState::WaitingForSound), 200, false),
            "REC 12:34  3.2 MB  [#######---]  auto-stop waits for sound"
        );
        assert_eq!(
            line(
                &status(AutoStopState::In(Duration::from_secs(14 * 60 + 5))),
                200,
                false
            ),
            "REC 12:34  3.2 MB  [#######---]  stops after 14:05 more silence"
        );
    }

    #[test]
    fn line_fits_the_terminal() {
        let text = line(&status(AutoStopState::WaitingForSound), 20, false);
        assert_eq!(text, "REC 12:34  3.2 MB");
        assert!(text.len() < 20);
        assert_eq!(line(&status(AutoStopState::Off), 0, false), "REC ");
        // Color codes take no columns.
        assert_eq!(
            line(&status(AutoStopState::Off), 20, true),
            "\x1b[1;31mREC\x1b[0m 12:34  3.2 MB"
        );
    }

    #[test]
    fn clock_grows_hours_when_needed() {
        assert_eq!(clock(Duration::from_secs(0)), "00:00");
        assert_eq!(clock(Duration::from_secs(3599)), "59:59");
        assert_eq!(clock(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(clock(Duration::from_secs(36_061)), "10:01:01");
    }

    #[test]
    fn size_uses_decimal_units() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_000), "1.0 KB");
        assert_eq!(size(1_999_999), "2.0 MB");
        assert_eq!(size(4_294_967_295), "4.29 GB");
    }

    #[test]
    fn meter_spans_minus_60_to_0_dbfs() {
        assert_eq!(meter(0.0), "----------");
        assert_eq!(meter(0.000_9), "----------");
        assert_eq!(meter(f32::NAN), "----------");
        assert_eq!(meter(0.001), "#---------");
        assert_eq!(meter(0.01), "####------");
        assert_eq!(meter(0.5), "#########-");
        assert_eq!(meter(1.0), "##########");
        assert_eq!(meter(2.0), "##########");
    }
}
