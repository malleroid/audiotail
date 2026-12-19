# audiotail

## Permission

audiotail records other apps' audio with a Core Audio process tap, which needs the permission to record system audio. The permission belongs to the app that starts audiotail, usually your terminal app (Terminal, iTerm2, Ghostty, ...).

1. Open System Settings > Privacy & Security > Screen & System Audio Recording
2. Under **System Audio Recording Only**, add your terminal app with **+** (or turn it on if it is listed)
3. Quit and reopen the terminal app

Without the permission, macOS shows no prompt and no error: the tap delivers silence. audiotail warns on stderr when the captured apps are playing audio but the capture has stayed silent for a few seconds.

## Interactive mode

Run `audiotail` without `--app` from a terminal, and it asks what to record.

1. **Apps**: the short names from the config file come first, even when the app is not running. Below them are the apps that Core Audio sees now, with helper processes listed under their app. `>` marks apps that are playing audio, and these come first. Type to filter the list, press space to select (several are fine), then Enter.
2. **Settings**: apps, microphone (and its gain), rate, stop on silence, and output. Press Enter to start, or move to a line and press Enter to change it. Esc goes back, or quits from this screen.
3. **Start**: if you picked an app by bundle ID, audiotail offers to save the picked apps as a short name in the config file. Comments and order in the file are kept, and the file is created if it does not exist. Then it prints the command that records the same way, so you can reuse it.

The settings come from the command line first, then the config file, then these defaults:

- Stop after 15 minutes without sound.
- Output: when stdout is a terminal, a file in `output_dir` (else the current directory) named after the app and the start time, in `output_format`. The directory is created if needed. When stdout is a pipe or a redirect, the audio goes to stdout.

Keys are read from the terminal (`/dev/tty`) and the questions are shown on stderr, so stdout can still be piped into another command. Without a terminal, `--app` is required as before.

While recording, when stderr is a terminal, a status line shows the elapsed time, the size of the file (or the bytes written to stdout), a level meter, and the time left before stopping on silence. This works with `--app` too.

## Config file

audiotail reads defaults and short names for apps from `$XDG_CONFIG_HOME/audiotail/config.toml`, or `~/.config/audiotail/config.toml` when `XDG_CONFIG_HOME` is not set. The file is optional. `--config <PATH>` reads another file, and `--config none` reads none.

```toml
rate = 16000              # default for --rate (8000 to 192000)
stop_after_silence = 15   # default for --stop-after-silence, in minutes; 0 never stops
output_format = "wav"     # "wav" or "flac": the format when -o is given a directory
output_dir = "~/Recordings/audiotail"   # where the interactive mode saves by default
mic = false               # default for --mic; --no-mic turns it off
mic_gain = 0              # default for --mic-gain, in dB (-40 to 40)

# Short names for --app: `audiotail --app meet` captures both browsers.
[apps.meet]
macos = ["com.google.Chrome", "com.vivaldi.Vivaldi"]

[apps.slack]
macos = ["com.tinyspeck.slackmacgap"]
```

- Options on the command line win over the file, and the file wins over the built-in defaults. For example, `--stop-after-silence 0` turns off a limit set in the file.
- `--app` takes a bundle ID or a short name. A value with a dot is a bundle ID. A value without one is looked up under `[apps.<name>]`.
- Short names use lowercase letters, digits, `-` and `_`. Each one lists its bundle IDs per OS. Only `macos` is used for now, and `linux` is accepted and ignored. `audiotail --list` shows the bundle IDs of running apps.
- When `-o` is given a directory, the file is named `<app>-<YYYY-MM-DD>_<HHMM>.<ext>`. `<app>` is the short name if one was given, otherwise the app's name.
- Unknown keys and invalid values are errors. The message shows the file, the line and what is wrong.

## Microphone

`--mic` also records the default input device and mixes it into the apps' audio, so that one file holds both sides of a call at the same moment.

```sh
audiotail --app us.zoom.xos --mic -o call.wav
```

- The terminal app needs the microphone permission: System Settings > Privacy & Security > Microphone. If the permission is denied, audiotail says so and exits.
- Use headphones. With speakers, the microphone picks up the apps' audio again, so the other side is heard twice and slightly delayed.
- The microphone is recorded as it is, even while you are muted in the call app.
- Both sources are added at their own level. A limiter keeps the sum below -1 dBFS, and it acts only on loud peaks. If your voice is much quieter or louder than the apps, adjust it with `--mic-gain <dB>`, for example `--mic-gain 12`.
- The microphone is the clock of the recording: the apps' audio is resampled to the microphone's rate, so the two stay in step over long recordings. `--rate` still sets the rate of the output.
