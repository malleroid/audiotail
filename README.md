# audiotail

## Permission

audiotail records other apps' audio with a Core Audio process tap, which needs the permission to record system audio. The permission belongs to the app that starts audiotail, usually your terminal app (Terminal, iTerm2, Ghostty, ...).

1. Open System Settings > Privacy & Security > Screen & System Audio Recording
2. Under **System Audio Recording Only**, add your terminal app with **+** (or turn it on if it is listed)
3. Quit and reopen the terminal app

Without the permission, macOS shows no prompt and no error: the tap delivers silence. audiotail warns on stderr when the captured apps are playing audio but the capture has stayed silent for a few seconds.
