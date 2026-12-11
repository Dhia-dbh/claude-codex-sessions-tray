//! Linux and the other systems: only the core and the hook run there (the GNOME extension is the Linux app), so
//! these do nothing. They keep the workspace building and testing anywhere.

use std::io;

/// Brings the window of the terminal (or editor) running the session's process to the front. False when it
/// found none.
pub fn raise_session(_pid: u32) -> bool {
    false
}

/// Types `continue` and Enter into the terminal of the session's process, to resume it after a usage limit.
pub fn type_continue(_pid: u32) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
