# Accounts: how they are detected

Claude Code keeps each account's login, settings and history in a **config directory**: `%USERPROFILE%\.claude` by
default, or the directory named by the `CLAUDE_CONFIG_DIR` environment variable. Running more than one account means
giving each its own directory, for instance with a PowerShell function in your profile:

```powershell
function claude-work { $env:CLAUDE_CONFIG_DIR = "$HOME\.claude-work"; claude @args; Remove-Item Env:CLAUDE_CONFIG_DIR }
```

or in Git Bash, `alias claude-work='CLAUDE_CONFIG_DIR=~/.claude-work claude'`.

## From config directory to account

The hook runs inside each session, so it inherits that session's `CLAUDE_CONFIG_DIR`. It turns the directory's name
into an **account id**: take the directory's name, then remove a leading `.claude` and a leading `-`. If nothing is
left, the id is `default`.

| `CLAUDE_CONFIG_DIR` | Account id |
|---------------------|------------|
| not set (`%USERPROFILE%\.claude`) | `default` |
| `%USERPROFILE%\.claude-work` | `work` |
| `D:\any\path\.claude-personal` | `personal` |

The tray groups sessions by it, with one light and one flyout section per account.

The id is also used the other way. To ask for an account's limits, the tray uses the config dir its sessions run with
(read from their environment), else `%USERPROFILE%\.claude-<id>` (`.claude` for `default`).

## What you need to do

- **Name each config directory `.claude-<name>`.** Other names still work for grouping, but asking for limits and
  opening background sessions expect this layout when no session of the account runs.
- **Wire the hook into every account.** Each account reads its own `settings.json`, so an account without the hook
  never reports its sessions. The installer wires every `%USERPROFILE%\.claude*` directory; for one created later,
  use Settings → Advanced → Hooks → Wire, or run `claude-codex-sessions-hook install`.
- **Start `claude` with the variable already set.** The hook only sees the environment the session started with.

## Codex

Codex keeps each account in a **Codex home**: `%USERPROFILE%\.codex` by default, or the directory named by
`CODEX_HOME`. The same rule applies, with `.codex` in place of `.claude`: `.codex-work` is `work`.

Codex and Claude accounts are kept apart: a Codex `work` account and a Claude `work` account get separate lights and
separate flyout sections. The hook goes in each Codex home's `hooks.json`; trust it once with `/hooks` in Codex.

## Display names and order

The id is fixed, but what you see isn't: **Settings → Accounts** lets you give each account a display name and move
it up or down within its agent. The order is used in the icon and the flyout. Accounts not in the saved order yet come
last, alphabetically.

The list has every `.claude`, `.claude-*`, `.codex` and `.codex-*` directory in your profile, plus any account a
running session reports. Names and order are saved in `settings.json`, keyed by account: `work` for a Claude account,
`codex:work` for a Codex one (the GNOME extension's keys).
