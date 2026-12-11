# Claude & Codex Sessions: tray

A small native tray app that shows what every [Claude Code](https://claude.com/claude-code) and
[Codex](https://developers.openai.com/codex) session on your computer is doing: one icon, coloured by the most
urgent session. The Windows counterpart of the GNOME extension
[gnome-claude-codex-sessions](https://github.com/Dhia-dbh/gnome-claude-codex-sessions); macOS is planned.

> **Status: early scaffold.** The hook, the session model and a tray icon that follows the sessions exist. The
> flyout, usage limits, resuming after a limit and the installer do not yet.

## Design

- **Native Rust, no browser, no runtime.** One static `.exe` (target: a few MB, a few MB of RAM when idle). No
  WebView2, no .NET, no Electron.
- **Works with the terminal, the Desktop app and the VS Code extension.** They all read the same Claude Code
  settings, so the hook is wired into `settings.json` by absolute path and doesn't need `claude` on `PATH`.
- **The hook is its own console program** (`claude-codex-sessions-hook`), not a mode of the tray app: the tray has
  no console, and a hook starts on every Claude Code event, so it must start fast.
- **State is a file per session** in `%LOCALAPPDATA%\claude-codex-sessions\` (macOS:
  `~/Library/Application Support/claude-codex-sessions/`), watched with the file-system change API for instant
  updates.
- **One codebase, two releases.** Only `crates/platform` knows the OS; CI builds and tests on Windows, macOS and
  Linux, so the macOS release is a matter of filling in `macos.rs` and packaging.

```
crates/core       session model, hook transitions, account naming (no OS calls; builds and tests anywhere)
crates/platform   everything OS-specific: processes, raising a terminal, typing into it (windows.rs, macos.rs)
crates/hook       claude-codex-sessions-hook: Claude Code / Codex hook
crates/tray       claude-codex-sessions-tray: the tray app (Windows first; macOS builds, ships later)
```

## Roadmap

- [x] Wire the hook into every `%USERPROFILE%\.claude*` `settings.json` and `.codex*` `hooks.json`
  (`claude-codex-sessions-hook install`, `uninstall`)
- [x] Walk up to the claude / codex process for the pid (live vs killed sessions)
- [ ] Flyout: sessions by agent and account, mute, click to raise the terminal
- [ ] Usage limits (5-hour and weekly) from the status-line payload, falling back to the stored OAuth credentials
- [ ] Resume after a limit (optional; needs a `claude` binary, found on `PATH` or in the VS Code extension)
- [ ] Installer (`setup.exe`), start with Windows, code signing, `winget`
- [ ] Settings window; macOS

## Build

```sh
cargo build --release --workspace   # on Windows and macOS, builds the tray too
cargo test --workspace              # anywhere
```

On Linux, the Windows build runs under Wine. You need the `x86_64-pc-windows-gnu` Rust target and mingw-w64:

```sh
scripts/wine.sh tray                    # the tray in a Wine desktop with a taskbar
scripts/wine.sh hook app Notification   # send it a hook event: the icon turns red
scripts/wine.sh test                    # the tests, as Windows programs
```

The icon, its colours, the tooltip and the file watcher behave as on Windows. Clicks and menus don't: Wine stubs
`Shell_NotifyIconGetRect`, and tray-icon ignores clicks without it.

## License

MIT
