use std::{
    ffi::c_int,
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::RecvTimeoutError,
    },
    time::{Duration, Instant, SystemTime},
};

use crate::{
    CaptureOptions,
    auto_stop::AutoStop,
    capture::{self, Capture, MicPermission},
    clock,
    events::{self, Event, Events},
    launch_services, log,
    mix::Mixer,
    output::{self, LocalTime, Output},
    processes::{self, AudioProcess},
    resample::Resampler,
    restart::{self, Restart},
    silence::{SILENT_SECONDS, SilenceWatch},
    status::{self, AutoStopState, Status},
    targets::App,
    timeline::{self, Step, Timeline},
    tracks::Tracks,
};

const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

/// How long the main loop waits at most before checking for a stop signal.
const STOP_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// How often the status line is updated.
const STATUS_INTERVAL: Duration = Duration::from_millis(250);

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signum: c_int, handler: extern "C" fn(c_int)) -> usize;
}

extern "C" fn request_stop(_signum: c_int) {
    STOP.store(true, Ordering::Relaxed);
}

struct WatchedApp {
    app: App,
    warned_not_found: bool,
}

/// How much audio may wait for a slow reader of stdout while `--tee` writes a file.
const STDOUT_QUEUE_SECONDS: u32 = 10;

/// Streams the audio of the apps' processes as s16le mono at the output rate, to stdout or a
/// file (and with `--tee` to a file as well as stdout), until the output closes or fills up,
/// silence lasts `--stop-after-silence`, or a SIGINT / SIGTERM arrives.
pub fn run(options: CaptureOptions) -> ExitCode {
    let mut events = match &options.events {
        None => Events::none(),
        Some(path) => match Events::open(path) {
            Ok(events) => events,
            Err(e) => {
                log::error(&e, &[]);
                return ExitCode::FAILURE;
            }
        },
    };
    let auto_stem = || auto_stem(&options.bundle_ids, options.app_label.as_deref());
    let open = |path: &Path, rate: u32, channels: u16| {
        Output::open(
            path,
            options.force,
            rate,
            channels,
            options.dir_format,
            auto_stem,
        )
        .map_err(|e| {
            let hint: Vec<&str> = e.hint.as_deref().into_iter().collect();
            log::error(&e.summary, &hint);
        })
    };
    // With the microphone, the file of --tee keeps it apart from the apps.
    let tee_channels = if options.mic_gain_db.is_some() { 2 } else { 1 };
    let tee = match &options.tee {
        None => None,
        Some(path) => match open(path, options.tee_rate, tee_channels) {
            Ok(tee) => Some(tee),
            Err(()) => return ExitCode::FAILURE,
        },
    };
    let output = match (&options.output, &tee) {
        // Written from a thread of its own, so that a slow reader does not hold up the file.
        (_, Some(_)) => Output::stdout_queued(options.output_rate, STDOUT_QUEUE_SECONDS),
        (None, None) => Output::stdout(),
        (Some(path), None) => match open(path, options.output_rate, 1) {
            Ok(output) => output,
            Err(()) => return ExitCode::FAILURE,
        },
    };
    let mut outputs = Outputs {
        main: Some(output),
        tee,
    };
    match (&outputs.main, &outputs.tee) {
        (_, Some(tee)) => log::info(
            &format!(
                "writing to {} ({} Hz{}) and stdout ({} Hz)",
                tee.name(),
                options.tee_rate,
                if tee_channels == 2 {
                    ", apps left, mic right"
                } else {
                    ""
                },
                options.output_rate
            ),
            &[],
        ),
        (Some(main), None) if main.path().is_some() => {
            log::info(&format!("writing to {}", main.name()), &[]);
        }
        _ => {}
    }

    unsafe {
        signal(SIGINT, request_stop);
        signal(SIGTERM, request_stop);
    }

    let described = Described {
        rate: options.output_rate,
        path: outputs.main.as_ref().and_then(Output::path).map_or_else(
            || "null".to_string(),
            |p| events::quote(&p.display().to_string()),
        ),
        tee: outputs.tee.as_ref().map_or_else(
            || "null".to_string(),
            |tee| {
                events::object(|o| {
                    o.str("path", &tee.name())
                        .num("rate", u64::from(options.tee_rate))
                        .num("channels", u64::from(tee.channels()))
                })
            },
        ),
    };
    let (stop, length) = stream(options, &mut outputs, &mut events, &described);
    let mut code = match stop {
        Stop::Error => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    };
    log::end_status();
    // Also after a failed write: the WAV header then still covers what was written.
    for output in [outputs.tee.as_mut(), outputs.main.as_mut()]
        .into_iter()
        .flatten()
    {
        match output.finish() {
            Ok(()) => {}
            Err(e) if output.path().is_none() && e.kind() == io::ErrorKind::BrokenPipe => {}
            Err(e) => {
                log::error(
                    &format!("finishing {} failed", output.name()),
                    &[&e.to_string()],
                );
                code = ExitCode::FAILURE;
            }
        }
    }
    events.emit(
        Event::new("stopped", SystemTime::now())
            .str("reason", stop.reason())
            .millis("duration_ms", length),
    );
    code
}

