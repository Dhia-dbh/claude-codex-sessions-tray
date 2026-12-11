//! Windows. Raising: the first ancestor of the session that owns a top-level window, or for a console session the
//! window `GetConsoleWindow` names (Windows Terminal isn't an ancestor). Typing: `AttachConsole` +
//! `WriteConsoleInputW`, which needs no focus. Neither is written yet.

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
