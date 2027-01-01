#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod app_list;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod auto_stop;
#[cfg(target_os = "macos")]
mod capture;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod clock;
mod config;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod events;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod flac;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod interactive;
#[cfg(target_os = "macos")]
mod launch_services;
mod log;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod mix;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod output;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod pcm;
#[cfg(target_os = "macos")]
mod processes;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod resample;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod restart;
#[cfg(target_os = "macos")]
mod run;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod silence;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod status;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod stdout_queue;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod targets;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod timeline;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod tracks;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod wav;

use std::{
    ffi::OsString,
    io::{self, IsTerminal},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use clap::{
    ArgGroup, CommandFactory, Parser, builder::NonEmptyStringValueParser, error::ErrorKind,
};

use crate::output::Format;

/// Stream the audio of selected apps to stdout as PCM.
///
/// Writes s16le mono at --rate; logs go to stderr. Without --app, run from a terminal, asks
/// which apps to record and where to save them.
#[derive(Parser, Debug)]
#[command(version, group = ArgGroup::new("file").args(["output", "tee"]).multiple(true))]
struct Args {
    /// List the processes known to Core Audio and exit.
    #[arg(long)]
    list: bool,

    /// Bundle ID of the app to capture (the app itself, not its helpers), or a short name from
    /// the config file. Repeatable.
    ///
    /// Captures the processes whose executable is inside the app's .app bundle, or whose
    /// bundle ID is this one or starts with it followed by a dot. A value without a dot is a
    /// short name, defined as [apps.<NAME>] in the config file. Without --app, the apps are
    /// asked for when run from a terminal.
    #[arg(
        long = "app",
        value_name = "BUNDLE_ID|NAME",
        value_parser = NonEmptyStringValueParser::new(),
    )]
    apps: Vec<String>,

    /// Interval between re-scans of the processes, in milliseconds.
    #[arg(
        long,
        value_name = "MS",
        default_value_t = 1000,
        value_parser = clap::value_parser!(u64).range(1..),
    )]
    poll_ms: u64,

    /// Sample rate of the output, in Hz [default: rate in the config file, else 16000].
    #[arg(
        long,
        value_name = "HZ",
        value_parser = clap::value_parser!(u32)
            .range(i64::from(config::MIN_RATE)..=i64::from(config::MAX_RATE)),
    )]
    rate: Option<u32>,

    /// Write to this file instead of stdout; `-` is stdout.
    ///
    /// A name ending in .wav gets a WAV file, .flac a FLAC file (rates up to 96000 Hz), any
    /// other a raw one (s16le mono, no header). An existing directory gets a file named after
    /// the app and the start time, in output_format from the config file (default wav).
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Overwrite the file given with --output or --tee if it exists.
    #[arg(long, requires = "file")]
    force: bool,

    /// Also write the audio to this file while streaming it to stdout [default: tee in the
    /// config file, while writing to stdout].
    ///
    /// The file follows the rules of --output (.wav, .flac, else raw; a directory gets an
    /// automatic name), at --tee-rate. Not with --output FILE. If the reader of stdout goes
    /// away, the recording goes on into the file; if it falls more than 10 s behind, audio is
    /// skipped on stdout rather than in the file.
    #[arg(long, value_name = "FILE", overrides_with = "no_tee")]
    tee: Option<PathBuf>,

    /// Do not write the file of --tee, even if the config file says so.
    #[arg(long, overrides_with = "tee")]
    no_tee: bool,

    /// Sample rate of the file of --tee, in Hz [default: tee_rate in the config file, else
    /// --rate].
    #[arg(
        long,
        value_name = "HZ",
        value_parser = clap::value_parser!(u32)
            .range(i64::from(config::MIN_RATE)..=i64::from(config::MAX_RATE)),
    )]
    tee_rate: Option<u32>,

    /// Stop after this many minutes without sound; 0 never stops [default:
    /// stop_after_silence in the config file, else 0].
    ///
    /// Sound is a peak of -60 dBFS or more. The count starts at the first sound, so waiting
    /// for a meeting to begin does not stop the recording.
    #[arg(long, value_name = "MINUTES")]
    stop_after_silence: Option<u32>,

    /// Write what happens while recording to this file as JSON Lines, such as when the first
    /// sample was captured.
    ///
    /// Appends to the file, creating it if needed; a FIFO or /dev/fd/<N> works too (for
    /// example `--events /dev/fd/3 3> >(command)` in bash or zsh). See the README for the
    /// events.
    #[arg(long, value_name = "PATH")]
    events: Option<PathBuf>,

    /// Read this config file instead of the default one; `none` reads none.
    ///
    /// The default is $XDG_CONFIG_HOME/audiotail/config.toml, else
    /// ~/.config/audiotail/config.toml, if it exists.
    #[arg(long, value_name = "PATH|none")]
    config: Option<OsString>,

    /// Also record the default input device (the microphone), mixed into the apps' audio
    /// [default: mic in the config file, else off].
    ///
    /// Needs the microphone permission for the terminal app. Use headphones: through
    /// speakers, the microphone picks up the apps' audio again.
    #[arg(long, overrides_with = "no_mic")]
    mic: bool,

    /// Do not record the microphone, even if the config file says so.
    #[arg(long, overrides_with = "mic")]
    no_mic: bool,

    /// Raise (or, below 0, lower) the microphone by this many dB before mixing [default:
    /// mic_gain in the config file, else 0].
    #[arg(
        long,
        value_name = "DB",
        allow_negative_numbers = true,
        value_parser = parse_mic_gain,
    )]
    mic_gain: Option<f32>,
}

