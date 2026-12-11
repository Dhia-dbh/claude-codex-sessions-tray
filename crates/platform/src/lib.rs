//! Everything that depends on the operating system, so the hook and the tray app don't. Processes go through
//! `sysinfo` on every OS; what it can't do (raising a window, typing into a terminal) has one module per OS with
//! the same functions, and exactly one of them is compiled.

pub mod process;

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(not(any(windows, target_os = "macos")), path = "fallback.rs")]
mod os;

pub use os::{raise_session, type_continue};
