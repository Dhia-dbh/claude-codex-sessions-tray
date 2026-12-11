// no console window for the tray app
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    windows::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("claude-codex-sessions-tray only runs on Windows for now (GNOME: see gnome-claude-codex-sessions).");
    std::process::exit(1);
}