fn parse_mic_gain(value: &str) -> Result<f32, String> {
    let gain: f32 = value
        .parse()
        .map_err(|_| format!("`{value}` is not a number"))?;
    if config::MIC_GAIN_RANGE.contains(&gain) {
        Ok(gain)
    } else {
        Err(format!(
            "must be from {} to {}",
            config::MIC_GAIN_RANGE.start(),
            config::MIC_GAIN_RANGE.end()
        ))
    }
}

/// What to capture and where to write it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct CaptureOptions {
    pub bundle_ids: Vec<String>,
    /// The short name the app was given by, when a single one was.
    pub app_label: Option<String>,
    pub poll_interval: Duration,
    pub output_rate: u32,
    pub output: Option<PathBuf>,
    /// A file written as well as stdout (`output` is then `None`).
    pub tee: Option<PathBuf>,
    pub tee_rate: u32,
    /// The format of a file named automatically.
    pub dir_format: Format,
    pub force: bool,
    /// How long silence may last before stopping; `None` never stops.
    pub stop_after_silence: Option<Duration>,
    /// The microphone's gain in dB when it is recorded; `None` leaves it out.
    pub mic_gain_db: Option<f32>,
    /// `--events`.
    pub events: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.list {
        return list();
    }
    if let Err(e) = check_tee(&args) {
        Args::command().error(ErrorKind::ArgumentConflict, e).exit();
    }
    if args.apps.is_empty()
        && !interactive::should_start(
            &args.apps,
            io::stderr().is_terminal(),
            std::fs::File::open("/dev/tty").is_ok(),
        )
    {
        Args::command()
            .error(
                ErrorKind::MissingRequiredArgument,
                "--app <BUNDLE_ID|NAME> is required when not run from a terminal",
            )
            .exit();
    }
    let loaded = match config::load(args.config.as_deref(), &config::Env::current()) {
        Ok(loaded) => loaded,
        Err(e) => return config_error(&e),
    };
    if args.apps.is_empty() {
        return match ask(args, loaded) {
            Ok(options) => capture(options),
            Err(code) => code,
        };
    }
    match capture_options(args, loaded.as_ref()) {
        Ok(options) => capture(options),
        Err(e) => config_error(&e),
    }
}

/// `--tee` writes stdout to a file as well, so the audio must go to stdout.
fn check_tee(args: &Args) -> Result<(), &'static str> {
    let Some(tee) = &args.tee else {
        return Ok(());
    };
    if tee.as_os_str() == "-" {
        return Err("--tee takes a file or a directory, not -");
    }
    match &args.output {
        Some(output) if output.as_os_str() != "-" => {
            Err("--tee cannot be used with --output FILE; the audio must go to stdout")
        }
        _ => Ok(()),
    }
}

/// Whether the audio goes to stdout: without `--output`, or with `--output -`.
fn writes_to_stdout(output: Option<&std::path::Path>) -> bool {
    output.is_none_or(|o| o.as_os_str() == "-")
}

/// The file for `--tee`: off with `--no-tee`, else `--tee`, else the config file's while the
/// audio goes to stdout.
fn resolve_tee(args: &Args, file: Option<&config::Config>, to_stdout: bool) -> Option<PathBuf> {
    if args.no_tee {
        return None;
    }
    args.tee
        .clone()
        .or_else(|| file.and_then(|f| f.tee.clone()).filter(|_| to_stdout))
}

fn config_error(e: &config::ConfigError) -> ExitCode {
    let details: Vec<&str> = e.details.iter().map(String::as_str).collect();
    log::error(&e.summary, &details);
    ExitCode::FAILURE
}

