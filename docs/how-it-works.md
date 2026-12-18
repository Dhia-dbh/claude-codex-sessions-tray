# How it works

```
claude / codex session ──hook event──▶ claude-codex-sessions-hook ──writes──▶ <state dir>\<id>.json
                                                                                 │ watched
                                                  claude-codex-sessions-tray ◀───┘ + a sweep of the processes
```

The state dir is `%LOCALAPPDATA%\claude-codex-sessions` on Windows and
`~/Library/Application Support/claude-codex-sessions` on macOS (`SESSIONS_STATE_DIR` overrides it). Its layout is
the GNOME extension's:

| Path | Written by | What |
|------|------------|------|
| `<session id>.json` | the hook | agent, account, state, project, directory, waiting message, process (`pid`, `pidstart`), Codex daemon (`host`, `hoststart`), when it changed |
| `muted\<session id>` | the tray | an empty file: the session is muted |
| `limits\<agent>-<account>.json` | the status line, the tray, `limits` | the account's windows: length, % used, reset time |
| `resume\<session id>.json` | the tray, `resume-wait`, `plan` | when to resume (`at`, 0 once cancelled), when that was decided (`made`), whether the setting did it (`auto`) |

Every file is written whole: to `<file>.<pid>` first, then renamed over it. On Windows, a rename over a file another
program has open for a moment is tried again for up to half a second. Leftovers of writes that were killed are
removed once a minute old.

## The hook

Claude Code and Codex run `claude-codex-sessions-hook` on each event, with the event as JSON on stdin. Codex runs it
as `claude-codex-sessions-hook --agent codex`.

| Claude Code event | Codex event | State |
|-------------------|-------------|-------|
| `SessionStart` | `SessionStart` | idle |
| `UserPromptSubmit`, `PostToolUse` | `UserPromptSubmit`, `PostToolUse` | working |
| `Notification` (permission prompt, question) | `PermissionRequest` | waiting |
| `StopFailure` with `error: rate_limit` | — | limited |
| `Stop` after a turn wound down on a usage limit | — | limited |
| `Stop` | `Stop` | done |
| — | `Interrupt` | idle |
| `SessionEnd` | `SessionEnd` | its files removed (state, mute, plan) |

- **Wound down on a limit.** As a usage limit nears or is reached, Claude Code winds the turn down itself, and that
  turn ends with `Stop`, not `StopFailure`. It leaves a note in the transcript (`usageLimitNote`: `near_limit` or
  `wrap_up`; `release` when the limit was lifted after all). The hook reads the last note since the user's prompt,
  from the transcript's end.
- **What a waiting session asks**: Claude's notification text, or for Codex the tool's description, else its name and
  command, on one line.
- **The process.** The hook walks up its parent processes to the `claude` process (`claude.exe`, or `node.exe`
  running the npm package's `cli.js`) or `codex` (`codex.exe`, or the npm package's `codex-<target>.exe`), past the
  shells in between (`bash.exe`, `cmd.exe`). It records its pid and start time, so a pid reused later isn't taken for
  the session.
