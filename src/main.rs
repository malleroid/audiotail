#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod auto_stop;
#[cfg(target_os = "macos")]
mod capture;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod flac;
#[cfg(target_os = "macos")]
mod launch_services;
mod log;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod output;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod pcm;
#[cfg(target_os = "macos")]
mod processes;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod resample;
#[cfg(target_os = "macos")]
mod run;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod silence;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod targets;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod wav;

use std::{path::PathBuf, process::ExitCode, time::Duration};

use clap::{Parser, builder::NonEmptyStringValueParser};

/// Stream the audio of selected apps to stdout as PCM.
///
/// Writes s16le mono at --rate; logs go to stderr.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// List the processes known to Core Audio and exit.
    #[arg(long)]
    list: bool,

    /// Bundle ID of the app to capture (the app itself, not its helpers). Repeatable.
    ///
    /// Captures the processes whose executable is inside the app's .app bundle, or whose
    /// bundle ID is this one or starts with it followed by a dot.
    #[arg(
        long = "app",
        value_name = "BUNDLE_ID",
        required_unless_present = "list",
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

    /// Sample rate of the output, in Hz.
    #[arg(
        long,
        value_name = "HZ",
        default_value_t = 16_000,
        value_parser = clap::value_parser!(u32).range(8_000..=192_000),
    )]
    rate: u32,

    /// Write to this file instead of stdout; `-` is stdout.
    ///
    /// A name ending in .wav gets a WAV file, .flac a FLAC file (rates up to 96000 Hz), any
    /// other a raw one (s16le mono, no header). An existing directory gets a WAV file named
    /// after the app and the start time.
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Overwrite the file given with --output if it exists.
    #[arg(long, requires = "output")]
    force: bool,

    /// Stop after this many minutes without sound; 0 never stops.
    ///
    /// Sound is a peak of -60 dBFS or more. The count starts at the first sound, so waiting
    /// for a meeting to begin does not stop the recording.
    #[arg(long, value_name = "MINUTES", default_value_t = 0)]
    stop_after_silence: u32,
}

/// What to capture and where to write it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct CaptureOptions {
    pub bundle_ids: Vec<String>,
    pub poll_interval: Duration,
    pub output_rate: u32,
    pub output: Option<PathBuf>,
    pub force: bool,
    /// How long silence may last before stopping; `None` never stops.
    pub stop_after_silence: Option<Duration>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.list {
        return list();
    }
    capture(CaptureOptions {
        bundle_ids: args.apps,
        poll_interval: Duration::from_millis(args.poll_ms),
        output_rate: args.rate,
        output: args.output,
        force: args.force,
        stop_after_silence: (args.stop_after_silence > 0)
            .then(|| Duration::from_secs(u64::from(args.stop_after_silence) * 60)),
    })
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

    println!("PID\tOUTPUT\tBUNDLE_ID\tPATH");
    for p in procs {
        println!(
            "{}\t{}\t{}\t{}",
            p.pid.map_or_else(|| "?".to_string(), |pid| pid.to_string()),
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
    use clap::{CommandFactory, Parser};

    use super::{Args, escape_tsv_field};

    #[test]
    fn args_definition_is_valid() {
        Args::command().debug_assert();
    }

    #[test]
    fn app_is_required_without_list() {
        assert!(Args::try_parse_from(["audiotail"]).is_err());
        assert!(Args::try_parse_from(["audiotail", "--list"]).is_ok());
    }

    #[test]
    fn app_is_repeatable_and_poll_has_a_default() {
        let args =
            Args::try_parse_from(["audiotail", "--app", "com.hnc.Discord", "--app", "us.zoom"])
                .unwrap();
        assert_eq!(args.apps, ["com.hnc.Discord", "us.zoom"]);
        assert_eq!(args.poll_ms, 1000);
        assert_eq!(args.rate, 16_000);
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
            0
        );
        assert_eq!(parse("15").unwrap().stop_after_silence, 15);
        assert_eq!(parse("0").unwrap().stop_after_silence, 0);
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
        assert_eq!(parse("8000").unwrap().rate, 8_000);
        assert_eq!(parse("192000").unwrap().rate, 192_000);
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
