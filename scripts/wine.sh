#!/usr/bin/env bash
# Runs the Windows build under Wine, to work on the tray from Linux. The icon, its colours, the tooltip and the file
# watcher behave as on Windows; clicks and menus don't (Wine stubs Shell_NotifyIconGetRect, which tray-icon needs).
#
#   scripts/wine.sh tray                              build, then run the tray in a Wine desktop with a taskbar
#   scripts/wine.sh hook <session> <event> [error]    send the hook one event, as Claude Code would
#   scripts/wine.sh test                              run the tests as Windows programs
#
# Needs the x86_64-pc-windows-gnu Rust target and mingw-w64 (x86_64-w64-mingw32-gcc). Wine gets a prefix of its own
# in ~/.cache, unless WINEPREFIX says otherwise: not under target/, which may be on a drive (NTFS, exFAT) that a
# prefix doesn't work on.
set -eu
# Wine needs an X display even to set up a prefix; give the headless commands a hidden one
if [ -z "${DISPLAY:-}" ] && [ "${1:-}" != tray ] && command -v xvfb-run >/dev/null; then
  exec xvfb-run -a "$0" "$@"
fi
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-gnu
export WINEPREFIX=${WINEPREFIX:-${XDG_CACHE_HOME:-$HOME/.cache}/claude-codex-sessions/wine} WINEDEBUG=${WINEDEBUG:--all}
exe() { winepath -w "$PWD/target/$target/debug/$1.exe" 2>/dev/null; }

# a new prefix, without the Mono and Gecko installers, whose prompts hang it when there is no display
if [ ! -d "$WINEPREFIX/drive_c" ]; then
  mkdir -p "$WINEPREFIX"
  WINEDLLOVERRIDES="mscoree=;mshtml=" wineboot -i
  wineserver -w
fi

case ${1:-} in
  tray)
    cargo build --target $target -p claude-codex-sessions-tray -p sessions-hook
    # a desktop named "shell" gets Wine's taskbar, and with it a notification area
    exec wine explorer /desktop=shell,"${SIZE:-1280x800}" "$(exe claude-codex-sessions-tray)" ;;
  hook)
    [ $# -ge 3 ] || { sed -n '5,7p' "$0"; exit 2; }
    printf '{"session_id":"%s","hook_event_name":"%s","cwd":"C:/work/%s","error":"%s","message":"Allow Bash?"}' \
      "$2" "$3" "$2" "${4:-}" | wine "$(exe claude-codex-sessions-hook)" ;;
  test)
    cargo test --workspace --target $target --lib --bins --tests ;;
  *)
    sed -n '5,7p' "$0"; exit 2 ;;
esac
