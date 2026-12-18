# Settings

Open the settings from the flyout (**Settings…**), or from the icon's right-click menu, which opens each page
directly. Changes apply at once.

The window has four pages:

- **Settings**: the options below.
- **Accounts**: each account's display name, and their order in the icon and the flyout ([accounts.md](accounts.md)).
- **Colours**: what each light, agent mark, usage bar and flyout button means.
- **About**: version, author and links.

| Group | Option | Default | What it does |
|-------|--------|---------|--------------|
| Sessions | Show idle sessions | off | Show sessions that haven't run a turn since they started |
| Sessions | Show finished sessions | on | Show sessions whose last turn has ended |
| Tray icon | Pulse when a session needs you | on | Blink the icon while an account has a waiting session |
| Tray icon | Show usage limits in the icon | on | Each account's 5h and weekly bars under its light, when one or two accounts share the icon (the flyout always shows them) |
| Tray icon | Start when you sign in | the installer's choice | Start the tray with Windows (`HKCU\…\Run`; a LaunchAgent on macOS) |
| Flyout | Show what a waiting session is asking | on | The prompt text under a waiting session |
| Flyout | Show when limits reset as a time of day | off | Each limit row says when it resets as a 24h time (“resets at 19:55”, with the weekday when a day or more away), and the time left on hover. Off, the other way round |
| Usage limits | Sections on the weekly bar | 7 | Small marks split the weekly bar in the flyout into this many equal shares (1 to 7). With 7, one per day: a day's use should take the fill back by one mark at most. 1 for none |
| Usage limits | Check them on a timer | off | Ask for the limits of every account with a session, idle ones too, every few minutes. The same switch is in the flyout. Off, limits only update as sessions work. See [how-it-works.md](how-it-works.md#usage-limits) |
| Usage limits | Minutes between checks | 15 | How often the timer asks (5 to 1440 minutes) |
| Usage limits | Resume sessions when their limit resets | off | A session stopped by its usage limit carries on by itself once the limit resets. The ⏰ button in the flyout does this for one session. See [how-it-works.md](how-it-works.md#resuming-after-a-usage-limit) |
| Advanced | Background check interval | 10 s | How often to check for crashed sessions, Monitor scripts and background shells (1 to 300 s). Hook updates show at once |
| Advanced | Codex limits check interval | 120 s | How often to ask Codex for the limits of accounts with a working session (60 to 3600 s). Idle accounts are not asked |
| Advanced | Hooks: Wire / Unwire | — | Run `claude-codex-sessions-hook install` (or `uninstall`) again: for an account created since the install |

Hidden sessions are counted in the flyout ("2 hidden sessions"), so they aren't lost.

## In the flyout

| Button | Where | What it does |
|--------|-------|--------------|
| ⟳ refresh | each account's header | Check the account's usage limits now. Says why in a notification if it can't |
| ⏰ alarm | a session stopped by its limit, and any session not working or waiting in an account with a limit used up | Resume the session when the limit resets. Lit (amber) while planned, and the session says when; press again to cancel |
| 👁 eye | each session | Mute the session: it no longer colours its account's light in the icon |
| Check usage limits every … min | under the sessions | Same as Check them on a timer |

The list is at most half the screen tall, and scrolls. The switch and **Settings…** stay below it. Esc, or a click
anywhere else, closes the flyout.

## The settings file

The options are kept in `%APPDATA%\claude-codex-sessions\settings.json` (`~/Library/Application
Support/claude-codex-sessions/settings.json` on macOS; `SESSIONS_CONFIG_DIR` overrides the directory). The tray
notices when it is edited by hand. Missing keys take their default, and numbers are kept within their range:

```json
{
  "show_idle": false,
  "show_done": true,
  "pulse_waiting": true,
  "show_limits": true,
  "show_messages": true,
  "reset_clock": false,
  "weekly_sections": 7,
  "refresh_interval": 10,
  "limits_interval": 120,
  "limits_auto_check": false,
  "limits_check_minutes": 15,
  "auto_resume": false,
  "account_order": ["work", "personal", "codex:default"],
  "account_names": { "work": "Company", "codex:default": "Codex" }
}
```

The same directory holds `status-lines.json`, the status lines the hook replaced (see
[how-it-works.md](how-it-works.md#wiring-install-and-uninstall)).
