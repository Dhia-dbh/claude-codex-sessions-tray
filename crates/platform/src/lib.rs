//! Everything that depends on the operating system, so the hook and the tray app don't. Processes go through
//! `sysinfo` on every OS ([`process`]) and limits through HTTP and `codex app-server` ([`fetch`]); the rest (raising a
//! window, typing into a terminal, toasts, autostart) has one module per OS with the same functions, and exactly one
//! of them is compiled: `windows.rs`, or `unix.rs` for macOS and Linux.

pub mod fetch;
pub mod process;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "unix.rs")]
mod os;

pub use os::{
    autostart_enabled, command, keychain_credentials, light_taskbar, notify, open_files, open_terminal, open_url,
    raise_session, set_autostart, single_instance, stdout_is_pipe, type_continue, work_area,
};
