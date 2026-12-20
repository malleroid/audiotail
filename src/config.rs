//! The config file: defaults for the options and short names for apps.
//!
//! Read from `--config <PATH>`, else `$XDG_CONFIG_HOME/audiotail/config.toml`, else
//! `~/.config/audiotail/config.toml`; a missing default file is not an error. Values given on
//! the command line win over the file, and the file over the built-in defaults.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fmt, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, de};

use crate::output::Format;

pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 192_000;
pub const DEFAULT_RATE: u32 = 16_000;
/// The range of `--mic-gain`, in dB.
pub const MIC_GAIN_RANGE: std::ops::RangeInclusive<f32> = -40.0..=40.0;

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Default for `--rate`.
    #[serde(default, deserialize_with = "rate")]
    pub rate: Option<u32>,
    /// Default for `--stop-after-silence`, in minutes.
    pub stop_after_silence: Option<u32>,
    /// Default for `--mic` / `--no-mic`.
    pub mic: Option<bool>,
    /// Default for `--mic-gain`, in dB.
    #[serde(default, deserialize_with = "mic_gain")]
    pub mic_gain: Option<f32>,
    /// Where the interactive mode saves by default; `~` is expanded when loading.
    pub output_dir: Option<PathBuf>,
    /// The format of a file named automatically (`-o` given a directory).
    pub output_format: Option<OutputFormat>,
    /// Default for `--tee`, used only while the audio goes to stdout; `~` is expanded when
    /// loading.
    pub tee: Option<PathBuf>,
    /// Default for `--tee-rate`.
    #[serde(default, deserialize_with = "rate")]
    pub tee_rate: Option<u32>,
    /// Short names for `--app`.
    #[serde(default)]
    pub apps: BTreeMap<AppName, AppEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Wav,
    Flac,
}

impl From<OutputFormat> for Format {
    fn from(format: OutputFormat) -> Self {
        match format {
            OutputFormat::Wav => Format::Wav,
            OutputFormat::Flac => Format::Flac,
        }
    }
}

/// A short name for an app: lowercase letters, digits, `-` and `_`. It never contains a dot,
/// so it cannot be mistaken for a bundle ID.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppName(String);

impl AppName {
    pub fn is_valid(name: &str) -> bool {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    }
}

impl<'de> Deserialize<'de> for AppName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if Self::is_valid(&name) {
            Ok(Self(name))
        } else {
            Err(de::Error::custom(format!(
                "app name `{name}` may only use lowercase letters, digits, `-` and `_`"
            )))
        }
    }
}

/// The bundle IDs behind a short name, per OS.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AppEntry {
    #[serde(default, deserialize_with = "bundle_ids")]
    pub macos: Option<Vec<String>>,
    /// Accepted so that one file can serve several OSes; not used on macOS.
    #[serde(default)]
    #[allow(dead_code)]
    pub linux: Option<Vec<String>>,
}

fn mic_gain<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f32>, D::Error> {
    let gain = f32::deserialize(deserializer)?;
    if MIC_GAIN_RANGE.contains(&gain) {
        Ok(Some(gain))
    } else {
        Err(de::Error::custom(format!(
            "mic_gain must be from {} to {} dB, not {gain}",
            MIC_GAIN_RANGE.start(),
            MIC_GAIN_RANGE.end()
        )))
    }
}

fn rate<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let rate = u32::deserialize(deserializer)?;
    if (MIN_RATE..=MAX_RATE).contains(&rate) {
        Ok(Some(rate))
    } else {
        Err(de::Error::custom(format!(
            "rate must be from {MIN_RATE} to {MAX_RATE}, not {rate}"
        )))
    }
}

fn bundle_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<String>>, D::Error> {
    let ids = Vec::<String>::deserialize(deserializer)?;
    if let Some(id) = ids.iter().find(|id| !id.contains('.')) {
        return Err(de::Error::custom(format!(
            "`{id}` is not a bundle ID (bundle IDs contain a dot; see --list)"
        )));
    }
    Ok(Some(ids))
}