/// The outputs, as the `started` event tells them.
struct Described {
    /// The rate of stdout or the file of `--output`.
    rate: u32,
    /// The file of `--output` as JSON, or `null` for stdout.
    path: String,
    /// The file of `--tee` as a JSON object, or `null`.
    tee: String,
}

/// Why the recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// SIGINT or SIGTERM.
    Signal,
    /// `--stop-after-silence`.
    Silence,
    /// The reader of stdout went away, without `--tee`.
    StdoutClosed,
    /// A WAV file reached its size limit.
    SizeLimit,
    Error,
}

impl Stop {
    fn reason(self) -> &'static str {
        match self {
            Self::Signal => "signal",
            Self::Silence => "silence",
            Self::StdoutClosed => "stdout_closed",
            Self::SizeLimit => "size_limit",
            Self::Error => "error",
        }
    }
}

/// Where the audio goes: `main` is stdout or the file of `--output`, `tee` the file of
/// `--tee`. With `--tee`, `main` (stdout) is dropped when its reader goes away.
struct Outputs {
    main: Option<Output>,
    tee: Option<Output>,
}

impl Outputs {
    /// The output whose size the status line shows: the file, if any.
    fn shown(&self) -> Option<&Output> {
        self.tee.as_ref().or(self.main.as_ref())
    }

    /// Writes to the file of `--tee` with `write`, if there is one. Returns why to stop, if
    /// the recording cannot go on.
    fn write_tee(&mut self, write: impl FnOnce(&mut Output) -> io::Result<bool>) -> Option<Stop> {
        let tee = self.tee.as_mut()?;
        let result = write(tee);
        match report(tee, result) {
            Written::Ok => None,
            Written::Full => Some(Stop::SizeLimit),
            Written::Closed | Written::Failed => Some(Stop::Error),
        }
    }

    /// Writes to stdout or the file of `--output` with `write`, unless stdout was closed
    /// earlier. With `--tee`, a closed stdout is dropped and the recording goes on.
    fn write_main(
        &mut self,
        events: &mut Events,
        write: impl FnOnce(&mut Output) -> io::Result<bool>,
    ) -> Option<Stop> {
        let main = self.main.as_mut()?;
        let result = write(main);
        match report(main, result) {
            Written::Ok => None,
            Written::Closed => match &self.tee {
                Some(tee) => {
                    log::warning(
                        &format!("stdout was closed; still recording to {}", tee.name()),
                        &[],
                    );
                    events.emit(Event::new("stdout_closed", SystemTime::now()));
                    self.main = None;
                    None
                }
                None => Some(Stop::StdoutClosed),
            },
            Written::Full => Some(Stop::SizeLimit),
            Written::Failed => Some(Stop::Error),
        }
    }
}

/// `<app>-<date>_<time>` for a file in a directory given with `-o`. `<app>` is the short name
/// the app was given by, else made from a single bundle ID, else `audiotail`.
pub fn auto_stem(bundle_ids: &[String], short_name: Option<&str>) -> String {
    let label = match (short_name, bundle_ids) {
        (Some(name), _) => name.to_string(),
        (None, [bundle_id]) => {
            let paths = launch_services::app_bundle_paths(bundle_id);
            output::app_label(bundle_id, paths.first().map(PathBuf::as_path))
        }
        _ => "audiotail".to_string(),
    };
    output::auto_stem(&label, LocalTime::now())
}