/// The options from the command line, with the config file filling in what it leaves out.
fn capture_options(
    args: Args,
    loaded: Option<&config::Loaded>,
) -> Result<CaptureOptions, config::ConfigError> {
    let file = loaded.map(|l| &l.config);
    let (bundle_ids, app_label) = config::resolve_apps(&args.apps, loaded)?;
    let stop_minutes = args
        .stop_after_silence
        .or(file.and_then(|f| f.stop_after_silence))
        .unwrap_or(0);
    let mic = if args.mic {
        true
    } else if args.no_mic {
        false
    } else {
        file.and_then(|f| f.mic).unwrap_or(false)
    };
    let output_rate = args
        .rate
        .or(file.and_then(|f| f.rate))
        .unwrap_or(config::DEFAULT_RATE);
    let tee = resolve_tee(&args, file, writes_to_stdout(args.output.as_deref()));
    Ok(CaptureOptions {
        bundle_ids,
        app_label,
        poll_interval: Duration::from_millis(args.poll_ms),
        output_rate,
        tee,
        tee_rate: args
            .tee_rate
            .or(file.and_then(|f| f.tee_rate))
            .unwrap_or(output_rate),
        events: args.events,
        output: args.output,
        dir_format: file
            .and_then(|f| f.output_format)
            .map_or(Format::Wav, Format::from),
        force: args.force,
        stop_after_silence: (stop_minutes > 0)
            .then(|| Duration::from_secs(u64::from(stop_minutes) * 60)),
        mic_gain_db: mic.then(|| {
            args.mic_gain
                .or(file.and_then(|f| f.mic_gain))
                .unwrap_or(0.0)
        }),
    })
}

#[cfg(target_os = "macos")]
fn ask(args: Args, loaded: Option<config::Loaded>) -> Result<CaptureOptions, ExitCode> {
    interactive::run(args, loaded)
}

#[cfg(not(target_os = "macos"))]
fn ask(_args: Args, _loaded: Option<config::Loaded>) -> Result<CaptureOptions, ExitCode> {
    log::error("only macOS is supported", &[]);
    Err(ExitCode::FAILURE)
}

#[cfg(target_os = "macos")]
fn capture(options: CaptureOptions) -> ExitCode {
    run::run(options)
}