/// A config file that was found and read.
#[derive(Debug)]
pub struct Loaded {
    pub path: PathBuf,
    pub config: Config,
}

/// Why the config file could not be used: a summary and detail lines.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub summary: String,
    pub details: Vec<String>,
}

impl ConfigError {
    fn new(summary: impl fmt::Display, details: &[&str]) -> Self {
        Self {
            summary: summary.to_string(),
            details: details.iter().map(|d| d.to_string()).collect(),
        }
    }
}

/// The environment the config file is looked up in.
#[derive(Clone)]
pub struct Env {
    pub xdg_config_home: Option<OsString>,
    pub home: Option<OsString>,
}

impl Env {
    pub fn current() -> Self {
        Self {
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            home: std::env::var_os("HOME"),
        }
    }

    /// `$XDG_CONFIG_HOME/audiotail/config.toml` (only an absolute one counts, as the XDG spec
    /// says), else `~/.config/audiotail/config.toml`.
    pub fn default_path(&self) -> Option<PathBuf> {
        let base = match &self.xdg_config_home {
            Some(xdg) if Path::new(xdg).is_absolute() => PathBuf::from(xdg),
            _ => Path::new(self.home.as_ref()?).join(".config"),
        };
        Some(base.join("audiotail").join("config.toml"))
    }

    /// `~` and `~/...` with the home directory put in; anything else as it is.
    pub fn expand_tilde(&self, path: &Path) -> PathBuf {
        let Some(home) = &self.home else {
            return path.to_path_buf();
        };
        match path.strip_prefix("~") {
            Ok(rest) => Path::new(home).join(rest),
            Err(_) => path.to_path_buf(),
        }
    }
}

/// Reads the config file. `config_arg` is `--config`: a path, or `none` to read nothing.
/// Without it, the default file is read if it exists.
pub fn load(config_arg: Option<&OsStr>, env: &Env) -> Result<Option<Loaded>, ConfigError> {
    let (path, required) = match config_arg {
        Some(arg) if arg == "none" => return Ok(None),
        Some(arg) => (PathBuf::from(arg), true),
        None => match env.default_path() {
            Some(path) => (path, false),
            None => return Ok(None),
        },
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !required => return Ok(None),
        Err(e) => {
            return Err(ConfigError::new(
                format!("cannot read config file {}", path.display()),
                &[&e.to_string()],
            ));
        }
    };
    let mut config = parse(&text).map_err(|e| {
        ConfigError::new(
            format!("invalid config file {}", path.display()),
            &[e.trim_end()],
        )
    })?;
    config.output_dir = config.output_dir.map(|dir| env.expand_tilde(&dir));
    config.tee = config.tee.map(|path| env.expand_tilde(&path));
    Ok(Some(Loaded { path, config }))
}

/// Parses a config file; the error tells the line and column.
fn parse(text: &str) -> Result<Config, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

/// The apps given with `--app` as bundle IDs. A value with a dot is a bundle ID; one without
/// is a short name looked up in the config file. Also returns the short name when exactly one
/// `--app` was given and it was one, to name files after it.
pub fn resolve_apps(
    apps: &[String],
    loaded: Option<&Loaded>,
) -> Result<(Vec<String>, Option<String>), ConfigError> {
    let mut bundle_ids: Vec<String> = Vec::new();
    for app in apps {
        let ids = if app.contains('.') {
            vec![app.clone()]
        } else {
            look_up(app, loaded)?
        };
        for id in ids {
            if !bundle_ids.contains(&id) {
                bundle_ids.push(id);
            }
        }
    }
    let label = match apps {
        [app] if !app.contains('.') => Some(app.clone()),
        _ => None,
    };
    Ok((bundle_ids, label))
}

