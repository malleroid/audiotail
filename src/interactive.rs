//! The interactive mode: started without `--app` from a terminal. Asks which apps to record,
//! shows the settings to confirm or change, then records as if the same options were given.
//!
//! Keys are read from `/dev/tty` and the prompts drawn on stderr, so stdout can be a pipe.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{Args, CaptureOptions, config, output::Format};

/// Minutes of silence before stopping, when neither the command line nor the config file say.
pub const DEFAULT_STOP_MINUTES: u32 = 15;

/// Whether to ask instead of failing for a missing `--app`: only when someone is at a terminal
/// to answer (keys come from `/dev/tty`, prompts go to stderr).
pub fn should_start(apps: &[String], stderr_is_terminal: bool, tty_opens: bool) -> bool {
    apps.is_empty() && stderr_is_terminal && tty_opens
}

/// Where the recording goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Stdout,
    /// A file named after the app and the start time, in this directory.
    Directory(PathBuf),
    File(PathBuf),
}

/// The settings on the confirmation screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub mic: bool,
    pub mic_gain: f32,
    pub rate: u32,
    /// 0 never stops.
    pub stop_minutes: u32,
    pub destination: Destination,
    /// `--force`: an existing file may be overwritten.
    pub force: bool,
    /// The format of a file named automatically.
    pub dir_format: Format,
    /// `--tee`: a file written as well, while the destination is stdout.
    pub tee: Option<PathBuf>,
    /// `--tee-rate`; `None` follows `rate`.
    pub tee_rate: Option<u32>,
    /// `--events`, taken from the command line as it is.
    pub events: Option<PathBuf>,
}

impl Settings {
    /// The command line first, then the config file, then the defaults of the interactive
    /// mode: stop after 15 minutes of silence; save to `output_dir` (else the current
    /// directory) when stdout is a terminal, else write to stdout.
    pub fn resolve(
        args: &Args,
        file: Option<&config::Config>,
        stdout_is_terminal: bool,
        cwd: &Path,
    ) -> Self {
        let mic = if args.mic {
            true
        } else if args.no_mic {
            false
        } else {
            file.and_then(|f| f.mic).unwrap_or(false)
        };
        let destination = match &args.output {
            Some(path) if path.as_os_str() == "-" => Destination::Stdout,
            Some(path) if path.is_dir() => Destination::Directory(path.clone()),
            Some(path) => Destination::File(path.clone()),
            None if !stdout_is_terminal => Destination::Stdout,
            None => Destination::Directory(
                file.and_then(|f| f.output_dir.clone())
                    .unwrap_or_else(|| cwd.to_path_buf()),
            ),
        };
        let tee = crate::resolve_tee(args, file, destination == Destination::Stdout);
        Self {
            mic,
            mic_gain: args
                .mic_gain
                .or(file.and_then(|f| f.mic_gain))
                .unwrap_or(0.0),
            rate: args
                .rate
                .or(file.and_then(|f| f.rate))
                .unwrap_or(config::DEFAULT_RATE),
            stop_minutes: args
                .stop_after_silence
                .or(file.and_then(|f| f.stop_after_silence))
                .unwrap_or(DEFAULT_STOP_MINUTES),
            destination,
            force: args.force,
            dir_format: file
                .and_then(|f| f.output_format)
                .map_or(Format::Wav, Format::from),
            tee,
            tee_rate: args.tee_rate.or(file.and_then(|f| f.tee_rate)),
            events: args.events.clone(),
        }
    }

    /// The file for `--tee`: only while the destination is stdout.
    fn active_tee(&self) -> Option<&Path> {
        self.tee
            .as_deref()
            .filter(|_| self.destination == Destination::Stdout)
    }

    pub fn into_options(
        self,
        bundle_ids: Vec<String>,
        app_label: Option<String>,
        poll_interval: Duration,
    ) -> CaptureOptions {
        CaptureOptions {
            tee: self.active_tee().map(Path::to_path_buf),
            tee_rate: self.tee_rate.unwrap_or(self.rate),
            bundle_ids,
            app_label,
            poll_interval,
            output_rate: self.rate,
            output: match self.destination {
                Destination::Stdout => None,
                Destination::Directory(dir) => Some(dir),
                Destination::File(path) => Some(path),
            },
            dir_format: self.dir_format,
            force: self.force,
            stop_after_silence: (self.stop_minutes > 0)
                .then(|| Duration::from_secs(u64::from(self.stop_minutes) * 60)),
            mic_gain_db: self.mic.then_some(self.mic_gain),
            events: self.events,
        }
    }
}

