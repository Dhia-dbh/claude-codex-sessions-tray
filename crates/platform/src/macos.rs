//! macOS, after the Windows release. Raising: `NSRunningApplication.activate` on the app owning the session, and
//! the tab by tty through AppleScript for Terminal and iTerm2. Typing: `tmux send-keys`, else AppleScript or
//! `CGEventPost`, which needs the Accessibility permission.

use std::io;

/// Brings the window of the terminal (or editor) running the session's process to the front. False when it
/// found none.
pub fn raise_session(_pid: u32) -> bool {
    false // TODO
}

/// Types `continue` and Enter into the terminal of the session's process, to resume it after a usage limit.
pub fn type_continue(_pid: u32) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into()) // TODO
}