fn look_up(name: &str, loaded: Option<&Loaded>) -> Result<Vec<String>, ConfigError> {
    let Some(loaded) = loaded else {
        return Err(ConfigError::new(
            format!("`{name}` is not a bundle ID, and no config file is read"),
            &[
                "Bundle IDs contain a dot (see --list). A short name needs",
                &format!("an [apps.{name}] table in the config file."),
            ],
        ));
    };
    let path = loaded.path.display();
    let entry = loaded
        .config
        .apps
        .get(&AppName(name.to_string()))
        .ok_or_else(|| {
            ConfigError::new(
                format!("no app named `{name}` in {path}"),
                &[&format!(
                    "Add [apps.{name}] with macos = [\"<bundle ID>\"], or pass a bundle ID."
                )],
            )
        })?;
    match &entry.macos {
        Some(ids) if !ids.is_empty() => Ok(ids.clone()),
        _ => Err(ConfigError::new(
            format!("[apps.{name}] in {path} has no bundle IDs for macOS"),
            &["Add macos = [\"<bundle ID>\"] to it."],
        )),
    }
}

/// The short names with bundle IDs for macOS, for the interactive mode to list.
pub fn short_names(loaded: Option<&Loaded>) -> Vec<(String, Vec<String>)> {
    loaded
        .into_iter()
        .flat_map(|l| &l.config.apps)
        .filter_map(|(name, entry)| match &entry.macos {
            Some(ids) if !ids.is_empty() => Some((name.0.clone(), ids.clone())),
            _ => None,
        })
        .collect()
}

/// `text` with `[apps.<name>] macos = [<bundle_ids>]` added at the end, keeping everything else
/// (comments, order, spacing) as it is.
pub fn add_app(text: &str, name: &str, bundle_ids: &[String]) -> Result<String, String> {
    if !AppName::is_valid(name) {
        return Err(format!(
            "`{name}` may only use lowercase letters, digits, `-` and `_`"
        ));
    }
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let apps = doc
        .entry("apps")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        })
        .as_table_mut()
        .ok_or("`apps` in the config file is not a table")?;
    if apps.contains_key(name) {
        return Err(format!("[apps.{name}] is already in the config file"));
    }
    let mut entry = toml_edit::Table::new();
    entry.insert(
        "macos",
        toml_edit::value(bundle_ids.iter().collect::<toml_edit::Array>()),
    );
    apps.insert(name, toml_edit::Item::Table(entry));
    Ok(doc.to_string())
}

