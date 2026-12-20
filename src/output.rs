//! Where the audio goes: stdout, or a file given with `-o` (WAV for `.wav`, FLAC for `.flac`,
//! raw s16le otherwise).

use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::{
    clock,
    flac::{self, FlacWriter},
    pcm,
    stdout_queue::{Pushed, StdoutQueue},
    wav::WavWriter,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Wav,
    Flac,
}

impl Format {
    pub fn for_path(path: &Path) -> Self {
        match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("wav") => Self::Wav,
            Some(ext) if ext.eq_ignore_ascii_case("flac") => Self::Flac,
            _ => Self::Raw,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Wav => "wav",
            Self::Flac => "flac",
        }
    }
}

enum Sink {
    Stdout(io::StdoutLock<'static>),
    /// Stdout written from a thread of its own.
    Queued(StdoutQueue),
    Raw(File),
    Wav(WavWriter<File>),
    Flac(Box<FlacWriter<File>>),
}

/// An open destination for 16-bit samples: mono, or for a file also stereo (interleaved).
pub struct Output {
    sink: Sink,
    /// The file's path, or `None` for stdout.
    path: Option<PathBuf>,
    bytes: Vec<u8>,
    shorts: Vec<i16>,
    /// Bytes written to stdout.
    written: u64,
    /// Samples skipped on a queued stdout since the last [`Output::take_skipped`].
    skipped: u64,
    channels: u16,
}

/// Why the output could not be opened: a summary and an optional hint.
#[derive(Debug, PartialEq, Eq)]
pub struct OpenError {
    pub summary: String,
    pub hint: Option<String>,
}

/// How many `-2`, `-3`, ... suffixes are tried before giving up on an automatic name.
const MAX_NAME_SUFFIX: u32 = 1000;

impl Output {
    pub fn stdout() -> Self {
        Self::new(Sink::Stdout(io::stdout().lock()), None)
    }

    /// Stdout written from a thread of its own, so that a slow reader does not hold up the
    /// caller. Up to `seconds` of audio at `sample_rate` wait for the reader; what comes on
    /// top of that is skipped (see [`Output::take_skipped`]).
    pub fn stdout_queued(sample_rate: u32, seconds: u32) -> Self {
        let limit = sample_rate as usize * pcm::BYTES_PER_SAMPLE * seconds as usize;
        Self::new(Sink::Queued(StdoutQueue::new(io::stdout(), limit)), None)
    }

    /// Opens `path` for writing at `sample_rate`, with `channels` interleaved (stdout is always
    /// mono). `-` is stdout. An existing directory gets a
    /// file in `dir_format` named `<auto_stem>.<ext>` (or `<auto_stem>-2.<ext>`, ... when that
    /// exists). An existing file is an error unless `force` is set.
    pub fn open(
        path: &Path,
        force: bool,
        sample_rate: u32,
        channels: u16,
        dir_format: Format,
        auto_stem: impl FnOnce() -> String,
    ) -> Result<Self, OpenError> {
        if path.as_os_str() == "-" {
            return Ok(Self::stdout());
        }
        let is_dir = path.is_dir();
        let format = if is_dir {
            dir_format
        } else {
            Format::for_path(path)
        };
        if format == Format::Flac && sample_rate > flac::MAX_SAMPLE_RATE {
            return Err(OpenError {
                summary: format!(
                    "FLAC takes rates up to {} Hz, not {sample_rate}",
                    flac::MAX_SAMPLE_RATE
                ),
                hint: Some("Lower --rate, or save as .wav.".to_string()),
            });
        }
        let (file, path) = if is_dir {
            create_unique(path, &auto_stem(), format.extension())?
        } else {
            (create(path, force)?, path.to_path_buf())
        };
        let sink = match format {
            Format::Raw => Sink::Raw(file),
            Format::Wav => Sink::Wav(
                WavWriter::new(file, sample_rate, channels).map_err(|e| write_failed(&path, &e))?,
            ),
            Format::Flac => Sink::Flac(Box::new(
                FlacWriter::new(file, sample_rate, channels)
                    .map_err(|e| write_failed(&path, &e))?,
            )),
        };
        let mut output = Self::new(sink, Some(path));
        output.channels = channels;
        Ok(output)
    }

