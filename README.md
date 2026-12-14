# audiotail

## Permission

audiotail records other apps' audio with a Core Audio process tap, which needs the permission to record system audio. The permission belongs to the app that starts audiotail, usually your terminal app (Terminal, iTerm2, Ghostty, ...).

1. Open System Settings > Privacy & Security > Screen & System Audio Recording
2. Under **System Audio Recording Only**, add your terminal app with **+** (or turn it on if it is listed)
3. Quit and reopen the terminal app

Without the permission, macOS shows no prompt and no error: the tap delivers silence. audiotail warns on stderr when the captured apps are playing audio but the capture has stayed silent for a few seconds.

## Config file

audiotail reads defaults and short names for apps from `$XDG_CONFIG_HOME/audiotail/config.toml`, or `~/.config/audiotail/config.toml` when `XDG_CONFIG_HOME` is not set. The file is optional. `--config <PATH>` reads another file, and `--config none` reads none.

```toml
rate = 16000              # default for --rate (8000 to 192000)
stop_after_silence = 15   # default for --stop-after-silence, in minutes; 0 never stops
output_format = "wav"     # "wav" or "flac": the format when -o is given a directory
output_dir = "~/Recordings/audiotail"   # reserved for the interactive mode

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