/// Adds a short name to the config file at `path`, creating the file (and its directory) if
/// needed.
pub fn save_app(path: &Path, name: &str, bundle_ids: &[String]) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let text = add_app(&text, name, bundle_ids)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn add_app_keeps_comments_and_order() {
        let text = "# my settings\nrate = 48000 # wideband\n\n[apps.meet]\n# browsers\nmacos = [\"com.google.Chrome\"]\n";
        let added = add_app(text, "slack", &["com.tinyspeck.slackmacgap".to_string()]).unwrap();
        assert_eq!(
            added,
            format!("{text}\n[apps.slack]\nmacos = [\"com.tinyspeck.slackmacgap\"]\n")
        );
        let config = parse(&added).unwrap();
        assert_eq!(config.rate, Some(48_000));
        assert_eq!(config.apps.len(), 2);
    }

    #[test]
    fn add_app_to_an_empty_or_missing_file() {
        let ids = ["us.zoom.xos".to_string(), "com.hnc.Discord".to_string()];
        let added = add_app("", "calls", &ids).unwrap();
        assert_eq!(
            added,
            "[apps.calls]\nmacos = [\"us.zoom.xos\", \"com.hnc.Discord\"]\n"
        );
        let config = parse(&added).unwrap();
        assert_eq!(
            config.apps[&AppName("calls".to_string())].macos.as_deref(),
            Some(&ids[..])
        );

        let added = add_app("rate = 8000\n", "zoom", &ids[..1]).unwrap();
        assert_eq!(
            added,
            "rate = 8000\n\n[apps.zoom]\nmacos = [\"us.zoom.xos\"]\n"
        );
    }

    #[test]
    fn add_app_refuses_bad_or_taken_names() {
        let ids = ["a.b".to_string()];
        let text = "[apps.meet]\nmacos = [\"a.b\"]\n";
        assert_eq!(
            add_app(text, "meet", &ids).unwrap_err(),
            "[apps.meet] is already in the config file"
        );
        assert!(
            add_app(text, "Meet", &ids)
                .unwrap_err()
                .contains("lowercase")
        );
        assert!(
            add_app(text, "a.b", &ids)
                .unwrap_err()
                .contains("lowercase")
        );
        assert!(add_app(text, "", &ids).is_err());
        assert_eq!(
            add_app("apps = 1\n", "x", &ids).unwrap_err(),
            "`apps` in the config file is not a table"
        );
        assert!(add_app("rate = \n", "x", &ids).is_err());
    }

    #[test]
    fn save_app_creates_the_file_and_its_directory() {
        let dir = scratch_dir("save_app");
        let path = dir.join("audiotail/config.toml");
        save_app(&path, "slack", &["com.tinyspeck.slackmacgap".to_string()]).unwrap();
        save_app(&path, "zoom", &["us.zoom.xos".to_string()]).unwrap();
        let loaded = load(Some(path.as_os_str()), &env(None, None))
            .unwrap()
            .unwrap();
        assert_eq!(
            short_names(Some(&loaded)),
            [
                (
                    "slack".to_string(),
                    vec!["com.tinyspeck.slackmacgap".to_string()]
                ),
                ("zoom".to_string(), vec!["us.zoom.xos".to_string()]),
            ]
        );
    }

    #[test]
    fn short_names_skip_entries_without_macos_ids() {
        let loaded = loaded(
            "[apps.a]\nmacos = [\"a.b\"]\n[apps.b]\nlinux = [\"b\"]\n[apps.c]\nmacos = []\n",
        );
        assert_eq!(
            short_names(Some(&loaded)),
            [("a".to_string(), vec!["a.b".to_string()])]
        );
        assert!(short_names(None).is_empty());
    }

    fn env(xdg: Option<&str>, home: Option<&str>) -> Env {
        Env {
            xdg_config_home: xdg.map(OsString::from),
            home: home.map(OsString::from),
        }
    }

    /// A fresh directory under `target/` for one test.
    fn scratch_dir(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-config")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn loaded(text: &str) -> Loaded {
        Loaded {
            path: PathBuf::from("config.toml"),
            config: parse(text).unwrap(),
        }
    }

    #[test]
    fn full_file_is_read() {
        let config = parse(
            r#"
            rate = 48000
            stop_after_silence = 15
            output_dir = "/rec"
            output_format = "flac"
            tee = "/rec/talk.flac"
            tee_rate = 48000

            [apps.meet]
            macos = ["com.google.Chrome", "com.vivaldi.Vivaldi"]

            [apps.slack]
            macos = ["com.tinyspeck.slackmacgap"]
            linux = ["slack"]
            "#,
        )
        .unwrap();
        assert_eq!(config.rate, Some(48_000));
        assert_eq!(config.stop_after_silence, Some(15));
        assert_eq!(config.output_dir, Some(PathBuf::from("/rec")));
        assert_eq!(config.output_format, Some(OutputFormat::Flac));
        assert_eq!(config.tee, Some(PathBuf::from("/rec/talk.flac")));
        assert_eq!(config.tee_rate, Some(48_000));
        assert_eq!(config.apps.len(), 2);
    }

    #[test]
    fn empty_file_sets_nothing() {
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn errors_tell_the_line_and_what_is_wrong() {
        let cases = [
            ("rate = 7999", "rate must be from 8000 to 192000, not 7999"),
            (
                "rate = 192001",
                "rate must be from 8000 to 192000, not 192001",
            ),
            (
                "rate = \"fast\"",
                "invalid type: string \"fast\", expected u32",
            ),
            ("stop_after_silence = -1", "-1"),
            ("stop_after_silence = 1.5", "expected u32"),
            (
                "output_format = \"mp3\"",
                "unknown variant `mp3`, expected `wav` or `flac`",
            ),
            ("rat = 16000", "unknown field `rat`"),
            (
                "tee_rate = 7999",
                "rate must be from 8000 to 192000, not 7999",
            ),
            (
                "mic_gain = 41",
                "mic_gain must be from -40 to 40 dB, not 41",
            ),
            (
                "mic_gain = -40.5",
                "mic_gain must be from -40 to 40 dB, not -40.5",
            ),
            (
                "mic = \"yes\"",
                "invalid type: string \"yes\", expected a boolean",
            ),
            (
                "[apps.Slack]\nmacos = [\"a.b\"]",
                "app name `Slack` may only use",
            ),
            (
                "[apps.\"a.b\"]\nmacos = [\"a.b\"]",
                "app name `a.b` may only use",
            ),
            ("rate = ", "TOML parse error"),
        ];
        for (text, expected) in cases {
            let text = format!("# comment\n{text}\n");
            let error = parse(&text).unwrap_err();
            assert!(error.contains("line 2"), "{text}: {error}");
            assert!(error.contains(expected), "{text}: {error}");
        }
        // Errors in a table point at the value inside it.
        let cases = [
            (
                "[apps.slack]\nmacos = [\"slack\"]",
                "`slack` is not a bundle ID",
            ),
            (
                "[apps.slack]\nwindows = [\"a.b\"]",
                "unknown field `windows`",
            ),
        ];
        for (text, expected) in cases {
            let text = format!("# comment\n{text}\n");
            let error = parse(&text).unwrap_err();
            assert!(error.contains("line 3"), "{text}: {error}");
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[test]
    fn default_path_prefers_an_absolute_xdg_config_home() {
        assert_eq!(
            env(Some("/xdg"), Some("/home/u")).default_path(),
            Some(PathBuf::from("/xdg/audiotail/config.toml"))
        );
        assert_eq!(
            env(None, Some("/home/u")).default_path(),
            Some(PathBuf::from("/home/u/.config/audiotail/config.toml"))
        );
        // Relative or empty values are ignored, as the XDG spec says.
        assert_eq!(
            env(Some("rel"), Some("/home/u")).default_path(),
            Some(PathBuf::from("/home/u/.config/audiotail/config.toml"))
        );
        assert_eq!(
            env(Some(""), Some("/home/u")).default_path(),
            Some(PathBuf::from("/home/u/.config/audiotail/config.toml"))
        );
        assert_eq!(env(None, None).default_path(), None);
    }

    #[test]
    fn missing_default_file_is_no_config() {
        let dir = scratch_dir("missing_default");
        let env = env(Some(dir.to_str().unwrap()), None);
        assert!(load(None, &env).unwrap().is_none());
    }

    #[test]
    fn default_file_under_xdg_config_home_is_read() {
        let dir = scratch_dir("xdg");
        fs::create_dir_all(dir.join("audiotail")).unwrap();
        fs::write(dir.join("audiotail/config.toml"), "rate = 48000\n").unwrap();
        let env = env(Some(dir.to_str().unwrap()), None);
        let loaded = load(None, &env).unwrap().unwrap();
        assert_eq!(loaded.path, dir.join("audiotail/config.toml"));
        assert_eq!(loaded.config.rate, Some(48_000));
    }

    #[test]
    fn config_none_reads_nothing() {
        let dir = scratch_dir("none");
        fs::create_dir_all(dir.join("audiotail")).unwrap();
        fs::write(dir.join("audiotail/config.toml"), "rate = 48000\n").unwrap();
        let env = env(Some(dir.to_str().unwrap()), None);
        assert!(load(Some(OsStr::new("none")), &env).unwrap().is_none());
    }

    #[test]
    fn config_path_is_read_and_must_exist() {
        let dir = scratch_dir("explicit");
        let path = dir.join("my.toml");
        fs::write(&path, "stop_after_silence = 5\n").unwrap();
        let env = env(None, None);
        let loaded = load(Some(path.as_os_str()), &env).unwrap().unwrap();
        assert_eq!(loaded.config.stop_after_silence, Some(5));

        let missing = dir.join("missing.toml");
        let error = load(Some(missing.as_os_str()), &env).unwrap_err();
        assert_eq!(
            error.summary,
            format!("cannot read config file {}", missing.display())
        );
    }

    #[test]
    fn broken_file_names_the_file() {
        let dir = scratch_dir("broken");
        let path = dir.join("config.toml");
        fs::write(&path, "rate = 1\n").unwrap();
        let error = load(Some(path.as_os_str()), &env(None, None)).unwrap_err();
        assert_eq!(
            error.summary,
            format!("invalid config file {}", path.display())
        );
        assert!(error.details[0].contains("line 1"), "{:?}", error.details);
    }

    #[test]
    fn tee_expands_the_home_directory() {
        let dir = scratch_dir("tee_tilde");
        let path = dir.join("config.toml");
        fs::write(&path, "tee = \"~/rec/\"").unwrap();
        let loaded = load(Some(path.as_os_str()), &env(None, Some("/home/u")))
            .unwrap()
            .unwrap();
        assert_eq!(loaded.config.tee, Some(PathBuf::from("/home/u/rec/")));
    }

    #[test]
    fn output_dir_expands_the_home_directory() {
        let dir = scratch_dir("tilde");
        let path = dir.join("config.toml");
        let read = |text: &str| {
            fs::write(&path, text).unwrap();
            load(Some(path.as_os_str()), &env(None, Some("/home/u")))
                .unwrap()
                .unwrap()
                .config
                .output_dir
                .unwrap()
        };
        assert_eq!(read("output_dir = \"~/rec\""), PathBuf::from("/home/u/rec"));
        assert_eq!(read("output_dir = \"~\""), PathBuf::from("/home/u"));
        assert_eq!(read("output_dir = \"/abs\""), PathBuf::from("/abs"));
        assert_eq!(read("output_dir = \"~other/x\""), PathBuf::from("~other/x"));
    }

    #[test]
    fn bundle_ids_pass_through_and_short_names_are_looked_up() {
        let loaded = loaded(
            r#"
            [apps.meet]
            macos = ["com.google.Chrome", "com.vivaldi.Vivaldi"]
            "#,
        );
        let (ids, label) = resolve_apps(&["meet".to_string()], Some(&loaded)).unwrap();
        assert_eq!(ids, ["com.google.Chrome", "com.vivaldi.Vivaldi"]);
        assert_eq!(label.as_deref(), Some("meet"));

        let (ids, label) = resolve_apps(&["us.zoom.xos".to_string()], Some(&loaded)).unwrap();
        assert_eq!(ids, ["us.zoom.xos"]);
        assert_eq!(label, None);

        // Mixed, with a duplicate: kept once, in order; several apps get no label.
        let (ids, label) = resolve_apps(
            &["com.google.Chrome".to_string(), "meet".to_string()],
            Some(&loaded),
        )
        .unwrap();
        assert_eq!(ids, ["com.google.Chrome", "com.vivaldi.Vivaldi"]);
        assert_eq!(label, None);
    }

    #[test]
    fn unknown_short_names_are_errors() {
        let loaded = loaded(
            r#"
            [apps.meet]
            macos = ["com.google.Chrome"]

            [apps.slack]
            linux = ["slack"]

            [apps.empty]
            macos = []
            "#,
        );
        let error = resolve_apps(&["zoom".to_string()], Some(&loaded)).unwrap_err();
        assert_eq!(error.summary, "no app named `zoom` in config.toml");

        let error = resolve_apps(&["slack".to_string()], Some(&loaded)).unwrap_err();
        assert_eq!(
            error.summary,
            "[apps.slack] in config.toml has no bundle IDs for macOS"
        );
        let error = resolve_apps(&["empty".to_string()], Some(&loaded)).unwrap_err();
        assert_eq!(
            error.summary,
            "[apps.empty] in config.toml has no bundle IDs for macOS"
        );

        let error = resolve_apps(&["meet".to_string()], None).unwrap_err();
        assert_eq!(
            error.summary,
            "`meet` is not a bundle ID, and no config file is read"
        );
    }
}