    fn new(sink: Sink, path: Option<PathBuf>) -> Self {
        Self {
            channels: 1,
            sink,
            path,
            bytes: Vec::new(),
            shorts: Vec::new(),
            written: 0,
            skipped: 0,
        }
    }

    /// The file's path, or `None` for stdout.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes `samples` as 16-bit, interleaved for a stereo file. Returns `false` when a WAV file reached its size limit and
    /// takes no more.
    pub fn write(&mut self, samples: &[f32]) -> io::Result<bool> {
        if let Sink::Flac(flac) = &mut self.sink {
            self.shorts.clear();
            self.shorts.extend(samples.iter().map(|&s| pcm::to_s16(s)));
            flac.write(&self.shorts)?;
            return Ok(true);
        }
        self.bytes.clear();
        pcm::append_s16le(samples, &mut self.bytes);
        match &mut self.sink {
            Sink::Stdout(out) => {
                out.write_all(&self.bytes).and_then(|()| out.flush())?;
                self.written += self.bytes.len() as u64;
            }
            Sink::Queued(queue) => {
                if queue.push(&self.bytes)? == Pushed::Skipped {
                    self.skipped += samples.len() as u64;
                }
            }
            Sink::Raw(file) => file.write_all(&self.bytes)?,
            Sink::Wav(wav) => return wav.write(&self.bytes),
            Sink::Flac(_) => unreachable!("written above"),
        }
        Ok(true)
    }

    /// Writes `frames` frames of silence. Queued stdout takes it without counting it against
    /// the reader's lag, so it is never skipped. Returns `false` like [`Output::write`].
    pub fn write_silence(&mut self, frames: u64) -> io::Result<bool> {
        if let Sink::Queued(queue) = &mut self.sink {
            queue.push_silence(frames * pcm::BYTES_PER_SAMPLE as u64)?;
            return Ok(true);
        }
        const PIECE: u64 = 4096;
        let zeros = vec![0.0; (PIECE * u64::from(self.channels)) as usize];
        let mut left = frames;
        while left > 0 {
            let n = left.min(PIECE);
            if !self.write(&zeros[..(n * u64::from(self.channels)) as usize])? {
                return Ok(false);
            }
            left -= n;
        }
        Ok(true)
    }