- **Codex's daemon.** Recent Codex versions run their threads in a shared daemon, `codex app-server
  --managed-daemon`, that outlives the terminals. The hook then records the daemon as the session's host, and as its
  process the terminal's `codex` with the same Codex home and working directory that no other session has claimed. When
  that can't be told, the pid is 0: clicking the session can't raise its terminal, and resuming can't type into it.
- **Codex's background agents** (the memories agent) keep no transcript and never end: threads without a transcript
  are not shown.
- **Session ids** are file names: one that could leave the state dir (`..`, slashes) is ignored.
- Codex reads the output of `Stop` and `Interrupt` as JSON, so the hook prints `{}` for them.

The hook starts in about 2 ms on Linux; it does no network or heavy work on the event path.

## Wiring: `install` and `uninstall`

`claude-codex-sessions-hook install [config dir...]` (the installer runs it) edits, in every `%USERPROFILE%\.claude*`
and `.codex*` directory (or those given):

- a Claude config dir's `settings.json`: the hook for the events above (Notification matching
  `permission_prompt|elicitation_dialog`, StopFailure matching `rate_limit`), a second `StopFailure` hook
  `resume-wait` (asynchronous, `asyncRewake`, up to 10 days), and `statusLine` → `claude-codex-sessions-hook
  status-line`;
- a Codex home's `hooks.json`: the hook with `--agent codex` (SessionEnd and Interrupt allow 3 s at most).

Our entries are those whose command runs `claude-codex-sessions-hook`, wherever it is installed: installing again
replaces them, and `uninstall` removes only them, and whatever they leave empty. Keys keep their order. A file that
isn't valid JSON is left alone and reported (a UTF-8 BOM, as Notepad writes, is fine).

The commands are absolute paths with forward slashes (Claude Code on Windows runs hook commands through Git Bash, which
would read backslashes as escapes), quoted only when they contain a space (PowerShell reads a quoted program as a
string). The installer's directory has no space for that reason.

**The status line.** A status line the account already had is kept in `%APPDATA%\claude-codex-sessions\status-lines.json`,
by config dir, rather than on our command line: no shell quoting to get right. Ours runs it (through Git Bash, else
`cmd`) with the same input and prints its output, and `uninstall` puts it back.

## The tray

- **Watching.** The state dir, `limits\`, `resume\` and the settings are watched; a burst of changes makes one refresh
  (100 ms), so a state change shows as soon as the hook writes it.
- **The sweep** runs on a timer (Settings → Background check interval) and on every change, on a thread of its own:
  - A session whose process no longer runs (or runs with another start time) has crashed or been killed: its files are
    removed. One with no process known is kept for 12 hours.
  - A Codex thread hosted by the daemon lives while the daemon runs and, when known, while its terminal's `codex` runs.
    (Linux and macOS can also tell whether the daemon still has the thread loaded; Windows doesn't list another
    process's open files, and Codex sends `SessionEnd` when it unloads the thread.)
  - A done or idle Claude session still running a Monitor script shows as *monitor* (purple); one running a background
    Bash command as *shell* (blue). Claude Code runs both as a direct child `<shell> -c source …shell-snapshots…`; a
    Monitor's output is a pipe that Claude reads, a Bash command's is its output file. On Windows the tray reads the
    child's standard output handle from its process parameters to tell them apart.
- **Lights.** Each account's light is its most urgent unmuted session's: limited, waiting, working, monitor, shell,
  done, idle. The icon shows up to four accounts (the most urgent when there are more).
- **Raising a terminal.** Clicking a session brings to the front the window of its console: its own (a console window),
  or the terminal that owns its pseudo console (Windows Terminal, on Windows 11 22H2 and later). Else the window of its
  nearest ancestor that has one (VS Code, the Claude Desktop app). A background Claude session (`claude --bg`) has no
  terminal: its job comes from `claude agents --json`, then a terminal already running `claude attach <job>` is
  raised, or Windows Terminal (else a console) opens on it.
- **The flyout** is a borderless window placed by the icon (above a taskbar at the bottom, beside one on a side). It
  hides when it loses the focus or on Esc. Its list takes at most half the screen and scrolls; the footer stays.

## Usage limits

Neither CLI has a hook for its usage limits, so they come from elsewhere:

- **Claude Code** sends `rate_limits` (5-hour and 7-day) only to its
  [status line](https://code.claude.com/docs/en/statusline), and only to Pro and Max subscribers after a session's
  first response. Limits only move while a session works, so the status line records them then (when they change, or
  every 5 minutes to say they are still current), and once more when the session stops, to catch what its last turn
  used. Older than 15 minutes, the flyout says how old they are.
- **Codex** answers `account/rateLimits/read` from `codex app-server`, which needs no session. The tray asks for the
  accounts with a working Codex session (every 2 minutes by default, Settings → Codex limits check interval), once
  more when an account's sessions stop working, and once when an account with no limits known yet opens a session.
  Accounts without sessions are never asked. Codex's windows depend on the plan: 5h and weekly on paid plans, a
  monthly one on the free plan.

On demand, both are asked directly: the account's ⟳ button, and with the timer on (Settings → Check them on a
timer, or the flyout's switch), every account with a session every 15 minutes:

- **Claude Code**: `GET https://api.anthropic.com/api/oauth/usage`, what `/usage` shows, with the login Claude Code
  keeps in `<config dir>\.credentials.json` (the Keychain on macOS). A login whose token has expired is skipped:
  Claude Code renews it the next time a session runs, and renewing it here could race with that.
- **Codex**: `codex app-server` again, found on `PATH`, in npm's folder (`%APPDATA%\npm\codex.cmd`), or where nvm,
  Volta and Homebrew put it.

A ⟳ that fails says why in a notification (not signed in, login expired, network error). The timer fails silently and
tries again next time. `claude-codex-sessions-hook limits <config dir>...` does the same from a terminal.

A window whose reset time has passed counts as unused until new values arrive. A bar empties as the limit is used:
white (dark on a light taskbar), amber with 20 % or less left, a red track when none is left.

## Resuming after a usage limit

A session's resume is planned for a minute after the window that stopped it resets: the most used window that resets
later (the latest, if several are as full), asked for fresh first. When no window resets later, it is planned for
half an hour later. Plans are made three ways:

- **The ⏰ button** plans one session (any session not working or waiting in an account whose limit is used up).
  Pressed again, it cancels the plan.
- **The `resume-wait` hook.** It is Claude Code's second `StopFailure` (`rate_limit`) hook, run in the background
  (`asyncRewake`). With Settings → Resume sessions when their limit resets on, it plans the resume itself, so it works
  without the tray running.
- **The tray**, with the setting on, plans any limited session that has no plan 30 seconds after it stopped: sessions
  started before the hook was wired, and turns wound down on a limit.

When the planned time comes:

- **A Claude session's `resume-wait` hook** exits with code 2, and Claude Code wakes the session with its message: *The
  usage limit that stopped this session has reset. Carry on with the task you were doing when it stopped.* It never
  holds up `claude -p`, which waits for its hooks, and gives up as soon as the session does anything else or ends.
- **Everything else, through the console**: the tray types `continue` and Enter into the session's console with
  `WriteConsoleInputW`, which needs no focus and works in Windows Terminal, console windows and VS Code's terminal.
  This covers Codex (no usage-limit hook), and Claude sessions whose hook hasn't woken them a minute after the time.
  A toast says when a session was resumed, or why it couldn't be. Sessions without a console (the Claude Desktop app)
  can only be woken by their hook.

A plan is dropped when the session does anything else first, or ends. Nothing is typed into a session that is
working or waiting for you. Turning the setting off drops the plans it made.
