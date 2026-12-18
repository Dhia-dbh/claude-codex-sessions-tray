# Development

```sh
cargo build --workspace          # Windows, macOS: the tray too; Linux: the core, the platform crate and the hook
cargo test --workspace           # anywhere
cargo clippy --workspace --all-targets -- -D warnings
```

What is tested where:

- `crates/core`: everything decided from the files: hook transitions, transcripts, account names, the wiring of
  `settings.json` / `hooks.json` (idempotent, the replaced status line kept and put back), limits parsing and the
  status line's rule, resume planning and the tray's resume decisions, liveness and the Codex daemon's terminals,
  settings, the flyout's grouping and words. Plain Rust, tested on every OS.
- `crates/platform`: the process table and finding the agent among the hook's ancestors.
- `crates/tray`: the icon's drawing.
- CI runs clippy and the tests on Windows, macOS and Linux, and builds the Windows installer.

## The Windows build from Linux, under Wine

You need the `x86_64-pc-windows-gnu` Rust target, mingw-w64 (`x86_64-w64-mingw32-gcc`; `.cargo/config.toml` names
it as the linker) and Wine. `scripts/wine.sh` builds and runs everything in a Wine prefix of its own
(`~/.cache/claude-codex-sessions/wine`):

```sh
scripts/wine.sh hook web-app Notification            # a Claude session that needs you
scripts/wine.sh hook billing StopFailure rate_limit  # one stopped by its usage limit
scripts/wine.sh codex infra PermissionRequest        # a Codex session that needs you
scripts/wine.sh limits work 42 63                    # the work account: 42 % of its 5h window used, 63 % of its week
scripts/wine.sh tray --open                          # the tray, its flyout open
scripts/wine.sh tray --settings 1                    # the tray, its settings window on Accounts
scripts/wine.sh test                                 # the tests, as Windows programs
```

The tray's account is the one in `CLAUDE_CONFIG_DIR` (Wine passes your environment through): set it per command,
`CLAUDE_CONFIG_DIR='C:\users\you\.claude-work' scripts/wine.sh hook …`.

To keep it off your screen, run it on a virtual display and watch it over VNC:

```sh
Xvfb :101 -screen 0 1400x1000x24 &
x11vnc -display :101 -localhost -forever -nopw -rfbport 5902 &
DISPLAY=:101 scripts/wine.sh tray --open
vncviewer localhost:5902
```

What Wine does and doesn't do:

- The icon, its tooltip, the flyout, the settings window, the file watcher, the sweep and the installer behave as on
  Windows. Toasts don't show (they print to stderr instead).
- Typing `continue` into a console and raising a console window work: a copy of `cmd.exe` named `claude.exe`, run in
  `wineconsole`, stands in for a session (run the hook from inside it so it records that process).
- Clicks on the icon don't reach the app (Wine stubs `Shell_NotifyIconGetRect`, which tray-icon needs): hence
  `--open` and `--settings`.
- Wine doesn't tell one process another's command line: the Monitor and shell lights, `claude -p` detection and the
  Codex daemon's terminals need a real Windows.
- Wine's taskbar counts as work area, so the flyout covers it.

The installer builds under Wine too, with Inno Setup installed in the prefix:

```sh
cargo build --release --target x86_64-pc-windows-gnu -p claude-codex-sessions-tray -p sessions-hook
wine 'C:\innosetup\ISCC.exe' /DVersion=0.9.0 /DArch=x64 '/DBinDir=..\..\target\x86_64-pc-windows-gnu\release' 'packaging\windows\claude-codex-sessions.iss'
wine dist/claude-codex-sessions-0.9.0-x64-setup.exe /VERYSILENT /TASKS="autostart,wire"
```

## Trying it on Windows

For the checks before 1.0, on a real Windows machine:

1. Install the setup from CI's artifacts (or a release), with both tasks.
2. Run `claude` in Windows Terminal, PowerShell, a console window, VS Code's terminal, the VS Code extension and the
   Desktop app, and `codex`; watch the icon and the flyout follow them. Click each session: its window comes to the
   front.
3. Kill a session's terminal: it leaves the flyout within the background check interval.
4. Fake a usage limit for a session, in PowerShell:
   `'{"session_id":"<id>","hook_event_name":"StopFailure","error":"rate_limit","cwd":"C:/x"}' | claude-codex-sessions-hook`,
   then press its ⏰ button, then edit `resume\<id>.json` to a past `at`: `continue` is typed into its console.
5. Hook start-up time: `Measure-Command { 1..100 | % { '{}' | .\claude-codex-sessions-hook.exe } }`, under 20 ms each.
6. Uninstall, and diff `settings.json` with its copy from before.