#[cfg(not(target_os = "macos"))]
fn capture(_options: CaptureOptions) -> ExitCode {
    log::error("only macOS is supported", &[]);
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
fn list() -> ExitCode {
    let mut procs = match processes::list() {
        Ok(procs) => procs,
        Err(e) => {
            log::error(&e, &[]);
            return ExitCode::FAILURE;
        }
    };
    procs.sort_by(|a, b| a.bundle_id.cmp(&b.bundle_id).then(a.pid.cmp(&b.pid)));

    println!("PID\tINPUT\tOUTPUT\tBUNDLE_ID\tPATH");
    for p in procs {
        println!(
            "{}\t{}\t{}\t{}\t{}",
            p.pid.map_or_else(|| "?".to_string(), |pid| pid.to_string()),
            if p.running_input { "yes" } else { "no" },
            if p.running_output { "yes" } else { "no" },
            if p.bundle_id.is_empty() {
                "-".to_string()
            } else {
                escape_tsv_field(&p.bundle_id)
            },
            p.path
                .as_deref()
                .map_or_else(|| "-".to_string(), escape_tsv_field),
        );
    }
    ExitCode::SUCCESS
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn escape_tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
fn list() -> ExitCode {
    log::error("only macOS is supported", &[]);
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::PathBuf, time::Duration};

    use clap::{CommandFactory, Parser};

    use super::{
        Args, CaptureOptions, Format, capture_options, check_tee, config, escape_tsv_field,
    };

    #[test]
    fn args_definition_is_valid() {
        Args::command().debug_assert();
    }

    #[test]
    fn app_may_be_left_out_for_the_interactive_mode() {
        assert!(Args::try_parse_from(["audiotail"]).unwrap().apps.is_empty());
        assert!(Args::try_parse_from(["audiotail", "--list"]).is_ok());
    }

    #[test]
    fn app_is_repeatable_and_poll_has_a_default() {
        let args =
            Args::try_parse_from(["audiotail", "--app", "com.hnc.Discord", "--app", "us.zoom"])
                .unwrap();
        assert_eq!(args.apps, ["com.hnc.Discord", "us.zoom"]);
        assert_eq!(args.poll_ms, 1000);
        assert_eq!(args.rate, None);
    }

    #[test]
    fn stop_after_silence_takes_whole_minutes() {
        let parse = |minutes: &str| {
            Args::try_parse_from(["audiotail", "--app", "a.b", "--stop-after-silence", minutes])
        };
        assert_eq!(
            Args::try_parse_from(["audiotail", "--app", "a.b"])
                .unwrap()
                .stop_after_silence,
            None
        );
        assert_eq!(parse("15").unwrap().stop_after_silence, Some(15));
        assert_eq!(parse("0").unwrap().stop_after_silence, Some(0));
        assert!(parse("15m").is_err());
        assert!(parse("1.5").is_err());
        assert!(parse("-1").is_err());
    }

    #[test]
    fn rate_outside_the_range_is_rejected() {
        let parse =
            |rate: &str| Args::try_parse_from(["audiotail", "--app", "a.b", "--rate", rate]);
        assert!(parse("7999").is_err());
        assert!(parse("192001").is_err());
        assert_eq!(parse("8000").unwrap().rate, Some(8_000));
        assert_eq!(parse("192000").unwrap().rate, Some(192_000));
    }

    fn options(args: &[&str], config: Option<&str>) -> CaptureOptions {
        let args = Args::try_parse_from([&["audiotail"], args].concat()).unwrap();
        let loaded = config.map(|text| config::Loaded {
            path: PathBuf::from("config.toml"),
            config: toml::from_str(text).unwrap(),
        });
        capture_options(args, loaded.as_ref()).unwrap()
    }

    #[test]
    fn built_in_defaults_apply_without_a_config_file() {
        let o = options(&["--app", "a.b"], None);
        assert_eq!(o.output_rate, 16_000);
        assert_eq!(o.stop_after_silence, None);
        assert_eq!(o.dir_format, Format::Wav);
        assert_eq!(o.bundle_ids, ["a.b"]);
        assert_eq!(o.app_label, None);
    }

    #[test]
    fn config_file_overrides_the_built_in_defaults() {
        let file = "rate = 48000\nstop_after_silence = 15\noutput_format = \"flac\"\n";
        let o = options(&["--app", "a.b"], Some(file));
        assert_eq!(o.output_rate, 48_000);
        assert_eq!(o.stop_after_silence, Some(Duration::from_secs(15 * 60)));
        assert_eq!(o.dir_format, Format::Flac);
    }

    #[test]
    fn command_line_overrides_the_config_file() {
        let file = "rate = 48000\nstop_after_silence = 15\n";
        let o = options(
            &[
                "--app",
                "a.b",
                "--rate",
                "8000",
                "--stop-after-silence",
                "0",
            ],
            Some(file),
        );
        assert_eq!(o.output_rate, 8_000);
        // 0 on the command line turns off a limit set in the file.
        assert_eq!(o.stop_after_silence, None);
    }

    #[test]
    fn mic_is_off_unless_asked_for() {
        assert_eq!(options(&["--app", "a.b"], None).mic_gain_db, None);
        assert_eq!(
            options(&["--app", "a.b", "--mic"], None).mic_gain_db,
            Some(0.0)
        );
        assert_eq!(
            options(&["--app", "a.b", "--mic", "--mic-gain", "-6.5"], None).mic_gain_db,
            Some(-6.5)
        );
        // A gain alone does not turn the microphone on.
        assert_eq!(
            options(&["--app", "a.b", "--mic-gain", "6"], None).mic_gain_db,
            None
        );
    }

    #[test]
    fn mic_settings_come_from_the_config_file_and_the_command_line_wins() {
        let file = "mic = true\nmic_gain = 12\n";
        assert_eq!(
            options(&["--app", "a.b"], Some(file)).mic_gain_db,
            Some(12.0)
        );
        assert_eq!(
            options(&["--app", "a.b", "--mic-gain", "3"], Some(file)).mic_gain_db,
            Some(3.0)
        );
        assert_eq!(
            options(&["--app", "a.b", "--no-mic"], Some(file)).mic_gain_db,
            None
        );
        // The last of --mic and --no-mic wins.
        assert_eq!(
            options(&["--app", "a.b", "--no-mic", "--mic"], Some(file)).mic_gain_db,
            Some(12.0)
        );
        assert_eq!(
            options(&["--app", "a.b", "--mic", "--no-mic"], None).mic_gain_db,
            None
        );
    }

    #[test]
    fn mic_gain_outside_the_range_is_rejected() {
        let parse =
            |gain: &str| Args::try_parse_from(["audiotail", "--app", "a.b", "--mic-gain", gain]);
        assert!(parse("40.1").is_err());
        assert!(parse("-41").is_err());
        assert!(parse("loud").is_err());
        assert_eq!(parse("-40").unwrap().mic_gain, Some(-40.0));
        assert_eq!(parse("40").unwrap().mic_gain, Some(40.0));
    }

    #[test]
    fn tee_needs_the_audio_on_stdout() {
        let check = |list: &[&str]| {
            let args =
                Args::try_parse_from([&["audiotail", "--app", "a.b"], list].concat()).unwrap();
            check_tee(&args)
        };
        assert!(check(&["--tee", "rec.flac"]).is_ok());
        assert!(check(&["--tee", "rec.flac", "-o", "-"]).is_ok());
        assert!(check(&["--tee", "rec.flac", "-o", "a.wav"]).is_err());
        assert!(check(&["--tee", "-"]).is_err());
        assert!(check(&["-o", "a.wav"]).is_ok());
    }

    #[test]
    fn force_needs_a_file() {
        let parse =
            |list: &[&str]| Args::try_parse_from([&["audiotail", "--app", "a.b"], list].concat());
        assert!(parse(&["--force"]).is_err());
        assert!(parse(&["--force", "-o", "a.wav"]).is_ok());
        assert!(parse(&["--force", "--tee", "a.wav"]).is_ok());
    }

    #[test]
    fn tee_rate_follows_the_rate_unless_set() {
        let o = options(&["--app", "a.b", "--rate", "8000", "--tee", "a.flac"], None);
        assert_eq!(o.tee.as_deref(), Some(std::path::Path::new("a.flac")));
        assert_eq!(o.tee_rate, 8_000);
        let o = options(
            &["--app", "a.b", "--tee", "a.flac", "--tee-rate", "48000"],
            Some("tee_rate = 44100\n"),
        );
        assert_eq!(o.tee_rate, 48_000);
        let o = options(
            &["--app", "a.b", "--tee", "a.flac"],
            Some("tee_rate = 44100\n"),
        );
        assert_eq!(o.tee_rate, 44_100);
        assert_eq!(options(&["--app", "a.b"], None).tee, None);
    }

    #[test]
    fn tee_from_the_config_file_applies_only_on_stdout() {
        let file = Some("tee = \"/rec/\"\n");
        let rec = Some(PathBuf::from("/rec/"));
        assert_eq!(options(&["--app", "a.b"], file).tee, rec);
        assert_eq!(options(&["--app", "a.b", "-o", "-"], file).tee, rec);
        assert_eq!(options(&["--app", "a.b", "-o", "a.wav"], file).tee, None);
        assert_eq!(options(&["--app", "a.b", "--no-tee"], file).tee, None);
        assert_eq!(
            options(&["--app", "a.b", "--tee", "b.wav"], file).tee,
            Some(PathBuf::from("b.wav"))
        );
        // The last of --tee and --no-tee wins.
        assert_eq!(
            options(&["--app", "a.b", "--tee", "b.wav", "--no-tee"], file).tee,
            None
        );
        assert_eq!(
            options(&["--app", "a.b", "--no-tee", "--tee", "b.wav"], file).tee,
            Some(PathBuf::from("b.wav"))
        );
    }

    #[test]
    fn short_name_is_resolved_and_names_the_files() {
        let file = "[apps.meet]\nmacos = [\"com.google.Chrome\"]\n";
        let o = options(&["--app", "meet"], Some(file));
        assert_eq!(o.bundle_ids, ["com.google.Chrome"]);
        assert_eq!(o.app_label.as_deref(), Some("meet"));
    }

    #[test]
    fn config_takes_a_path_or_none() {
        let parse = |value: &str| {
            Args::try_parse_from(["audiotail", "--app", "a.b", "--config", value])
                .unwrap()
                .config
        };
        assert_eq!(parse("none"), Some(OsString::from("none")));
        assert_eq!(parse("my.toml"), Some(OsString::from("my.toml")));
    }

    #[test]
    fn empty_app_and_zero_poll_are_rejected() {
        assert!(Args::try_parse_from(["audiotail", "--app", ""]).is_err());
        assert!(Args::try_parse_from(["audiotail", "--app", "a.b", "--poll-ms", "0"]).is_err());
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(
            escape_tsv_field("/Applications/Slack.app/Contents/MacOS/Slack"),
            "/Applications/Slack.app/Contents/MacOS/Slack"
        );
    }

    #[test]
    fn delimiters_and_backslash_are_escaped() {
        assert_eq!(escape_tsv_field("a\tb\nc\rd\\e"), "a\\tb\\nc\\rd\\\\e");
    }
}