/// Reads what was typed for the destination. `-` is stdout (refused when stdout is the
/// terminal), an existing directory (or a path ending in `/`) gets an automatic name, and
/// anything else is a file, which must not exist unless `force` is set. `~` is the home
/// directory; relative paths start at `cwd`.
pub fn parse_destination(
    input: &str,
    stdout_is_terminal: bool,
    force: bool,
    env: &config::Env,
    cwd: &Path,
) -> Result<Destination, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Type a path, or - for stdout.".to_string());
    }
    if input == "-" {
        return if stdout_is_terminal {
            Err("stdout is the terminal; pipe audiotail into a command to use it.".to_string())
        } else {
            Ok(Destination::Stdout)
        };
    }
    let path = cwd.join(env.expand_tilde(Path::new(input)));
    if path.is_dir() {
        return Ok(Destination::Directory(path));
    }
    if input.ends_with('/') {
        return Err(format!("No directory {}.", path.display()));
    }
    match path.parent() {
        Some(parent) if parent.is_dir() => {}
        _ => return Err(format!("No directory for {}.", path.display())),
    }
    if path.exists() && !force {
        return Err(format!("{} already exists.", path.display()));
    }
    Ok(Destination::File(path))
}

/// Reads what was typed for the file of `--tee`: like [`parse_destination`], but `-` is
/// refused (stdout gets the audio already), and nothing typed means no file.
pub fn parse_tee(
    input: &str,
    force: bool,
    env: &config::Env,
    cwd: &Path,
) -> Result<Option<PathBuf>, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    if input == "-" {
        return Err("stdout gets the audio already; type a file or a directory.".to_string());
    }
    match parse_destination(input, true, force, env, cwd)? {
        Destination::Directory(path) | Destination::File(path) => Ok(Some(path)),
        Destination::Stdout => unreachable!("- is handled above"),
    }
}

