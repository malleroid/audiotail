# audiotail

English | [日本語](README.ja.md) | [简体中文](README.zh-CN.md)

Record the audio of the macOS apps you pick, and nothing else. audiotail taps the sound of Slack, Zoom, a browser or any other app with a Core Audio process tap. It writes the sound to stdout as raw PCM for another program to read, or saves it to a WAV or FLAC file. With `--mic`, your microphone goes into the same recording.

```sh
# Pick the apps from a list and start
audiotail

# Save a Zoom call, your voice included, and stop after 15 minutes of silence
audiotail --app us.zoom.xos --mic --stop-after-silence 15 -o call.wav
```

Requires macOS 14.2 (Sonoma) or later.

## Install

```sh
brew install malleroid/tap/audiotail
```

Homebrew installs a prebuilt bottle on macOS 15 and later. On macOS 14, it builds audiotail from source with Rust.

With Cargo, from crates.io:

```sh
cargo install --locked audiotail  # builds from source with a recent stable Rust
cargo binstall audiotail         # downloads the prebuilt binary instead
```

Each [GitHub Release](https://github.com/malleroid/audiotail/releases) also has prebuilt binaries for Apple silicon and Intel Macs.

To build it yourself, use `cargo build --release` in a clone of this repository. The binary is `target/release/audiotail`.

## Permissions

macOS asks for nothing up front, so set these before the first recording. The permissions belong to the app that starts audiotail, which is usually your terminal app (Terminal, iTerm2, Ghostty, ...).

**System audio** (always needed):

1. Open System Settings > Privacy & Security > Screen & System Audio Recording.
2. Under **System Audio Recording Only**, add your terminal app with **+**, or turn it on if it is listed.
3. Quit and reopen the terminal app.

Without this permission, macOS shows no prompt and no error, and the tap delivers silence. audiotail warns on stderr when the apps are playing but the capture has stayed silent for a few seconds.

**Microphone** (only for `--mic`): System Settings > Privacy & Security > Microphone. If it is denied, audiotail says so and exits.

## Usage

### Pick apps from a list

Run `audiotail` without `--app` from a terminal, and it asks what to record.

1. **Apps**: the short names from the [config file](#config-file) come first, even when their apps are not running. Below them are the apps that Core Audio sees now, with helper processes counted as part of their app. `>` marks the apps that are playing, and these come first. Type to filter the list, press space to select (several are fine), and press Enter.
2. **Settings**: apps, microphone (and its gain), rate, stop on silence, and output, plus the file of `--tee` when the audio goes to stdout. Press Enter to start, or move to a line and press Enter to change it. Esc goes back, or quits from this screen.
3. **Start**: if you picked an app by bundle ID, audiotail offers to save the picked apps as a short name in the config file. Then it prints the command that records the same way, so that you can run it again later.

Unless the command line or the config file says otherwise, the interactive mode stops after 15 minutes of silence. When stdout is a terminal, it saves to `output_dir` (or the current directory), with a name made from the app and the start time. When stdout is a pipe or a redirect, the audio goes to stdout. The program reading it expects the audio there and at the rate it was started with, so the output and the rate cannot be changed on the settings screen; set the rate with `--rate`. A `tee` line sets a file to keep as well (see [Keep a file while streaming](#keep-a-file-while-streaming)), with its own rate.

The keys are read from the terminal and the questions are shown on stderr, so stdout can still be piped into another command.

### Name the apps with `--app`

```sh
audiotail --list
```

`--list` shows the processes that Core Audio knows: PID, whether each one is using the microphone (`INPUT`) or playing (`OUTPUT`), its bundle ID and its path. Find the app you want and pass the bundle ID of the app itself to `--app`:

```sh
audiotail --app com.tinyspeck.slackmacgap -o huddle.wav
```

- audiotail also records the app's helpers: the processes inside the app's `.app` bundle, and those whose bundle ID starts with the app's bundle ID and a dot. Apps often play their sound from a helper.
- `--app` can be given more than once. The apps are mixed into one stream.
- Apps that start or quit during the recording are picked up, checked every `--poll-ms` (default 1000 ms).
- A value without a dot is a short name from the config file, such as `--app meet`.

Some bundle IDs:

| App | `--app` |
| --- | --- |
| Slack | `com.tinyspeck.slackmacgap` |
| Zoom | `us.zoom.xos` |
| Discord | `com.hnc.Discord` |
| Google Chrome | `com.google.Chrome` |

### Output

By default, audiotail writes raw PCM to stdout: signed 16-bit little-endian, mono, at 16000 Hz. Logs and the status line go to stderr. When the reader closes the pipe, audiotail exits.

- `--rate <HZ>` sets the sample rate (8000 to 192000).
- `-o <FILE>` writes to a file instead. `.wav` gives a WAV file, `.flac` a FLAC file (rates up to 96000 Hz), and any other name the raw PCM. `-o -` is stdout.
- `-o <DIR>`, an existing directory, gets a file named `<app>-<YYYY-MM-DD>_<HHMM>.<ext>`, in `output_format` from the config file (WAV unless it says otherwise).
- audiotail does not overwrite a file that exists unless `--force` is given.

While recording, when stderr is a terminal, a status line shows the elapsed time, the size written, a level meter, and the time left before stopping on silence.

```
REC 12:34  3.2 MB  [#######---]  stops after 14:05 more silence
```

Ctrl-C stops the recording and finishes the file.

The recording can be passed on to other tools, for example a speech recognizer such as [whisper.cpp](https://github.com/ggml-org/whisper.cpp) or [speech.cpp](https://github.com/nyosegawa/speech-cpp) to transcribe it.

### Keep a file while streaming

`--tee <FILE|DIR>` writes the audio to a file as well as to stdout, for example to keep the recording of a call that another tool is transcribing.

```sh
audiotail --app us.zoom.xos --tee call.flac --tee-rate 48000 | your-transcriber -
```

- The file follows the rules of `-o`: the extension picks the format, and a directory gets an automatic name. `--force` overwrites an existing file.
- `--tee-rate <HZ>` sets the file's sample rate. It defaults to `--rate`, so stdout can stay at 16000 Hz for speech recognition while the file keeps 48000 Hz.
- `--tee` needs the audio on stdout, so it cannot be combined with `-o <FILE>`.
- With `--mic`, the file has two channels: the apps on the left and the microphone on the right, after `--mic-gain`. stdout stays the mono mix. This keeps your own voice apart from the other side, for example to tell who spoke in a transcript. Without `--mic`, the file is mono.
- If the reader of stdout goes away, audiotail warns and keeps recording into the file until it is stopped.
- stdout is written from a thread of its own, so a slow reader does not hold up the file. If the reader falls more than 10 s behind, audiotail skips audio on stdout, not in the file, and warns.

### Start time and gaps

From the first sample on, audiotail keeps the stream in step with the clock. When no audio comes for a while (no matching process, the capture being recreated, or dropped frames), it writes silence for that time, to stdout and to the file alike. The start time plus a position in the stream is then the time that sound was captured. Gaps under 0.1 s are left alone, and nothing is written before the first sample.

WAV and FLAC files record the start time in local time with milliseconds: in the `ICRD` field of the WAV file's INFO chunk, and in the `DATE` tag of the FLAC file.

### Events for programs

`--events <PATH>` writes what happens while recording as JSON Lines, one object per line. audiotail appends to the file and creates it if needed. A FIFO or `/dev/fd/<N>` works too, so nothing has to stay on disk:

```sh
audiotail --app us.zoom.xos --events /dev/fd/3 \
  3> >(jq -c 'select(.event == "started")' >&2) | your-transcriber -
```

Every event has `event` and `at` (local time, RFC 3339 with milliseconds). Events and fields may be added later, so ignore the ones you do not know.

| `event` | When | Other fields |
| --- | --- | --- |
| `targets` | The captured processes change | `processes` (each with `pid` and `bundle_id`), `mic` (the device's name, or `null`) |
| `started` | The first sample is captured; `at` is its time | `rate`, `channels`, `path` (`null` for stdout), `tee` (`path`, `rate` and `channels`, or `null`) |
| `gap` | Silence was written for a stretch without audio | `offset_ms` (the position in the stream), `duration_ms` |
| `stdout_skipped` | With `--tee`, audio was skipped on stdout because its reader fell behind; stdout is now behind the clock by that much | `duration_ms` |
| `stdout_closed` | With `--tee`, the reader of stdout went away | |
| `capture_restarted` | The capture was started over; `targets` follows, and `gap` once audio comes again | `reason` (`input_changed`, `stalled` or `tap_update_failed`) |
| `stopped` | The recording ended | `reason` (`signal`, `silence`, `stdout_closed`, `size_limit` or `error`), `duration_ms` (the length of the stream) |

### Stop on silence

`--stop-after-silence <MINUTES>` stops after that many minutes without sound, so that a recording does not run on after the meeting ends. Sound is a peak of -60 dBFS or more. The count starts at the first sound, so waiting for a meeting to begin does not stop it. `0` never stops, and is the default outside the interactive mode.

### Record your microphone too

`--mic` also records the default input device and mixes it into the apps' audio, so that one recording holds both sides of a call.

```sh
audiotail --app us.zoom.xos --mic -o call.wav
```

- Use headphones. With speakers, the microphone picks up the apps' audio again, and the other side is heard twice, slightly delayed.
- The microphone is recorded as it is, including while you are muted in the call app.
- Both sources keep their own level. A limiter keeps the sum below -1 dBFS and acts only on loud peaks. If your voice is much quieter or louder than the apps, adjust it with `--mic-gain <DB>`, for example `--mic-gain 12`.
- The microphone is the clock of the recording: the apps' audio is resampled to follow it, so that the two stay in step over long recordings.

### Switching devices while recording

- The apps' audio is taken before it reaches the output device, so switching between speakers and earphones does not affect the recording.
- With `--mic`, audiotail follows the default input device. When it changes, including when you unplug the microphone in use and macOS picks another one, audiotail switches to the new device within about a second (`--poll-ms`). The moment of the switch is filled with silence, so the stream stays in step with the clock.
- If audio stops coming for 2 seconds, audiotail warns and starts the capture over.
- The built-in microphone of a MacBook records silence while the lid is closed.

## Config file

audiotail reads defaults and short names for apps from `$XDG_CONFIG_HOME/audiotail/config.toml`, or `~/.config/audiotail/config.toml` when `XDG_CONFIG_HOME` is not set. The file is optional. `--config <PATH>` reads another file, and `--config none` reads none.

```toml
rate = 16000              # default for --rate (8000 to 192000)
stop_after_silence = 15   # default for --stop-after-silence, in minutes; 0 never stops
output_format = "wav"     # "wav" or "flac": the format when -o is given a directory
output_dir = "~/Recordings/audiotail"   # where the interactive mode saves by default
mic = false               # default for --mic; --no-mic turns it off
mic_gain = 0              # default for --mic-gain, in dB (-40 to 40)
tee = "~/Recordings/audiotail/"   # default for --tee while writing to stdout; --no-tee turns it off
tee_rate = 48000          # default for --tee-rate (8000 to 192000)

# Short names for --app: `audiotail --app meet` records both browsers.
[apps.meet]
macos = ["com.google.Chrome", "org.mozilla.firefox"]

[apps.slack]
macos = ["com.tinyspeck.slackmacgap"]
```

- Options on the command line win over the file, and the file wins over the built-in defaults. For example, `--stop-after-silence 0` turns off a limit set in the file.
- `tee` applies only when the audio goes to stdout. With `-o <FILE>`, it is ignored.
- Short names use lowercase letters, digits, `-` and `_`. Each one lists its bundle IDs per OS. Only `macos` is used for now, and `linux` is accepted and ignored.
- When the interactive mode saves a short name, it keeps the comments and the order in the file, and creates the file if it does not exist.
- Unknown keys and invalid values are errors. The message shows the file, the line and what is wrong.

## Known limitations

- **A browser records all its tabs.** A process tap picks processes, not tabs, and Chromium-based browsers play every tab's sound from one helper. A call in a browser comes with the sound of the other tabs, such as a video. Mute or close them, or take the call in the desktop app.
- **Safari cannot be recorded.** Safari's sound comes from a system WebKit process outside Safari.app, which other apps may share.
- **Two meetings in the same app cannot be told apart**, such as two calls in two tabs of one browser.
- **`--mic` records while you are muted.** audiotail has no way to read the mute state of the call app, so your voice is recorded even when the others do not hear it.
- **`--mic` with speakers records an echo.** The microphone hears the apps' audio from the speakers, and the recording has the other side twice. Use headphones.

## License

[MIT](LICENSE)