fn stream(
    options: CaptureOptions,
    outputs: &mut Outputs,
    events: &mut Events,
    described: &Described,
) -> (Stop, Duration) {
    let CaptureOptions {
        bundle_ids,
        poll_interval,
        output_rate,
        tee_rate,
        stop_after_silence,
        mic_gain_db,
        ..
    } = options;
    let mut timeline = Timeline::default();
    if mic_gain_db.is_some() && !check_mic_permission() {
        return (Stop::Error, timeline.position());
    }
    let mut stop = Stop::Signal;
    // When the first sample was captured, set with the first chunk.
    let mut started_at = SystemTime::UNIX_EPOCH;
    let mut mixer: Option<(f64, Mixer)> = None;
    let mut mixed = Vec::new();
    let mut auto_stop = stop_after_silence.map(AutoStop::new);
    let mut apps: Vec<WatchedApp> = bundle_ids
        .into_iter()
        .map(|id| WatchedApp {
            app: App::new(id),
            warned_not_found: false,
        })
        .collect();
    let mut capture: Option<Capture> = None;
    let mut resampler: Option<Resampler> = None;
    // For the file of --tee: two tracks with the microphone, else the output's signal again
    // when the rates differ.
    let mut tee_tracks: Option<Tracks> = None;
    let mut tee_resampler: Option<Resampler> = None;
    let mut tee_samples = Vec::new();
    let mut state = CaptureState::default();
    let mut playing = false;
    let mut silence = SilenceWatch::default();
    let mut resampled = Vec::new();
    let mut next_poll = Instant::now();
    let started = Instant::now();
    let show_status = log::status_enabled();
    let mut next_status = started;
    let mut peak = 0.0_f32;

    while !STOP.load(Ordering::Relaxed) {
        if show_status && Instant::now() >= next_status {
            update_status(started, outputs.shown(), peak, auto_stop.as_ref());
            peak = 0.0;
            next_status = Instant::now() + STATUS_INTERVAL;
        }
        // Checked on every turn, also while no chunk arrives (no process, or nothing plays).
        if let Some(auto_stop) = &auto_stop
            && auto_stop.should_stop(Instant::now())
        {
            log::info(
                &format!(
                    "no sound for {} min; stopping",
                    auto_stop.limit().as_secs() / 60
                ),
                &[],
            );
            stop = Stop::Silence;
            break;
        }
        if Instant::now() >= next_poll {
            match sync(
                &mut apps,
                &mut capture,
                &mut state,
                output_rate,
                mic_gain_db.is_some(),
                events,
            ) {
                Ok(any_playing) => playing = any_playing,
                Err(e) => {
                    log::error(&e, &[]);
                    return (Stop::Error, timeline.position());
                }
            }
            if let Some(dropped) = capture.as_ref().map(Capture::take_dropped_frames)
                && dropped > 0
            {
                let detail = match outputs.shown().and_then(Output::path) {
                    None => "The reader of stdout is not keeping up.".to_string(),
                    Some(path) => format!("Writing to {} is not keeping up.", path.display()),
                };
                log::warning(&format!("dropped {dropped} frames"), &[&detail]);
            }
            if let Some(main) = &mut outputs.main {
                let skipped = main.take_skipped();
                if skipped > 0 {
                    let length = Duration::from_secs_f64(skipped as f64 / f64::from(output_rate));
                    events.emit(
                        Event::new("stdout_skipped", SystemTime::now())
                            .millis("duration_ms", length),
                    );
                    log::warning(
                        &format!("skipped {:.1} s of audio on stdout", length.as_secs_f64()),
                        &[&format!(
                            "The reader of stdout fell more than {STDOUT_QUEUE_SECONDS} s \
                             behind. The file still gets all of it."
                        )],
                    );
                }
            }
            next_poll = Instant::now() + poll_interval;
        }

        let timeout = next_poll
            .saturating_duration_since(Instant::now())
            .min(STOP_CHECK_INTERVAL);
        let timeout = if show_status {
            timeout.min(next_status.saturating_duration_since(Instant::now()))
        } else {
            timeout
        };
        let Some(capture) = &capture else {
            std::thread::sleep(timeout);
            continue;
        };
        let chunk = match capture.recv_timeout(timeout) {
            Ok(chunk) => {
                state.last_chunk = Some(Instant::now());
                chunk
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                log::error("the capture stopped unexpectedly", &[]);
                return (Stop::Error, timeline.position());
            }
        };
        if silence.observe(&chunk.app, capture.sample_rate(), playing) {
            log::warning(
                &format!("no sound for {SILENT_SECONDS} s, though the apps are playing"),
                &[
                    "- Check that sound is actually playing (not paused, muted,\n  \
                     or a quiet moment in a call).",
                    "- If you can hear it, the terminal app may lack the permission\n  \
                     to record system audio. Allow it under System Settings >\n  \
                     Privacy & Security > Screen & System Audio Recording >\n  \
                     System Audio Recording Only, then restart the terminal app.",
                ],
            );
        }

        // Without a time from Core Audio, the time it arrived is close enough.
        let at = chunk.host_time.unwrap_or_else(clock::host_now);
        match timeline.before_chunk(clock::host_nanos(at)) {
            Step::Start => {
                started_at = clock::wall_time_at(at);
                let text = clock::rfc3339(started_at);
                for output in [outputs.tee.as_mut(), outputs.main.as_mut()]
                    .into_iter()
                    .flatten()
                {
                    if let Err(e) = output.set_started(&text) {
                        log::error(
                            &format!("writing to {} failed", output.name()),
                            &[&e.to_string()],
                        );
                        return (Stop::Error, timeline.position());
                    }
                }
                events.emit(
                    Event::new("started", started_at)
                        .num("rate", u64::from(described.rate))
                        .num("channels", 1)
                        .raw("path", &described.path)
                        .raw("tee", &described.tee),
                );
            }
            Step::Gap { offset, length } => {
                if length >= Duration::from_secs(1) {
                    log::info(
                        &format!(
                            "no audio for {:.1} s; filled with silence",
                            length.as_secs_f64()
                        ),
                        &[],
                    );
                }
                events.emit(
                    Event::new("gap", started_at + offset)
                        .millis("offset_ms", offset)
                        .millis("duration_ms", length),
                );
                let tee_frames = timeline::frames(length, tee_rate);
                let main_frames = timeline::frames(length, output_rate);
                if let Some(s) = outputs
                    .write_tee(|o| o.write_silence(tee_frames))
                    .or_else(|| outputs.write_main(events, |o| o.write_silence(main_frames)))
                {
                    stop = s;
                    break;
                }
            }
            Step::OnTime => {}
        }

        let signal: &[f32] = match mic_gain_db {
            Some(gain_db) if !chunk.mic.is_empty() => {
                // A recreated capture may come with another sample rate.
                let rate = capture.sample_rate();
                if mixer.as_ref().map(|(r, _)| *r) != Some(rate) {
                    mixer = Some((rate, Mixer::new(rate, gain_db)));
                }
                mixed.clear();
                let (_, m) = mixer.as_mut().expect("set just above");
                m.mix(&chunk.app, &chunk.mic, &mut mixed);
                &mixed
            }
            _ => &chunk.app,
        };
        if let Some(auto_stop) = &mut auto_stop {
            auto_stop.observe(signal, Instant::now());
        }
        peak = signal.iter().fold(peak, |p, s| p.max(s.abs()));
        // A recreated capture may come with another sample rate.
        let input_rate = tap_rate(capture);
        if resampler.as_ref().map(Resampler::input_rate) != Some(input_rate) {
            resampler = Some(Resampler::new(input_rate, output_rate));
        }
        resampled.clear();
        resampler
            .as_mut()
            .expect("set just above")
            .process(signal, &mut resampled);
        let tee_own_samples = match (&outputs.tee, mic_gain_db) {
            (None, _) => false,
            (Some(_), Some(gain_db)) => {
                if tee_tracks.as_ref().map(Tracks::input_rate) != Some(input_rate) {
                    tee_tracks = Some(Tracks::new(input_rate, tee_rate, gain_db));
                }
                tee_samples.clear();
                tee_tracks.as_mut().expect("set just above").process(
                    &chunk.app,
                    &chunk.mic,
                    &mut tee_samples,
                );
                true
            }
            (Some(_), None) if tee_rate != output_rate => {
                if tee_resampler.as_ref().map(Resampler::input_rate) != Some(input_rate) {
                    tee_resampler = Some(Resampler::new(input_rate, tee_rate));
                }
                tee_samples.clear();
                tee_resampler
                    .as_mut()
                    .expect("set just above")
                    .process(signal, &mut tee_samples);
                true
            }
            (Some(_), None) => false,
        };
        timeline.after_chunk(chunk.app.len(), capture.sample_rate());
        capture.recycle(chunk);

        // The file first: with --tee, stdout only queues the samples for its own thread.
        let tee_samples: &[f32] = if tee_own_samples {
            &tee_samples
        } else {
            &resampled
        };
        if let Some(s) = outputs
            .write_tee(|o| o.write(tee_samples))
            .or_else(|| outputs.write_main(events, |o| o.write(&resampled)))
        {
            stop = s;
            break;
        }
    }
    (stop, timeline.position())
}

