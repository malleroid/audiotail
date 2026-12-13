//! Where the audio goes: stdout, or a file given with `-o` (WAV when it ends in `.wav`, raw
//! s16le otherwise).

use std::{
    ffi::{c_char, c_int, c_long},
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::{pcm, wav::WavWriter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Wav,
}

impl Format {
    pub fn for_path(path: &Path) -> Self {
        match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("wav") => Self::Wav,
            _ => Self::Raw,
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Wav => "wav",
        }
    }
}

enum Sink {
    Stdout(io::StdoutLock<'static>),
    Raw(File),
    Wav(WavWriter<File>),
}

/// An open destination for s16le mono samples.
pub struct Output {
    sink: Sink,
    /// The file's path, or `None` for stdout.
    path: Option<PathBuf>,
    bytes: Vec<u8>,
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

    /// Opens `path` for writing at `sample_rate`. `-` is stdout. An existing directory gets a
    /// file named `<auto_stem>.wav` (or `<auto_stem>-2.wav`, ... when that exists). An existing
    /// file is an error unless `force` is set.
    pub fn open(
        path: &Path,
        force: bool,
        sample_rate: u32,
        auto_stem: impl FnOnce() -> String,
    ) -> Result<Self, OpenError> {
        if path.as_os_str() == "-" {
            return Ok(Self::stdout());
        }
        let (file, path, format) = if path.is_dir() {
            let format = Format::Wav;
            let (file, path) = create_unique(path, &auto_stem(), format.extension())?;
            (file, path, format)
        } else {
            let file = create(path, force)?;
            (file, path.to_path_buf(), Format::for_path(path))
        };
        let sink = match format {
            Format::Raw => Sink::Raw(file),
            Format::Wav => {
                Sink::Wav(WavWriter::new(file, sample_rate).map_err(|e| write_failed(&path, &e))?)
            }
        };
        Ok(Self::new(sink, Some(path)))
    }

    fn new(sink: Sink, path: Option<PathBuf>) -> Self {
        Self {
            sink,
            path,
            bytes: Vec::new(),
        }
    }

    /// The file's path, or `None` for stdout.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes `samples` as s16le. Returns `false` when a WAV file reached its size limit and
    /// takes no more.
    pub fn write(&mut self, samples: &[f32]) -> io::Result<bool> {
        self.bytes.clear();
        pcm::append_s16le(samples, &mut self.bytes);
        match &mut self.sink {
            Sink::Stdout(out) => out.write_all(&self.bytes).and_then(|()| out.flush())?,
            Sink::Raw(file) => file.write_all(&self.bytes)?,
            Sink::Wav(wav) => return wav.write(&self.bytes),
        }
        Ok(true)
    }

    /// Flushes, and for WAV writes the final lengths into the header.
    pub fn finish(&mut self) -> io::Result<()> {
        match &mut self.sink {
            Sink::Stdout(out) => out.flush(),
            Sink::Raw(file) => file.flush(),
            Sink::Wav(wav) => wav.finish(),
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
        #[repr(C)]
        struct Tm {
            sec: c_int,
            min: c_int,
            hour: c_int,
            mday: c_int,
            mon: c_int,
            year: c_int,
            wday: c_int,
            yday: c_int,
            isdst: c_int,
            gmtoff: c_long,
            zone: *mut c_char,
        }
        unsafe extern "C" {
            fn time(out: *mut i64) -> i64;
            fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
        }
        let mut tm = std::mem::MaybeUninit::<Tm>::zeroed();
        let tm = unsafe {
            let now = time(std::ptr::null_mut());
            localtime_r(&now, tm.as_mut_ptr());
            tm.assume_init()
        };
        Self {
            year: tm.year + 1900,
            month: (tm.mon + 1) as u32,
            day: tm.mday as u32,
            hour: tm.hour as u32,
            minute: tm.min as u32,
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
        Output::open(path, force, 16_000, || "chrome-2026-12-13_1624".to_string())
    }

    #[test]
    fn format_follows_the_extension() {
        assert_eq!(Format::for_path(Path::new("a.wav")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("dir/A.WAV")), Format::Wav);
        assert_eq!(Format::for_path(Path::new("a.Wav")), Format::Wav);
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
    }

    #[test]
    fn wav_file_gets_a_header_and_raw_file_does_not() {
        let dir = scratch_dir("wav_and_raw");
        let samples = [0.5, -0.5];

        let wav = dir.join("a.wav");
        let mut output = open(&wav, false).unwrap();
        output.write(&samples).unwrap();
        output.finish().unwrap();
        drop(output);
        let bytes = fs::read(&wav).unwrap();
        assert_eq!(bytes[..44], crate::wav::header(16_000, 4));
        assert_eq!(bytes[44..], [0x00, 0x40, 0x00, 0xc0]);

        let raw = dir.join("a.raw");
        let mut output = open(&raw, false).unwrap();
        output.write(&samples).unwrap();
        output.finish().unwrap();
        drop(output);
        assert_eq!(fs::read(&raw).unwrap(), [0x00, 0x40, 0x00, 0xc0]);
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
        assert_eq!(bytes, crate::wav::header(16_000, 0));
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
