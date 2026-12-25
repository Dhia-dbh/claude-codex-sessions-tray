# Claude & Codex Sessions: tray

[![CI](https://github.com/Dhia-dbh/claude-codex-sessions-tray/actions/workflows/ci.yml/badge.svg)](https://github.com/Dhia-dbh/claude-codex-sessions-tray/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A light in the Windows notification area for every [Claude Code](https://claude.com/claude-code) and
[Codex](https://developers.openai.com/codex) session on your computer, across accounts: which one needs you, which
is working, which hit its usage limit, and how much of each account's 5-hour and weekly limits is left. Click a
session to bring its terminal to the front. A session stopped by its usage limit can carry on by itself once the limit
resets.

The Windows counterpart of the GNOME extension
[gnome-claude-codex-sessions](https://github.com/Dhia-dbh/gnome-claude-codex-sessions), with the same hook, the same
files and the same behaviour. macOS is planned.

<p align="center"><img src="docs/screenshots/flyout.png" alt="The flyout: Claude Code accounts Work and Personal, a Codex account, each with its 5h and weekly limit bars and its sessions" width="422"></p>

> **Status: 0.9, feature complete for Windows.** Everything below is built and tested. The released installer has been
> tried on real Windows (Server 2025 on x64, Windows 11 on ARM): it installs, shows simulated Claude Code and Codex
> sessions with their limits, and uninstalls cleanly. It has not yet been used with real sessions on a real Windows
> machine; that check comes before 1.0. If you try it, please
> [tell how it went](https://github.com/Dhia-dbh/claude-codex-sessions-tray/issues/new?template=tester-report.yml).

## What it shows

- **The icon**: one light per account (up to four), coloured by its most urgent unmuted session. With one or two
  accounts, each light has its 5h and weekly bars under it. The tooltip lists every account.
- **The flyout** (left click): a section per agent, then per account: its light, its limit bars (with a mark per day
  on the weekly bar) and its sessions, most urgent first.
- **The menu** (right click): Settings, Accounts, Colours, About, Quit.

| Light | State |
|-------|-------|
| dark red, ringed | hit its usage limit |
| red, pulsing | needs you: a permission prompt or a question |
| amber | working |
| purple | done, with a Monitor script still running |
| blue | done, with a background shell command still running |
| green | done |
| grey | idle (hidden by default) |
| hollow ring | every session of the account is muted |

In the flyout:

- **Click a session** to bring its terminal (Windows Terminal, a console, VS Code, the Claude Desktop app) to the front.
  A background Claude session (`claude --bg`) opens in a terminal attached to it.
- **⟳** on an account checks its usage limits now. **⏰** on a session resumes it when its limit resets (lit while
  planned; press again to cancel). **👁** mutes a session: it no longer colours its account's light.
- **Check usage limits every … min** checks every account with a session on a timer.

<p align="center"><img src="docs/screenshots/settings.png" alt="The settings window: Settings, Accounts and Colours pages" width="900"></p>

## Install

Download `claude-codex-sessions-<version>-x64-setup.exe` (or `-arm64-`) from the
[latest release](https://github.com/Dhia-dbh/claude-codex-sessions-tray/releases/latest) and run it. It installs
for your user only (no administrator rights) to `%LOCALAPPDATA%\Programs\claude-codex-sessions`, and:

- wires the hook into every Claude Code account (`%USERPROFILE%\.claude`, `.claude-*`) and Codex home (`.codex`,
  `.codex-*`), by absolute path, so it works from the terminal, VS Code and the Desktop app alike;
- can start the tray when you sign in;
- starts it.

Sessions already running pick up the hook when they are restarted. **Codex** runs a hook only once you trust it:
start `codex`, type `/hooks` and trust the `claude-codex-sessions-hook` entries (once per Codex home).

A portable zip is in each release too: put both programs anywhere, run
`claude-codex-sessions-hook install` once, then start `claude-codex-sessions-tray`.

**Uninstalling** (Settings → Apps) unwires the hook and puts back any status line it had replaced. It asks whether
to remove the sessions' state and the settings too.

The releases are not code-signed yet, so SmartScreen may warn the first time; see
[docs/releasing.md](docs/releasing.md).

## How it works

```
claude / codex session ──hook event──▶ claude-codex-sessions-hook ──writes──▶ %LOCALAPPDATA%\claude-codex-sessions\<id>.json
                                                                                 │ watched
                                                  claude-codex-sessions-tray ◀───┘ + a sweep of the processes
```

- **The hook** (`claude-codex-sessions-hook`, a small console program) runs on each session event and records the
  session's state, project, account and process. It is also Claude Code's **status line**, which is the only place
  Claude Code tells its usage limits; a status line you already had keeps running and showing.
- **The tray** watches those files, and sweeps the processes on a timer for what no hook reports: sessions that were
  killed, and Monitor scripts or background shells still running after a turn.
- **Usage limits** come from Claude Code's status line while its sessions work, from `codex app-server` for Codex,
  and on demand from Anthropic's usage endpoint (as `/usage` shows them), with the login Claude Code keeps.
- **Resuming**: when a limit stops a Claude session, a second hook waits in the background and wakes the session once
  the limit resets. The tray types `continue` into the console of any session no hook wakes (Codex, sessions started
  before the hook was wired).

More: [docs/how-it-works.md](docs/how-it-works.md), [docs/settings.md](docs/settings.md),
[docs/accounts.md](docs/accounts.md).

### Accounts

Each Claude Code config directory is an account: `%USERPROFILE%\.claude` is `default`, `.claude-work` is `work`
(`CLAUDE_CONFIG_DIR`); the same for Codex with `.codex` (`CODEX_HOME`). Give them names and an order in
Settings → Accounts.

### What Windows allows, and what it doesn't

- Windows Terminal is raised, not the tab the session is in.
- Typing `continue` works for sessions with a console (Windows Terminal, a console window, VS Code's terminal). Claude
  Desktop and editor chat panels have none: their sessions are woken by the hook only.
- The flyout tells Monitor scripts from background shells by whether the command's output is a pipe.

## Design

- **Native Rust, no browser, no runtime**: two programs, a few MB, a few MB of RAM when idle. The flyout and the
  settings window are [Slint](https://slint.dev) with its software renderer: no WebView2, no .NET, no GPU needed.
- **The hook is its own console program**, not a mode of the tray app: the tray has no console, and a hook starts on
  every Claude Code event, so it must start fast (about 2 ms on Linux). It needs neither bash, jq nor curl.
- **The same files as the GNOME extension**: a status file per session, `muted\`, `limits\`, `resume\`. The tray's
  settings are a JSON file in `%APPDATA%\claude-codex-sessions\`.
- **One codebase, two releases.** Only `crates/platform` knows the OS; CI builds and tests on Windows, macOS and
  Linux, so the macOS release is a matter of finishing `unix.rs` and packaging.

```
crates/core       sessions, hook transitions, limits, resume plans, settings, wiring, the flyout's model (no OS calls)
crates/platform   the OS: processes, raising a window, typing into a console, toasts, autostart, limit checks
crates/hook       claude-codex-sessions-hook: the hook, the status line, resume-wait, limits, plan, install, uninstall
crates/tray       claude-codex-sessions-tray: the tray icon, the flyout, the settings window (ui/*.slint)
packaging/windows the Inno Setup installer
```

## Build

```sh
cargo build --release --workspace   # on Windows and macOS, builds the tray too; on Linux, the core and the hook
cargo test --workspace              # anywhere
```

On Linux, the Windows build runs under Wine: see [docs/development.md](docs/development.md) for building, trying
the tray with fake sessions, and running the tests as Windows programs.

## Roadmap

- [x] Hook: states, the agent's process, Codex's shared daemon, usage-limit wind-downs; install and uninstall
- [x] Sweep: dead sessions, Monitor scripts and background shells
- [x] Flyout: sessions by agent and account, mute, click to raise, the right-click menu
- [x] Usage limits: status line, Anthropic's usage endpoint, `codex app-server`, bars, timed checks
- [x] Resume after a limit: plans, the alarm button, the `resume-wait` hook, typing into the console, toasts
- [x] Settings window: options, account names and order, colours, about
- [x] Installer (x64, arm64), portable zip, release workflow
- [ ] Try it on a real Windows machine: terminal, VS Code and Desktop sessions, Codex hooks on Windows → **1.0**
- [ ] Code signing, `winget`
- [ ] macOS: raising Terminal and iTerm2 tabs, typing outside tmux, a notarized `.dmg`, a Homebrew cask

## License

MIT. The windows are made with [Slint](https://slint.dev), used under its
[royalty-free license](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md)
(its badge is on the About page).

Not affiliated with Anthropic or OpenAI.