/// How a write ended.
enum Written {
    Ok,
    /// A WAV file reached its size limit.
    Full,
    /// The reader of stdout went away.
    Closed,
    /// Reported already.
    Failed,
}

/// Reports a failed write, and tells how it ended.
fn report(output: &Output, result: io::Result<bool>) -> Written {
    match result {
        Ok(true) => Written::Ok,
        Ok(false) => {
            log::warning(
                &format!("{} reached the 4 GB limit of WAV; stopping", output.name()),
                &["Start another recording to keep going."],
            );
            Written::Full
        }
        Err(e) if output.path().is_none() && e.kind() == io::ErrorKind::BrokenPipe => {
            Written::Closed
        }
        Err(e) => {
            log::error(
                &format!("writing to {} failed", output.name()),
                &[&e.to_string()],
            );
            Written::Failed
        }
    }
}

fn update_status(
    started: Instant,
    output: Option<&Output>,
    peak: f32,
    auto_stop: Option<&AutoStop>,
) {
    let now = Instant::now();
    let status = Status {
        elapsed: now - started,
        bytes: output.map_or(0, Output::size),
        peak,
        auto_stop: match auto_stop {
            None => AutoStopState::Off,
            Some(a) => a
                .remaining(now)
                .map_or(AutoStopState::WaitingForSound, AutoStopState::In),
        },
    };
    let width = crossterm::terminal::size().map_or(80, |(columns, _)| usize::from(columns));
    log::set_status(status::line(&status, width, log::status_color()));
}

