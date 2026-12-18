#!/usr/bin/env bash
# Runs the Windows build under Wine, to work on the tray from Linux. The icon, its colours, the tooltip, the flyout,
# the settings window and the file watcher behave as on Windows. Clicks on the icon don't reach the app (Wine stubs
# Shell_NotifyIconGetRect, which tray-icon needs), so the tray takes --open (show the flyout at start) and
# --settings [page] (0 Settings, 1 Accounts, 2 Colours, 3 About). Wine doesn't tell one process another's command
# line, so what depends on it (Monitor and shell lights, the Codex daemon's terminals) needs a real Windows.
#
#   scripts/wine.sh tray [--open] [--settings N]      build, then run the tray in a Wine desktop with a taskbar
#   scripts/wine.sh hook <session> <event> [error]    send the hook one event, as Claude Code would
#   scripts/wine.sh codex <session> <event>           the same, as Codex would
#   scripts/wine.sh limits <account> <5h %> <weekly %>   write an account's usage limits, as the status line would
#   scripts/wine.sh test                              run the tests as Windows programs
#
# Needs the x86_64-pc-windows-gnu Rust target and mingw-w64 (x86_64-w64-mingw32-gcc). Wine gets a prefix of its own
# in ~/.cache, unless WINEPREFIX says otherwise: not under target/, which may be on a drive (NTFS, exFAT) that a
# prefix doesn't work on. To keep it off your screen, run it on a virtual display: Xvfb :101 & DISPLAY=:101 …
set -eu
# Wine needs an X display even to set up a prefix; give the headless commands a hidden one
if [ -z "${DISPLAY:-}" ] && [ "${1:-}" != tray ] && command -v xvfb-run >/dev/null; then
  exec xvfb-run -a "$0" "$@"
fi
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-gnu
export WINEPREFIX=${WINEPREFIX:-${XDG_CACHE_HOME:-$HOME/.cache}/claude-codex-sessions/wine} WINEDEBUG=${WINEDEBUG:--all}
exe() { winepath -w "$PWD/target/$target/debug/$1.exe" 2>/dev/null; }
usage() { sed -n '8,12p' "$0"; exit 2; }

# a new prefix, without the Mono and Gecko installers, whose prompts hang it when there is no display
if [ ! -d "$WINEPREFIX/drive_c" ]; then
  mkdir -p "$WINEPREFIX"
  WINEDLLOVERRIDES="mscoree=;mshtml=" wineboot -i
  wineserver -w
fi

event() {   # <agent args> <session> <event> [error]
  local agent=$1; shift
  printf '{"session_id":"%s","hook_event_name":"%s","cwd":"C:/work/%s","error":"%s","message":"Claude needs your permission to use Bash","transcript_path":"C:/work/%s.jsonl","tool_name":"shell","tool_input":{"command":["cargo","test"]}}' \
    "$1" "$2" "$1" "${3:-}" "$1" | wine "$(exe claude-codex-sessions-hook)" $agent
}

case ${1:-} in
  tray)
    shift
    cargo build --target $target -p claude-codex-sessions-tray -p sessions-hook
    # a desktop named "shell" gets Wine's taskbar, and with it a notification area
    exec wine explorer /desktop=shell,"${SIZE:-1280x800}" "$(exe claude-codex-sessions-tray)" "$@" ;;
  hook)
    [ $# -ge 3 ] || usage
    event "" "$2" "$3" "${4:-}" ;;
  codex)
    [ $# -ge 3 ] || usage
    event "--agent codex" "$2" "$3" ;;
  limits)
    [ $# -ge 4 ] || usage
    now=$(date +%s)
    printf '{"session_id":"limits","rate_limits":{"five_hour":{"used_percentage":%s,"resets_at":%s},"seven_day":{"used_percentage":%s,"resets_at":%s}}}' \
      "$3" $((now + 7200)) "$4" $((now + 3 * 86400)) |
      CLAUDE_CONFIG_DIR="C:\\Users\\$USER\\.claude-$2" WINEDEBUG=-all wine "$(exe claude-codex-sessions-hook)" status-line ;;
  test)
    cargo test --workspace --target $target --lib --bins --tests ;;
  *)
    usage ;;
esac