    /// Records when the first sample was captured (RFC 3339) in a WAV or FLAC file.
    pub fn set_started(&mut self, rfc3339: &str) -> io::Result<()> {
        match &mut self.sink {
            Sink::Wav(wav) => wav.set_started(rfc3339),
            Sink::Flac(flac) => flac.set_started(rfc3339),
            Sink::Stdout(_) | Sink::Queued(_) | Sink::Raw(_) => Ok(()),
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Flushes; for WAV and FLAC also writes the final lengths into the header.
    pub fn finish(&mut self) -> io::Result<()> {
        match &mut self.sink {
            Sink::Stdout(out) => out.flush(),
            Sink::Queued(queue) => queue.finish(),
            Sink::Raw(file) => file.flush(),
            Sink::Wav(wav) => wav.finish(),
            Sink::Flac(flac) => flac.finish(),
        }
    }

    /// Samples skipped on a queued stdout since the last call, as its reader fell behind.
    pub fn take_skipped(&mut self) -> u64 {
        std::mem::take(&mut self.skipped)
    }

    /// The size of the file, or the bytes written to stdout.
    pub fn size(&self) -> u64 {
        match (&self.path, &self.sink) {
            (Some(path), _) => std::fs::metadata(path).map_or(0, |m| m.len()),
            (None, Sink::Queued(queue)) => queue.written(),
            (None, _) => self.written,
        }
    }

    /// How to name this output in messages.
    pub fn name(&self) -> String {
        self.path
            .as_deref()
            .map_or_else(|| "stdout".to_string(), |p| p.display().to_string())
    }
}

fn write_failed(path: &Path, e: &io::Error) -> OpenError {
    OpenError {
        summary: format!("cannot write {}: {e}", path.display()),
        hint: None,
    }
}

fn create(path: &Path, force: bool) -> Result<File, OpenError> {
    let mut options = OpenOptions::new();
    options.write(true);
    if force {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    options.open(path).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => OpenError {
            summary: format!("{} already exists", path.display()),
            hint: Some("Pass --force to overwrite it.".to_string()),
        },
        _ => write_failed(path, &e),
    })
}

/// Creates `<dir>/<stem>.<ext>`, or `<stem>-2.<ext>`, ... when that name is taken.
fn create_unique(dir: &Path, stem: &str, ext: &str) -> Result<(File, PathBuf), OpenError> {
    for n in 1..=MAX_NAME_SUFFIX {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(write_failed(&path, &e)),
        }
    }
    Err(OpenError {
        summary: format!(
            "no free name for {stem}.{ext} in {} (tried up to -{MAX_NAME_SUFFIX})",
            dir.display()
        ),
        hint: None,
    })
}

/// The name of an app for a file name: the `.app` bundle's name if known, else the last part
/// of the bundle ID; lowercased, with runs of other characters than letters and digits turned
/// into `-`.
pub fn app_label(bundle_id: &str, bundle_path: Option<&Path>) -> String {
    let raw = bundle_path
        .and_then(Path::file_stem)
        .and_then(|s| s.to_str())
        .unwrap_or_else(|| bundle_id.rsplit('.').next().unwrap_or(bundle_id));
    let mut label = String::new();
    for c in raw.chars() {
        if c.is_alphanumeric() {
            label.extend(c.to_lowercase());
        } else if !label.is_empty() && !label.ends_with('-') {
            label.push('-');
        }
    }
    let label = label.trim_end_matches('-');
    if label.is_empty() {
        "audiotail".to_string()
    } else {
        label.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl LocalTime {
    pub fn now() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let p = clock::local_parts(secs);
        Self {
            year: p.year,
            month: p.month,
            day: p.day,
            hour: p.hour,
            minute: p.minute,
        }
    }
}

/// `<label>-<YYYY-MM-DD>_<HHMM>`, the file name for a directory given with `-o`.
pub fn auto_stem(label: &str, t: LocalTime) -> String {
    format!(
        "{label}-{:04}-{:02}-{:02}_{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::wav;

    /// A fresh directory under `target/` for one test.
    fn scratch_dir(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-output")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn open(path: &Path, force: bool) -> Result<Output, OpenError> {
        Output::open(path, force, 16_000, 1, Format::Wav, || {
            "chrome-2026-12-13_1624".to_string()
        })
    }

    #[test]
    fn format_follows_the_extension() {
        assert_eq!(Format::for_path(Path::new("a.wav")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("dir/A.WAV")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("a.Wav")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("a.flac")), Format::Flac);
        assert_eq!(Format::for_path(Path::new("dir/A.FLAC")), Format::Flac);
        assert_eq!(Format::for_path(Path::new("a.flac.wav")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("a.raw")), Format::Raw);
        assert_eq!(Format::for_path(Path::new("a.pcm")), Format::Raw);
        assert_eq!(Format::for_path(Path::new("a")), Format::Raw);
        assert_eq!(Format::for_path(Path::new("wav")), Format::Raw);
        assert_eq!(Format::for_path(Path::new("a.wav.raw")), Format::Raw);
    }

    #[test]
    fn dash_is_stdout() {
        let output = open(Path::new("-"), false).unwrap();
        assert_eq!(output.path(), None);
        assert_eq!(output.name(), "stdout");
        assert_eq!(output.size(), 0);
    }

    #[test]
    fn wav_file_gets_a_header_and_raw_file_does_not() {
        let dir = scratch_dir("wav_and_raw");
        let samples = [0.5, -0.5];

        let wav = dir.join("a.wav");
        let mut output = open(&wav, false).unwrap();
        output.write(&samples).unwrap();
        output.finish().unwrap();
        assert_eq!(output.size(), wav::HEADER_LEN as u64 + 4);
        drop(output);
        let bytes = fs::read(&wav).unwrap();
        assert_eq!(bytes[..wav::HEADER_LEN], wav::header(16_000, 1, 4));
        assert_eq!(bytes[wav::HEADER_LEN..], [0x00, 0x40, 0x00, 0xc0]);

        let raw = dir.join("a.raw");
        let mut output = open(&raw, false).unwrap();
        output.write(&samples).unwrap();
        output.finish().unwrap();
        drop(output);
        assert_eq!(fs::read(&raw).unwrap(), [0x00, 0x40, 0x00, 0xc0]);
    }

    #[test]
    fn flac_file_decodes_to_the_written_samples() {
        let dir = scratch_dir("flac");
        let path = dir.join("a.flac");
        let mut output = open(&path, false).unwrap();
        output.write(&[0.5, -0.5, 0.0]).unwrap();
        output.finish().unwrap();
        drop(output);
        let mut reader = claxon::FlacReader::open(&path).unwrap();
        assert_eq!(reader.streaminfo().sample_rate, 16_000);
        let samples: Vec<i32> = reader.samples().map(Result::unwrap).collect();
        assert_eq!(samples, [16384, -16384, 0]);
    }

    #[test]
    fn stereo_files_take_interleaved_samples() {
        let dir = scratch_dir("stereo");
        let wav = dir.join("a.wav");
        let mut output = Output::open(&wav, false, 48_000, 2, Format::Wav, String::new).unwrap();
        output.write(&[0.5, -0.5]).unwrap();
        output.finish().unwrap();
        drop(output);
        let bytes = fs::read(&wav).unwrap();
        assert_eq!(bytes[..wav::HEADER_LEN], wav::header(48_000, 2, 4));
        assert_eq!(bytes[wav::HEADER_LEN..], [0x00, 0x40, 0x00, 0xc0]);

        let flac = dir.join("a.flac");
        let mut output = Output::open(&flac, false, 48_000, 2, Format::Wav, String::new).unwrap();
        output.write(&[0.5, -0.5, 0.0, 0.25]).unwrap();
        output.finish().unwrap();
        drop(output);
        let mut reader = claxon::FlacReader::open(&flac).unwrap();
        assert_eq!(reader.streaminfo().channels, 2);
        let samples: Vec<i32> = reader.samples().map(Result::unwrap).collect();
        assert_eq!(samples, [16384, -16384, 0, 8192]);
    }

    #[test]
    fn silence_fills_every_channel() {
        let dir = scratch_dir("silence");
        let path = dir.join("a.raw");
        let mut output = Output::open(&path, false, 16_000, 2, Format::Wav, String::new).unwrap();
        output.write(&[0.5, 0.5]).unwrap();
        assert!(output.write_silence(5000).unwrap());
        output.finish().unwrap();
        drop(output);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 4 + 5000 * 4);
        assert!(bytes[4..].iter().all(|&b| b == 0));
    }

    #[test]
    fn flac_above_its_rate_limit_is_refused_before_creating_the_file() {
        let dir = scratch_dir("flac_rate");
        let path = dir.join("a.flac");
        let err = Output::open(&path, false, 192_000, 1, Format::Wav, String::new)
            .err()
            .unwrap();
        assert_eq!(err.summary, "FLAC takes rates up to 96000 Hz, not 192000");
        assert!(!path.exists());
        assert!(Output::open(&path, false, 96_000, 1, Format::Wav, String::new).is_ok());
    }

    #[test]
    fn existing_file_is_kept_without_force() {
        let dir = scratch_dir("existing");
        let path = dir.join("a.wav");
        fs::write(&path, b"keep").unwrap();
        let err = open(&path, false).err().unwrap();
        assert_eq!(err.summary, format!("{} already exists", path.display()));
        assert_eq!(err.hint.as_deref(), Some("Pass --force to overwrite it."));
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }

    #[test]
    fn force_overwrites_an_existing_file() {
        let dir = scratch_dir("force");
        let path = dir.join("a.raw");
        fs::write(&path, b"old contents").unwrap();
        let mut output = open(&path, true).unwrap();
        output.write(&[0.0]).unwrap();
        output.finish().unwrap();
        drop(output);
        assert_eq!(fs::read(&path).unwrap(), [0, 0]);
    }

    #[test]
    fn missing_parent_directory_is_an_error() {
        let dir = scratch_dir("missing_parent");
        let err = open(&dir.join("no/such/a.wav"), false).err().unwrap();
        assert!(err.summary.starts_with("cannot write "), "{}", err.summary);
    }

    #[test]
    fn directory_gets_an_automatic_wav_name() {
        let dir = scratch_dir("auto_name");
        let output = open(&dir, false).unwrap();
        assert_eq!(
            output.path(),
            Some(dir.join("chrome-2026-12-13_1624.wav").as_path())
        );
        drop(output);
        let bytes = fs::read(dir.join("chrome-2026-12-13_1624.wav")).unwrap();
        assert_eq!(bytes, wav::header(16_000, 1, 0));
    }

    #[test]
    fn directory_gets_a_flac_name_when_asked_for() {
        let dir = scratch_dir("auto_name_flac");
        let output =
            Output::open(&dir, false, 16_000, 1, Format::Flac, || "meet".to_string()).unwrap();
        assert_eq!(output.path(), Some(dir.join("meet.flac").as_path()));
        drop(output);
        assert!(
            fs::read(dir.join("meet.flac"))
                .unwrap()
                .starts_with(b"fLaC")
        );

        // The FLAC rate limit applies to automatic names too.
        let err = Output::open(&dir, false, 192_000, 1, Format::Flac, String::new)
            .err()
            .unwrap();
        assert_eq!(err.summary, "FLAC takes rates up to 96000 Hz, not 192000");
    }

    #[test]
    fn automatic_name_avoids_existing_files() {
        let dir = scratch_dir("auto_name_taken");
        fs::write(dir.join("chrome-2026-12-13_1624.wav"), b"keep").unwrap();
        fs::write(dir.join("chrome-2026-12-13_1624-2.wav"), b"keep").unwrap();
        let output = open(&dir, false).unwrap();
        assert_eq!(
            output.path(),
            Some(dir.join("chrome-2026-12-13_1624-3.wav").as_path())
        );
        assert_eq!(
            fs::read(dir.join("chrome-2026-12-13_1624.wav")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn auto_stem_is_zero_padded() {
        let t = LocalTime {
            year: 2026,
            month: 1,
            day: 5,
            hour: 9,
            minute: 3,
        };
        assert_eq!(auto_stem("slack", t), "slack-2026-01-05_0903");
    }

    #[test]
    fn app_label_comes_from_the_app_bundle() {
        let label = |path: &str| app_label("x.y", Some(Path::new(path)));
        assert_eq!(label("/Applications/Slack.app"), "slack");
        assert_eq!(label("/Applications/Google Chrome.app"), "google-chrome");
        assert_eq!(label("/Applications/zoom.us.app"), "zoom-us");
        assert_eq!(
            label("/Applications/Microsoft Teams (work).app"),
            "microsoft-teams-work"
        );
    }

    #[test]
    fn app_label_falls_back_to_the_bundle_id() {
        assert_eq!(app_label("com.google.Chrome", None), "chrome");
        assert_eq!(app_label("com.hnc.Discord", None), "discord");
        assert_eq!(app_label("...", None), "audiotail");
    }

    #[test]
    fn local_time_is_plausible() {
        let t = LocalTime::now();
        assert!(t.year >= 2024);
        assert!((1..=12).contains(&t.month));
        assert!((1..=31).contains(&t.day));
        assert!(t.hour < 24);
        assert!(t.minute < 60);
    }
}
