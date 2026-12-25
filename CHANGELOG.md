# Changelog

## Unreleased

- **Flyout**: no taskbar button the first time it opens.
- Tried on real Windows (x64 and ARM) with simulated sessions: install, flyout, settings, uninstall.

## 0.9.0

Feature complete for Windows; to be tried on a real Windows machine before 1.0.

- **Flyout**: a borderless window by the icon, with a section per agent, then per account: its light, its usage limit
  bars (the weekly one marked into days), its sessions with what a waiting one asks. Click a session to bring its
  terminal to the front; mute it; resume it when its limit resets; check an account's limits now.
- **Icon**: a light per account (up to four), their 5h and weekly bars with one or two accounts, pulsing while a
  session needs you; a tooltip listing every account.
- **Sweep**: sessions whose process died are removed; done Claude sessions still running a Monitor script or a
  background shell show as such; Codex threads run by Codex's shared daemon live while it runs them.
- **Usage limits**: recorded by `claude-codex-sessions-hook status-line` (Claude Code's status line, chaining the one
  the account had), asked of Anthropic's usage endpoint and of `codex app-server`, on demand, on a timer, and while
  Codex accounts work.
- **Resume after a usage limit**: plans (the ⏰ button, or the setting), the `resume-wait` hook that wakes a Claude
  session, and `continue` typed into the console of any session no hook wakes; toasts.
- **Settings window**: options, account names and order, colours, about; saved in `%APPDATA%`. Start with Windows.
- **Hook**: records the Codex daemon as a thread's host and its terminal's `codex` as its process; skips Codex's
  background agents (no transcript); says what a waiting Codex session wants to run; removes a session's mute and
  plan when it ends; refuses session ids that could leave the state dir; writes files whole, retrying a rename that
  Windows refuses for a moment; reads `settings.json` written with a BOM. A session's environment is read
  whatever the case of its variables' names, as Windows has them. New subcommands: `status-line`,
  `resume-wait`, `limits`, `plan`.
- **Installer**: per user, no administrator rights, x64 and arm64; wires and unwires the hooks; a portable zip too.
- **CI and releases**: Windows, macOS and Linux checks; the installer built on every Windows run; a release workflow
  for tags.

## 0.1.0

- The scaffold: the session model, the hook (states, the agent's process, usage-limit wind-downs), `install` and
  `uninstall`, and a tray icon coloured by the most urgent session.
