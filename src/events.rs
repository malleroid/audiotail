//! `--events`: what happens while recording, as JSON Lines for programs (stderr is for
//! people). Every line is an object with `event` and `at` (local time, RFC 3339 with
//! milliseconds); readers should ignore events and fields they do not know.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    time::{Duration, SystemTime},
};

use crate::{clock, log};

/// Where events go, if anywhere.
pub struct Events {
    out: Option<File>,
}

impl Events {
    pub fn none() -> Self {
        Self { out: None }
    }

    /// Opens `path` for appending, creating it if needed, so that a file, a FIFO and
    /// `/dev/fd/<N>` all work and nothing is truncated.
    pub fn open(path: &Path) -> Result<Self, String> {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .map(|file| Self { out: Some(file) })
            .map_err(|e| format!("cannot open {} for --events: {e}", path.display()))
    }

    /// Writes one event. A failed write is reported once and turns events off; the recording
    /// goes on.
    pub fn emit(&mut self, event: Event) {
        let Some(out) = &mut self.out else {
            return;
        };
        let line = event.finish();
        if let Err(e) = out.write_all(line.as_bytes()).and_then(|()| out.flush()) {
            log::warning(
                "writing an event failed; no more events are written",
                &[&e.to_string()],
            );
            self.out = None;
        }
    }
}

/// One JSON object, built field by field.
pub struct Event {
    json: String,
}

impl Event {
    pub fn new(name: &str, at: SystemTime) -> Self {
        Self {
            json: String::from("{"),
        }
        .str("event", name)
        .str("at", &clock::rfc3339(at))
    }

    fn key(mut self, key: &str) -> Self {
        if self.json.len() > 1 {
            self.json.push(',');
        }
        self.json.push_str(&quote(key));
        self.json.push(':');
        self
    }

    pub fn str(self, key: &str, value: &str) -> Self {
        let mut e = self.key(key);
        e.json.push_str(&quote(value));
        e
    }

    pub fn num(self, key: &str, value: u64) -> Self {
        let mut e = self.key(key);
        e.json.push_str(&value.to_string());
        e
    }

    pub fn millis(self, key: &str, value: Duration) -> Self {
        self.num(key, value.as_millis() as u64)
    }

    /// A value that is already JSON, such as an object or an array built with [`object`] and
    /// [`array`], or `null`.
    pub fn raw(self, key: &str, json: &str) -> Self {
        let mut e = self.key(key);
        e.json.push_str(json);
        e
    }

    fn finish(mut self) -> String {
        self.json.push_str("}\n");
        self.json
    }
}

/// A JSON object from fields of [`Event`]'s kind, for nesting with [`Event::raw`].
pub fn object(build: impl FnOnce(Event) -> Event) -> String {
    let mut json = build(Event {
        json: String::from("{"),
    })
    .json;
    json.push('}');
    json
}

pub fn array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// `s` as a JSON string.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(quote("plain"), "\"plain\"");
        assert_eq!(quote("a\"b\\c\nd\u{1}é"), "\"a\\\"b\\\\c\\nd\\u0001é\"");
    }

    #[test]
    fn an_event_is_one_line_of_json() {
        let at = UNIX_EPOCH + Duration::from_millis(1_767_571_387_045);
        let tee = object(|o| o.str("path", "rec/a.flac").num("rate", 48_000));
        let line = Event::new("started", at)
            .num("rate", 16_000)
            .raw("path", "null")
            .raw("tee", &tee)
            .raw("list", &array(["1".to_string(), "2".to_string()]))
            .millis("duration_ms", Duration::from_micros(1_500_900))
            .finish();
        let at = clock::rfc3339(at);
        assert_eq!(
            line,
            format!(
                "{{\"event\":\"started\",\"at\":\"{at}\",\"rate\":16000,\"path\":null,\
                 \"tee\":{{\"path\":\"rec/a.flac\",\"rate\":48000}},\"list\":[1,2],\
                 \"duration_ms\":1500}}\n"
            )
        );
    }

    #[test]
    fn events_are_appended_to_the_file() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-events");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        std::fs::write(&path, "kept\n").unwrap();
        let mut events = Events::open(&path).unwrap();
        events.emit(Event::new("a", UNIX_EPOCH));
        events.emit(Event::new("b", UNIX_EPOCH));
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "kept");
        assert!(lines[1].starts_with("{\"event\":\"a\""));
        assert!(lines[2].starts_with("{\"event\":\"b\""));
        assert!(Events::open(&dir.join("no/such/dir/e.jsonl")).is_err());
    }
}
