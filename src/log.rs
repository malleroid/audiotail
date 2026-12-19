//! Messages on stderr: `audiotail: [level: ]summary`, then indented detail lines. The level is
//! colored when stderr is a terminal and `NO_COLOR` is not set.
//!
//! On a terminal, a status line can be kept at the bottom while recording; messages are
//! written above it.

use std::{
    io::{self, IsTerminal, Write},
    sync::{Mutex, OnceLock, PoisonError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Info,
    Warning,
    Error,
}

pub fn info(summary: &str, details: &[&str]) {
    emit(Level::Info, summary, details);
}

pub fn warning(summary: &str, details: &[&str]) {
    emit(Level::Warning, summary, details);
}

pub fn error(summary: &str, details: &[&str]) {
    emit(Level::Error, summary, details);
}

/// Erases the current line and puts the cursor at its start.
const CLEAR_LINE: &str = "\r\x1b[2K";

/// The status line on display, if any. Held while writing, so that messages and updates do
/// not interleave.
static STATUS: Mutex<Option<String>> = Mutex::new(None);

fn emit(level: Level, summary: &str, details: &[&str]) {
    let text = format(level, summary, details, use_color());
    let status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut err = io::stderr().lock();
    let _ = match status.as_deref() {
        // The message goes above the status line, which is then drawn again.
        Some(line) => write!(err, "{CLEAR_LINE}{text}{line}"),
        None => err.write_all(text.as_bytes()),
    };
    let _ = err.flush();
}

/// Whether a status line can be shown: only on a terminal.
pub fn status_enabled() -> bool {
    io::stderr().is_terminal()
}

/// Whether the status line may use color, the same as the messages.
pub fn status_color() -> bool {
    use_color()
}

/// Shows `line` in place of the previous status line. Does nothing unless stderr is a terminal.
pub fn set_status(line: String) {
    if !status_enabled() {
        return;
    }
    let mut status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut err = io::stderr().lock();
    let _ = write!(err, "{CLEAR_LINE}{line}");
    let _ = err.flush();
    *status = Some(line);
}

/// Leaves the last status line on the screen and ends it, so that later output starts on a
/// line of its own.
pub fn end_status() {
    let mut status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    if status.take().is_some() {
        let _ = io::stderr().lock().write_all(b"\n");
    }
}

fn use_color() -> bool {
    static COLOR: OnceLock<bool> = OnceLock::new();
    *COLOR.get_or_init(|| {
        // https://no-color.org: any non-empty value turns color off.
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        !no_color && io::stderr().is_terminal()
    })
}

fn format(level: Level, summary: &str, details: &[&str], color: bool) -> String {
    let label = match level {
        Level::Info => None,
        Level::Warning => Some(("warning", "\x1b[1;33m")),
        Level::Error => Some(("error", "\x1b[1;31m")),
    };
    let mut text = String::from("audiotail: ");
    match label {
        Some((name, code)) if color => text.push_str(&format!("{code}{name}:\x1b[0m ")),
        Some((name, _)) => text.push_str(&format!("{name}: ")),
        None => {}
    }
    text.push_str(summary);
    text.push('\n');
    for line in details.iter().flat_map(|detail| detail.lines()) {
        text.push_str("    ");
        text.push_str(line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Level, format};

    #[test]
    fn info_has_no_label() {
        assert_eq!(
            format(Level::Info, "capturing", &[], false),
            "audiotail: capturing\n"
        );
    }

    #[test]
    fn levels_are_labeled() {
        assert_eq!(
            format(Level::Warning, "slow", &[], false),
            "audiotail: warning: slow\n"
        );
        assert_eq!(
            format(Level::Error, "broken", &[], false),
            "audiotail: error: broken\n"
        );
    }

    #[test]
    fn details_are_indented_line_by_line() {
        assert_eq!(
            format(Level::Info, "capturing", &["pid 1", "a\nb"], false),
            "audiotail: capturing\n    pid 1\n    a\n    b\n"
        );
    }

    #[test]
    fn only_the_label_is_colored() {
        assert_eq!(
            format(Level::Warning, "slow", &["detail"], true),
            "audiotail: \x1b[1;33mwarning:\x1b[0m slow\n    detail\n"
        );
        assert_eq!(
            format(Level::Info, "capturing", &[], true),
            "audiotail: capturing\n"
        );
    }
}
