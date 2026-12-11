// no console window for the tray app
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
mod app;

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    app::run();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("claude-codex-sessions-tray runs on Windows and macOS (GNOME: see gnome-claude-codex-sessions).");
    std::process::exit(1);
}