/// What the poll keeps track of about the capture.
#[derive(Default)]
struct CaptureState {
    /// "No matching process yet" was logged.
    waiting_logged: bool,
    /// When the last chunk came from the current capture; `None` before its first.
    last_chunk: Option<Instant>,
    /// The capture was dropped to start it over: a failure to start it is retried on the
    /// next poll rather than ending the recording.
    restarting: bool,
    /// A failed retry was logged.
    retry_logged: bool,
}

/// Re-resolves the apps and their processes, and points the tap at them; starts the capture
/// over when the default input changed (with `--mic`) or audio stopped coming. Returns whether
/// any of the apps is playing audio.
fn sync(
    apps: &mut [WatchedApp],
    capture: &mut Option<Capture>,
    state: &mut CaptureState,
    output_rate: u32,
    with_mic: bool,
    events: &mut Events,
) -> Result<bool, String> {
    let targets = find_targets(apps)?;
    let objects: Vec<u32> = targets.iter().map(|p| p.object).collect();
    let playing = targets.iter().any(|p| p.running_output);

    if let Some(current) = capture {
        // One property read, and only with --mic.
        let default_input = current
            .mic_device()
            .and_then(|_| capture::default_input_device());
        let since_chunk = state.last_chunk.map(|t| t.elapsed());
        if let Some(reason) =
            restart::needs_restart(current.mic_device(), default_input, since_chunk)
        {
            match reason {
                Restart::InputChanged => log::info(
                    "the default input device changed; switching the microphone to it",
                    &[],
                ),
                _ => log::warning(
                    &format!(
                        "no audio from the capture for {} s; starting it over",
                        restart::STALL_LIMIT.as_secs()
                    ),
                    &[],
                ),
            }
            start_over(capture, state, events, reason);
        }
    }

    if let Some(current) = capture
        && current.processes() != objects
    {
        match current.set_processes(&objects) {
            Ok(()) => log_targets(&targets, current, output_rate, events),
            Err(e) => {
                log::warning("recreating the capture", &[&e]);
                start_over(capture, state, events, Restart::TapUpdateFailed);
            }
        }
    }

    if capture.is_none() {
        match Capture::start(&objects, with_mic) {
            Ok(started) => {
                log_targets(&targets, &started, output_rate, events);
                *capture = Some(started);
                state.waiting_logged = false;
                state.restarting = false;
                state.retry_logged = false;
                state.last_chunk = None;
            }
            // A tap may not accept an empty process list; wait for a process to show up.
            Err(e) if objects.is_empty() => {
                if !state.waiting_logged {
                    log::info("no matching process yet; waiting", &[&e]);
                    state.waiting_logged = true;
                }
            }
            // Devices may still be settling after a change; try again on the next poll.
            Err(e) if state.restarting => {
                if !state.retry_logged {
                    log::warning("starting the capture again failed; retrying", &[&e]);
                    state.retry_logged = true;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(playing)
}

/// Drops the capture so that the poll starts a new one. The stream is kept in step: the time
/// until audio comes again is filled with silence.
fn start_over(
    capture: &mut Option<Capture>,
    state: &mut CaptureState,
    events: &mut Events,
    reason: Restart,
) {
    *capture = None;
    state.last_chunk = None;
    state.restarting = true;
    events.emit(Event::new("capture_restarted", SystemTime::now()).str("reason", reason.reason()));
}

fn find_targets(apps: &mut [WatchedApp]) -> Result<Vec<AudioProcess>, String> {
    for watched in apps.iter_mut() {
        // Looked up on every poll so that moved or reinstalled apps are followed.
        watched.app.bundle_paths = launch_services::app_bundle_paths(&watched.app.bundle_id);
        let not_found = watched.app.bundle_paths.is_empty();
        if not_found && !watched.warned_not_found {
            log::warning(
                &format!("no .app found for {}", watched.app.bundle_id),
                &["Matching processes by bundle ID only."],
            );
        }
        watched.warned_not_found = not_found;
    }

    let mut targets: Vec<AudioProcess> = processes::list()?
        .into_iter()
        .filter(|p| {
            let executable = p.path.as_deref().map(Path::new);
            apps.iter()
                .any(|watched| watched.app.owns(&p.bundle_id, executable))
        })
        .collect();
    targets.sort_by_key(|p| p.object);
    Ok(targets)
}

/// Checks the microphone permission before recording it. Returns false, after explaining,
/// when it was denied.
fn check_mic_permission() -> bool {
    match capture::mic_permission() {
        MicPermission::Granted => true,
        MicPermission::NotAsked => {
            log::info(
                "macOS may ask to allow the terminal app to use the microphone",
                &[],
            );
            true
        }
        MicPermission::Denied => {
            log::error(
                "the terminal app may not use the microphone",
                &[
                    "Allow it under System Settings > Privacy & Security > Microphone,\n\
                   then restart the terminal app. Or record without --mic.",
                ],
            );
            false
        }
    }
}

/// The capture's sample rate in whole hertz (Core Audio reports it as a float).
fn tap_rate(capture: &Capture) -> u32 {
    capture.sample_rate().round() as u32
}

fn log_targets(targets: &[AudioProcess], capture: &Capture, output_rate: u32, events: &mut Events) {
    let processes = events::array(targets.iter().map(|p| {
        events::object(|o| {
            let o = match p.pid {
                Some(pid) => o.num("pid", u64::from(pid.unsigned_abs())),
                None => o.raw("pid", "null"),
            };
            o.str("bundle_id", &p.bundle_id)
        })
    }));
    events.emit(
        Event::new("targets", SystemTime::now())
            .raw("processes", &processes)
            .raw(
                "mic",
                &capture
                    .mic_name()
                    .map_or_else(|| "null".to_string(), events::quote),
            ),
    );
    let tap_rate = tap_rate(capture);
    let mut lines: Vec<String> = targets
        .iter()
        .map(|p| {
            format!(
                "pid {:<6} {}",
                p.pid.map_or_else(|| "?".to_string(), |pid| pid.to_string()),
                if p.bundle_id.is_empty() {
                    "-"
                } else {
                    &p.bundle_id
                },
            )
        })
        .collect();
    if let Some(mic) = capture.mic_name() {
        lines.push(format!("mic        {mic}"));
    }
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    log::info(
        &format!(
            "capturing {} {} ({tap_rate} Hz -> {output_rate} Hz)",
            targets.len(),
            if targets.len() == 1 {
                "process"
            } else {
                "processes"
            },
        ),
        &lines,
    );
}