/// The command that records the same way, for the next time.
pub fn command_line(
    apps: &[String],
    settings: &Settings,
    config_arg: Option<&OsStr>,
    poll_ms: u64,
) -> String {
    let mut words: Vec<String> = vec!["audiotail".to_string()];
    if let Some(config) = config_arg {
        words.push("--config".to_string());
        words.push(config.to_string_lossy().into_owned());
    }
    for app in apps {
        words.push("--app".to_string());
        words.push(app.clone());
    }
    words.push("--rate".to_string());
    words.push(settings.rate.to_string());
    words.push("--stop-after-silence".to_string());
    words.push(settings.stop_minutes.to_string());
    if settings.mic {
        words.push("--mic".to_string());
        words.push("--mic-gain".to_string());
        words.push(settings.mic_gain.to_string());
    } else {
        words.push("--no-mic".to_string());
    }
    if poll_ms != 1000 {
        words.push("--poll-ms".to_string());
        words.push(poll_ms.to_string());
    }
    if let Some(events) = &settings.events {
        words.push("--events".to_string());
        words.push(events.display().to_string());
    }
    match &settings.destination {
        Destination::Stdout => match settings.active_tee() {
            Some(tee) => {
                words.push("--tee".to_string());
                words.push(tee.display().to_string());
                if let Some(rate) = settings.tee_rate {
                    words.push("--tee-rate".to_string());
                    words.push(rate.to_string());
                }
                if settings.force {
                    words.push("--force".to_string());
                }
            }
            None => words.push("--no-tee".to_string()),
        },
        Destination::Directory(dir) => {
            words.push("-o".to_string());
            let mut dir = dir.display().to_string();
            if !dir.ends_with('/') {
                dir.push('/');
            }
            words.push(dir);
        }
        Destination::File(path) => {
            words.push("-o".to_string());
            words.push(path.display().to_string());
            if settings.force {
                words.push("--force".to_string());
            }
        }
    }
    words
        .iter()
        .map(|w| shell_quote(w))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `word` as one word for a POSIX shell (and fish): as it is when safe, else in single quotes.
fn shell_quote(word: &str) -> String {
    let safe = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(target_os = "macos")]
pub use ui::run;

#[cfg(target_os = "macos")]
mod ui {
    use std::{
        fmt,
        io::{self, IsTerminal},
        process::ExitCode,
        time::Duration,
    };

    use inquire::{
        Confirm, CustomType, InquireError, MultiSelect, Select, Text, list_option::ListOption,
        validator::Validation,
    };

    use super::{Destination, Settings, command_line, parse_destination, parse_tee};
    use crate::{
        Args, CaptureOptions,
        app_list::{self, Choice, SeenProcess},
        config, launch_services, log, processes, run,
    };

    /// How the questions ended without an answer.
    enum Stop {
        /// Esc or Ctrl-C.
        Cancelled,
        Failed(String),
    }

    impl From<InquireError> for Stop {
        fn from(e: InquireError) -> Self {
            match e {
                InquireError::OperationCanceled | InquireError::OperationInterrupted => {
                    Self::Cancelled
                }
                e => Self::Failed(e.to_string()),
            }
        }
    }

    /// Asks, then returns the options to record with, or the exit code when there is nothing
    /// to record.
    pub fn run(args: Args, loaded: Option<config::Loaded>) -> Result<CaptureOptions, ExitCode> {
        match ask(&args, loaded.as_ref()) {
            Ok(options) => Ok(options),
            Err(Stop::Cancelled) => {
                log::info("cancelled", &[]);
                Err(ExitCode::from(130))
            }
            Err(Stop::Failed(e)) => {
                log::error(&e, &[]);
                Err(ExitCode::FAILURE)
            }
        }
    }

    fn ask(args: &Args, loaded: Option<&config::Loaded>) -> Result<CaptureOptions, Stop> {
        let env = config::Env::current();
        let cwd = std::env::current_dir()
            .map_err(|e| Stop::Failed(format!("cannot read the current directory: {e}")))?;
        let stdout_is_terminal = io::stdout().is_terminal();
        let mut settings =
            Settings::resolve(args, loaded.map(|l| &l.config), stdout_is_terminal, &cwd);

        let seen: Vec<SeenProcess> = processes::list()
            .map_err(Stop::Failed)?
            .into_iter()
            .map(|p| SeenProcess {
                bundle_id: p.bundle_id,
                path: p.path,
                running_output: p.running_output,
            })
            .collect();
        let choices = app_list::choices(
            &config::short_names(loaded),
            &seen,
            launch_services::app_bundle_id,
        );
        if choices.is_empty() {
            return Err(Stop::Failed(
                "no apps to choose from: start the app to record, or add short names to the \
                 config file (see --help for --app)"
                    .to_string(),
            ));
        }

        let mut selected = pick_apps(&choices, &[])?;
        loop {
            let picked: Vec<&Choice> = selected.iter().map(|&i| &choices[i]).collect();
            // A program reads stdout: it expects the audio there, at the rate it was started
            // with, so neither can be changed here.
            let piped = !stdout_is_terminal;
            match confirm(&picked, &settings, piped)? {
                Item::Start => break,
                Item::Fixed => {}
                Item::Apps => {
                    if let Some(again) = optional(pick_apps(&choices, &selected))? {
                        selected = again;
                    }
                }
                Item::Mic => settings.mic = !settings.mic,
                Item::MicGain => {
                    let range = config::MIC_GAIN_RANGE;
                    if let Some(gain) = optional(
                        CustomType::<f32>::new("Microphone gain in dB:")
                            .with_default(settings.mic_gain)
                            .with_error_message("Type a number, such as 6 or -3.5.")
                            .with_validator(move |gain: &f32| {
                                Ok(if range.contains(gain) {
                                    Validation::Valid
                                } else {
                                    Validation::Invalid(
                                        format!("From {} to {}.", range.start(), range.end())
                                            .into(),
                                    )
                                })
                            })
                            .prompt(),
                    )? {
                        settings.mic_gain = gain;
                    }
                }
                Item::Rate => {
                    if let Some(rate) = optional(
                        CustomType::<u32>::new("Sample rate in Hz:")
                            .with_default(settings.rate)
                            .with_help_message("16000 for speech, 48000 for music")
                            .with_error_message("Type a whole number, such as 16000.")
                            .with_validator(|rate: &u32| {
                                Ok(if (config::MIN_RATE..=config::MAX_RATE).contains(rate) {
                                    Validation::Valid
                                } else {
                                    Validation::Invalid(
                                        format!(
                                            "From {} to {}.",
                                            config::MIN_RATE,
                                            config::MAX_RATE
                                        )
                                        .into(),
                                    )
                                })
                            })
                            .prompt(),
                    )? {
                        settings.rate = rate;
                    }
                }
                Item::Stop => {
                    if let Some(minutes) = optional(
                        CustomType::<u32>::new("Stop after this many minutes without sound:")
                            .with_default(settings.stop_minutes)
                            .with_help_message("0 never stops")
                            .with_error_message("Type a whole number of minutes.")
                            .prompt(),
                    )? {
                        settings.stop_minutes = minutes;
                    }
                }
                Item::Tee => {
                    let shown = settings
                        .tee
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let force = settings.force;
                    let (env_in, cwd_in) = (env.clone(), cwd.clone());
                    let answer = optional(
                        Text::new("Also save to:")
                            .with_initial_value(&shown)
                            .with_help_message(
                                "a file (.wav, .flac, else raw) or a directory for an automatic \
                                 name; empty for none",
                            )
                            .with_validator(move |input: &str| {
                                Ok(match parse_tee(input, force, &env_in, &cwd_in) {
                                    Ok(_) => Validation::Valid,
                                    Err(e) => Validation::Invalid(e.into()),
                                })
                            })
                            .prompt(),
                    )?;
                    if let Some(answer) = answer.filter(|a| a.trim() != shown) {
                        settings.tee =
                            parse_tee(&answer, force, &env, &cwd).map_err(Stop::Failed)?;
                    }
                }
                Item::TeeRate => {
                    if let Some(rate) = optional(
                        CustomType::<u32>::new("Sample rate of the file in Hz:")
                            .with_default(settings.tee_rate.unwrap_or(settings.rate))
                            .with_help_message("48000 to keep the full quality")
                            .with_error_message("Type a whole number, such as 48000.")
                            .with_validator(|rate: &u32| {
                                Ok(if (config::MIN_RATE..=config::MAX_RATE).contains(rate) {
                                    Validation::Valid
                                } else {
                                    Validation::Invalid(
                                        format!(
                                            "From {} to {}.",
                                            config::MIN_RATE,
                                            config::MAX_RATE
                                        )
                                        .into(),
                                    )
                                })
                            })
                            .prompt(),
                    )? {
                        settings.tee_rate = Some(rate);
                    }
                }
                Item::Output => {
                    let shown = destination_text(&settings, &picked);
                    let force = settings.force;
                    let (env_in, cwd_in) = (env.clone(), cwd.clone());
                    let answer = optional(
                        Text::new("Save to:")
                            .with_initial_value(&shown)
                            .with_help_message(
                                "a file (.wav, .flac, else raw), a directory for an automatic \
                                 name, or - for stdout",
                            )
                            .with_validator(move |input: &str| {
                                Ok(
                                    match parse_destination(
                                        input,
                                        stdout_is_terminal,
                                        force,
                                        &env_in,
                                        &cwd_in,
                                    ) {
                                        Ok(_) => Validation::Valid,
                                        Err(e) => Validation::Invalid(e.into()),
                                    },
                                )
                            })
                            .prompt(),
                    )?;
                    // Left as shown: keep the automatic name, which is set at the start.
                    if let Some(answer) = answer.filter(|a| a.trim() != shown) {
                        settings.destination =
                            parse_destination(&answer, stdout_is_terminal, force, &env, &cwd)
                                .map_err(Stop::Failed)?;
                    }
                }
            }
        }

        let picked: Vec<&Choice> = selected.iter().map(|&i| &choices[i]).collect();
        let mut bundle_ids: Vec<String> = Vec::new();
        for id in picked.iter().flat_map(|c| &c.bundle_ids) {
            if !bundle_ids.contains(id) {
                bundle_ids.push(id.clone());
            }
        }
        let mut app_label = match picked[..] {
            [choice] if choice.short_name => Some(choice.name.clone()),
            _ => None,
        };
        let mut app_args: Vec<String> = picked
            .iter()
            .map(|c| {
                if c.short_name {
                    c.name.clone()
                } else {
                    c.bundle_ids[0].clone()
                }
            })
            .collect();
        if picked.iter().any(|c| !c.short_name)
            && let Some(name) = offer_short_name(args, loaded, &env, &picked, &bundle_ids)?
        {
            app_label = Some(name.clone());
            app_args = vec![name];
        }

        if let Destination::Directory(dir) = &settings.destination
            && !dir.exists()
        {
            std::fs::create_dir_all(dir)
                .map_err(|e| Stop::Failed(format!("cannot create {}: {e}", dir.display())))?;
            log::info(&format!("created {}", dir.display()), &[]);
        }
        log::info(
            "the same from the command line:",
            &[&command_line(
                &app_args,
                &settings,
                args.config.as_deref(),
                args.poll_ms,
            )],
        );
        Ok(settings.into_options(bundle_ids, app_label, Duration::from_millis(args.poll_ms)))
    }

    /// `None` when the question was dismissed with Esc, to go back without a change.
    fn optional<T>(answer: Result<T, InquireError>) -> Result<Option<T>, Stop> {
        match answer {
            Ok(value) => Ok(Some(value)),
            Err(InquireError::OperationCanceled) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The indices of the chosen apps.
    fn pick_apps(choices: &[Choice], selected: &[usize]) -> Result<Vec<usize>, InquireError> {
        let picked = MultiSelect::new("Apps to record:", choices.to_vec())
            .with_default(selected)
            .with_page_size(15)
            .with_help_message(
                "type to filter, space to select, enter when done; > marks apps playing now",
            )
            .with_validator(|picked: &[ListOption<&Choice>]| {
                Ok(if picked.is_empty() {
                    Validation::Invalid("Select at least one app with space.".into())
                } else {
                    Validation::Valid
                })
            })
            .with_formatter(&|picked| {
                picked
                    .iter()
                    .map(|o| o.value.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .raw_prompt()?;
        Ok(picked.into_iter().map(|o| o.index).collect())
    }

    #[derive(Clone, Copy)]
    enum Item {
        Start,
        Apps,
        Mic,
        MicGain,
        Rate,
        Stop,
        Output,
        Tee,
        TeeRate,
        /// Shown, but not to be changed here.
        Fixed,
    }

    struct Line(Item, String);

    impl fmt::Display for Line {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.1)
        }
    }

    fn confirm(picked: &[&Choice], settings: &Settings, piped: bool) -> Result<Item, Stop> {
        let names: Vec<&str> = picked.iter().map(|c| c.name.as_str()).collect();
        let mut lines = vec![
            Line(Item::Start, "Start recording".to_string()),
            Line(Item::Apps, format!("apps      {}", names.join(", "))),
            Line(
                Item::Mic,
                format!("mic       {}", if settings.mic { "on" } else { "off" }),
            ),
        ];
        if settings.mic {
            lines.push(Line(
                Item::MicGain,
                format!("mic gain  {:+} dB", settings.mic_gain),
            ));
        }
        lines.push(if piped {
            Line(
                Item::Fixed,
                format!("rate      {} Hz (fixed: set with --rate)", settings.rate),
            )
        } else {
            Line(Item::Rate, format!("rate      {} Hz", settings.rate))
        });
        lines.push(Line(
            Item::Stop,
            if settings.stop_minutes == 0 {
                "stop      never on silence".to_string()
            } else {
                format!(
                    "stop      after {} min without sound",
                    settings.stop_minutes
                )
            },
        ));
        let output = format!("output    {}", destination_text(settings, picked));
        lines.push(if piped {
            Line(Item::Fixed, format!("{output} (fixed: stdout is a pipe)"))
        } else {
            Line(Item::Output, output)
        });
        if settings.destination == Destination::Stdout {
            lines.push(Line(
                Item::Tee,
                match &settings.tee {
                    None => "tee       none".to_string(),
                    Some(path) => format!(
                        "tee       {}{}",
                        file_text(path, settings, picked),
                        if settings.mic {
                            " (apps left, mic right)"
                        } else {
                            ""
                        }
                    ),
                },
            ));
            if settings.tee.is_some() {
                lines.push(Line(
                    Item::TeeRate,
                    format!(
                        "tee rate  {} Hz",
                        settings.tee_rate.unwrap_or(settings.rate)
                    ),
                ));
            }
        }
        // The mic line toggles on Enter: show the value it is turned to, not the old one.
        let toggled = format!("mic       {}", if settings.mic { "off" } else { "on" });
        let formatter = move |line: ListOption<&Line>| match line.value.0 {
            Item::Mic => toggled.clone(),
            _ => line.value.1.clone(),
        };
        let line = Select::new("Ready:", lines)
            .with_help_message("enter to start; move to a line and press enter to change it")
            .with_page_size(12)
            .without_filtering()
            .with_formatter(&formatter)
            .prompt()?;
        Ok(line.0)
    }

    /// The destination as shown, with the automatic name as it would be now.
    fn destination_text(settings: &Settings, picked: &[&Choice]) -> String {
        match &settings.destination {
            Destination::Stdout => "-".to_string(),
            Destination::File(path) => path.display().to_string(),
            Destination::Directory(dir) => auto_name(dir, settings, picked),
        }
    }

    /// A file as shown: a directory with the automatic name as it would be now.
    fn file_text(path: &std::path::Path, settings: &Settings, picked: &[&Choice]) -> String {
        if path.is_dir() {
            auto_name(path, settings, picked)
        } else {
            path.display().to_string()
        }
    }

    fn auto_name(dir: &std::path::Path, settings: &Settings, picked: &[&Choice]) -> String {
        let ids: Vec<String> = picked.iter().flat_map(|c| c.bundle_ids.clone()).collect();
        let label = match picked {
            [choice] if choice.short_name => Some(choice.name.as_str()),
            _ => None,
        };
        let stem = run::auto_stem(&ids, label);
        dir.join(format!("{stem}.{}", settings.dir_format.extension()))
            .display()
            .to_string()
    }

    /// Offers to save the apps under a short name. Returns the name when saved.
    fn offer_short_name(
        args: &Args,
        loaded: Option<&config::Loaded>,
        env: &config::Env,
        picked: &[&Choice],
        bundle_ids: &[String],
    ) -> Result<Option<String>, Stop> {
        let path = match (&args.config, loaded) {
            (Some(arg), _) if arg == "none" => return Ok(None),
            (_, Some(loaded)) => loaded.path.clone(),
            (_, None) => match env.default_path() {
                Some(path) => path,
                None => return Ok(None),
            },
        };
        let save = optional(
            Confirm::new(&format!(
                "Save {} as a short name in {}?",
                bundle_ids.join(", "),
                path.display()
            ))
            .with_default(false)
            .with_help_message("then --app <name> records the same apps")
            .prompt(),
        )?
        .unwrap_or(false);
        if !save {
            return Ok(None);
        }
        let taken: Vec<String> = config::short_names(loaded)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let suggestion = match picked {
            [choice] => crate::output::app_label(&choice.bundle_ids[0], choice.app_path.as_deref()),
            _ => String::new(),
        };
        let Some(name) = optional(
            Text::new("Name:")
                .with_initial_value(&suggestion)
                .with_help_message("lowercase letters, digits, - and _")
                .with_validator(move |name: &str| {
                    Ok(if !config::AppName::is_valid(name) {
                        Validation::Invalid("Only lowercase letters, digits, - and _.".into())
                    } else if taken.iter().any(|t| t == name) {
                        Validation::Invalid(format!("[apps.{name}] already exists.").into())
                    } else {
                        Validation::Valid
                    })
                })
                .prompt(),
        )?
        else {
            return Ok(None);
        };
        match config::save_app(&path, &name, bundle_ids) {
            Ok(()) => {
                log::info(&format!("saved [apps.{name}] to {}", path.display()), &[]);
                Ok(Some(name))
            }
            Err(e) => {
                log::warning("the short name was not saved", &[&e]);
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, fs};

    use clap::Parser;

    use super::*;

    fn args(list: &[&str]) -> Args {
        Args::try_parse_from([&["audiotail"], list].concat()).unwrap()
    }

    fn file(text: &str) -> config::Config {
        toml::from_str(text).unwrap()
    }

    fn env(home: &str) -> config::Env {
        config::Env {
            xdg_config_home: None,
            home: Some(OsString::from(home)),
        }
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-interactive")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn starts_only_without_apps_and_with_a_terminal() {
        assert!(should_start(&[], true, true));
        assert!(!should_start(&["a.b".to_string()], true, true));
        // stdout does not matter, but stderr and /dev/tty do.
        assert!(!should_start(&[], false, true));
        assert!(!should_start(&[], true, false));
    }

    #[test]
    fn interactive_defaults_stop_after_15_minutes_and_save_to_a_file() {
        let cwd = Path::new("/work");
        let s = Settings::resolve(&args(&[]), None, true, cwd);
        assert_eq!(s.stop_minutes, 15);
        assert_eq!(s.rate, 16_000);
        assert!(!s.mic);
        assert_eq!(s.destination, Destination::Directory(cwd.to_path_buf()));
        assert_eq!(s.dir_format, Format::Wav);

        let f = file("output_dir = \"/rec\"\noutput_format = \"flac\"\n");
        let s = Settings::resolve(&args(&[]), Some(&f), true, cwd);
        assert_eq!(s.destination, Destination::Directory(PathBuf::from("/rec")));
        assert_eq!(s.dir_format, Format::Flac);
    }

    #[test]
    fn piped_stdout_is_the_default_destination() {
        let f = file("output_dir = \"/rec\"\n");
        let s = Settings::resolve(&args(&[]), Some(&f), false, Path::new("/work"));
        assert_eq!(s.destination, Destination::Stdout);
    }

    #[test]
    fn config_file_then_command_line_override_the_defaults() {
        let f = file("rate = 48000\nstop_after_silence = 0\nmic = true\nmic_gain = 6\n");
        let s = Settings::resolve(&args(&[]), Some(&f), true, Path::new("/work"));
        assert_eq!(
            (s.rate, s.stop_minutes, s.mic, s.mic_gain),
            (48_000, 0, true, 6.0)
        );

        let a = args(&[
            "--rate",
            "8000",
            "--stop-after-silence",
            "30",
            "--no-mic",
            "--mic-gain",
            "-3",
            "-o",
            "-",
        ]);
        let s = Settings::resolve(&a, Some(&f), true, Path::new("/work"));
        assert_eq!(
            (s.rate, s.stop_minutes, s.mic, s.mic_gain),
            (8_000, 30, false, -3.0)
        );
        assert_eq!(s.destination, Destination::Stdout);

        let s = Settings::resolve(
            &args(&["-o", "/no/such/talk.wav", "--force"]),
            None,
            true,
            Path::new("/work"),
        );
        assert_eq!(
            s.destination,
            Destination::File(PathBuf::from("/no/such/talk.wav"))
        );
        assert!(s.force);
    }

    #[test]
    fn settings_become_capture_options() {
        let s = Settings::resolve(
            &args(&["--mic", "--mic-gain", "4"]),
            None,
            true,
            Path::new("/w"),
        );
        let o = s.into_options(
            vec!["a.b".to_string()],
            Some("ab".to_string()),
            Duration::from_secs(1),
        );
        assert_eq!(o.output, Some(PathBuf::from("/w")));
        assert_eq!(o.stop_after_silence, Some(Duration::from_secs(15 * 60)));
        assert_eq!(o.mic_gain_db, Some(4.0));
        assert_eq!(o.app_label.as_deref(), Some("ab"));

        let mut s = Settings::resolve(&args(&[]), None, false, Path::new("/w"));
        s.stop_minutes = 0;
        let o = s.into_options(vec![], None, Duration::from_secs(1));
        assert_eq!(o.output, None);
        assert_eq!(o.stop_after_silence, None);
        assert_eq!(o.mic_gain_db, None);
    }

    #[test]
    fn destination_input_is_checked() {
        let dir = scratch_dir("destination");
        fs::create_dir_all(dir.join("rec")).unwrap();
        fs::write(dir.join("taken.wav"), b"").unwrap();
        let home = env(dir.to_str().unwrap());
        let parse = |input: &str, stdout_tty: bool, force: bool| {
            parse_destination(input, stdout_tty, force, &home, &dir)
        };

        assert_eq!(parse("-", false, false), Ok(Destination::Stdout));
        assert!(parse("-", true, false).unwrap_err().contains("terminal"));
        assert!(parse("  ", false, false).is_err());
        assert_eq!(
            parse("rec", true, false),
            Ok(Destination::Directory(dir.join("rec")))
        );
        assert_eq!(
            parse("~/rec/", true, false),
            Ok(Destination::Directory(dir.join("rec")))
        );
        assert_eq!(
            parse("rec/talk.flac", true, false),
            Ok(Destination::File(dir.join("rec/talk.flac")))
        );
        assert!(
            parse("missing/", true, false)
                .unwrap_err()
                .starts_with("No directory")
        );
        assert!(
            parse("missing/talk.wav", true, false)
                .unwrap_err()
                .starts_with("No directory")
        );
        assert!(
            parse("taken.wav", true, false)
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(
            parse("taken.wav", true, true),
            Ok(Destination::File(dir.join("taken.wav")))
        );
    }

    #[test]
    fn tee_input_is_checked() {
        let dir = scratch_dir("tee");
        fs::create_dir_all(dir.join("rec")).unwrap();
        fs::write(dir.join("taken.flac"), b"").unwrap();
        let home = env(dir.to_str().unwrap());
        let parse = |input: &str, force: bool| parse_tee(input, force, &home, &dir);

        assert_eq!(parse("", false), Ok(None));
        assert_eq!(parse("  ", false), Ok(None));
        assert!(parse("-", false).unwrap_err().contains("stdout"));
        assert_eq!(parse("rec", false), Ok(Some(dir.join("rec"))));
        assert_eq!(
            parse("~/rec/a.flac", false),
            Ok(Some(dir.join("rec/a.flac")))
        );
        assert!(parse("missing/a.flac", false).is_err());
        assert!(parse("taken.flac", false).is_err());
        assert_eq!(parse("taken.flac", true), Ok(Some(dir.join("taken.flac"))));
    }

    #[test]
    fn command_line_repeats_every_setting() {
        let mut s = Settings::resolve(&args(&[]), None, true, Path::new("/rec"));
        assert_eq!(
            command_line(
                &["meet".to_string(), "us.zoom.xos".to_string()],
                &s,
                None,
                1000
            ),
            "audiotail --app meet --app us.zoom.xos --rate 16000 --stop-after-silence 15 \
             --no-mic -o /rec/"
        );

        s.mic = true;
        s.mic_gain = -3.5;
        s.destination = Destination::File(PathBuf::from("/My Recordings/it's.wav"));
        s.force = true;
        assert_eq!(
            command_line(
                &["slack".to_string()],
                &s,
                Some(OsStr::new("/cfg/a.toml")),
                250
            ),
            "audiotail --config /cfg/a.toml --app slack --rate 16000 --stop-after-silence 15 \
             --mic --mic-gain -3.5 --poll-ms 250 -o '/My Recordings/it'\\''s.wav' --force"
        );

        s.destination = Destination::Stdout;
        s.mic = false;
        assert_eq!(
            command_line(&["a.b".to_string()], &s, None, 1000),
            "audiotail --app a.b --rate 16000 --stop-after-silence 15 --no-mic --no-tee"
        );

        s.tee = Some(PathBuf::from("/rec/"));
        s.tee_rate = Some(48_000);
        assert_eq!(
            command_line(&["a.b".to_string()], &s, None, 1000),
            "audiotail --app a.b --rate 16000 --stop-after-silence 15 --no-mic \
             --tee /rec/ --tee-rate 48000 --force"
        );
    }

    #[test]
    fn tee_applies_only_while_writing_to_stdout() {
        let f = file("tee = \"/rec/\"\ntee_rate = 48000\n");
        let piped = Settings::resolve(&args(&[]), Some(&f), false, Path::new("/w"));
        assert_eq!(piped.tee, Some(PathBuf::from("/rec/")));
        let o = piped
            .clone()
            .into_options(vec![], None, Duration::from_secs(1));
        assert_eq!(o.tee, Some(PathBuf::from("/rec/")));
        assert_eq!(o.tee_rate, 48_000);

        // Changed to a file on the settings screen: no tee.
        let mut s = piped;
        s.destination = Destination::File(PathBuf::from("/w/a.wav"));
        let o = s.into_options(vec![], None, Duration::from_secs(1));
        assert_eq!(o.tee, None);

        // A terminal on stdout means a file by default, so the config file's tee is not used.
        let s = Settings::resolve(&args(&[]), Some(&f), true, Path::new("/w"));
        assert_eq!(s.tee, None);

        // Without tee_rate, the tee follows the rate.
        let s = Settings::resolve(&args(&["--tee", "a.flac"]), None, false, Path::new("/w"));
        let o = s.into_options(vec![], None, Duration::from_secs(1));
        assert_eq!(o.tee_rate, 16_000);
    }

    #[test]
    fn command_line_parses_back_to_the_same_options() {
        let mut s = Settings::resolve(&args(&[]), None, false, Path::new("/rec"));
        s.mic = true;
        s.mic_gain = 6.0;
        s.rate = 48_000;
        s.stop_minutes = 0;
        let line = command_line(&["a.b".to_string()], &s, None, 1000);
        let words: Vec<&str> = line.split(' ').collect();
        let parsed = Args::try_parse_from(words).unwrap();
        let again = Settings::resolve(&parsed, None, false, Path::new("/rec"));
        assert_eq!(again, s);

        s.tee = Some(PathBuf::from("/rec/talk.flac"));
        s.tee_rate = Some(44_100);
        s.events = Some(PathBuf::from("/dev/fd/3"));
        let line = command_line(&["a.b".to_string()], &s, None, 1000);
        let words: Vec<&str> = line.split(' ').collect();
        let parsed = Args::try_parse_from(words).unwrap();
        let again = Settings::resolve(&parsed, None, false, Path::new("/rec"));
        assert_eq!(again, s);
    }

    #[test]
    fn shell_quote_leaves_plain_words_alone() {
        assert_eq!(shell_quote("com.google.Chrome"), "com.google.Chrome");
        assert_eq!(shell_quote("-3.5"), "-3.5");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("~/x"), "'~/x'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }
}
