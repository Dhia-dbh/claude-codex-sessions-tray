//! macOS, and Linux (where only the core and the hook run: the GNOME extension is the Linux app, so this is what keeps
//! the workspace building and tested there).
//!
//! macOS is the port after the Windows release. What it has so far: raising the app a session runs in (`open -a`
//! on its `.app`, no permission needed), typing into a session in tmux, notifications, the Keychain login, and a
//! LaunchAgent for starting with the session. Still to do: the Terminal / iTerm2 tab by tty (AppleScript), and
//! typing outside tmux (`CGEventPost`, which needs the Accessibility permission).

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::process::Table;

/// Brings the window of the app running the session's process to the front. False when it found none.
pub fn raise_session(pid: u32) -> bool {
    if pid == 0 || cfg!(not(target_os = "macos")) {
        return false;
    }
    let Some(mut table) = Table::new() else {
        return false;
    };
    let app = table.ancestor(pid, |_, cmd| cmd.first().is_some_and(|p| p.contains(".app/Contents/MacOS/")));
    let Some(app) = app.and_then(|p| table.cmd(p).into_iter().next()) else {
        return false;
    };
    let bundle = &app[..app.find(".app/").map_or(app.len(), |i| i + 4)];
    Command::new("open").args(["-a", bundle]).status().is_ok_and(|s| s.success())
}

/// Types `continue` and Enter into the session's terminal: through tmux, when the session runs in tmux.
pub fn type_continue(pid: u32) -> io::Result<()> {
    let mut table = Table::new().ok_or_else(|| io::Error::other("the processes can't be read"))?;
    let (Some(tmux), Some(pane)) = (table.env(pid, "TMUX"), table.env(pid, "TMUX_PANE")) else {
        return Err(io::Error::other("only sessions in tmux can be typed into on this system yet"));
    };
    let socket = tmux.split(',').next().unwrap_or_default().to_string();
    let send = |keys: &[&str]| -> io::Result<()> {
        let status = Command::new("tmux").args(["-S", &socket, "send-keys", "-t", &pane]).args(keys).status()?;
        if status.success() { Ok(()) } else { Err(io::Error::other("tmux send-keys failed")) }
    };
    send(&["-l", "continue"])?;
    std::thread::sleep(std::time::Duration::from_millis(200));
    send(&["Enter"])
}

/// Whether a process's standard output is a pipe or a socket (Linux: from /proc). None when it can't be told.
pub fn stdout_is_pipe(pid: u32) -> Option<bool> {
    let target = std::fs::read_link(format!("/proc/{pid}/fd/1")).ok()?;
    let target = target.to_string_lossy();
    Some(target.starts_with("socket:") || target.starts_with("pipe:"))
}

/// The files a process has open (Linux: from /proc); None where that can't be read.
pub fn open_files(pid: u32) -> Option<Vec<String>> {
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    Some(fds.filter_map(Result::ok).filter_map(|fd| std::fs::read_link(fd.path()).ok()).map(|p| p.to_string_lossy().into_owned()).collect())
}

/// Claude Code keeps its login in the macOS Keychain (`Claude Code-credentials`, for the default config dir).
pub fn keychain_credentials(config: &Path) -> Option<String> {
    if cfg!(not(target_os = "macos")) || config.file_name().is_some_and(|n| n != ".claude") {
        return None;
    }
    let out = Command::new("security").args(["find-generic-password", "-s", "Claude Code-credentials", "-w"]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

pub fn notify(title: &str, body: &str) {
    let shown = if cfg!(target_os = "macos") {
        let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let script = format!("display notification {} with title {}", quote(body), quote(title));
        Command::new("osascript").args(["-e", &script]).status()
    } else {
        Command::new("notify-send").args([title, body]).status()
    };
    if !shown.is_ok_and(|s| s.success()) {
        eprintln!("{title}: {body}");
    }
}

/// Keeps a second tray from starting: a lock on a file in the state dir, held as long as this process runs.
pub fn single_instance() -> bool {
    let dir = sessions_core::session::state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) = std::fs::File::create(dir.join("tray.lock")) else {
        return true;
    };
    if file.try_lock().is_err() {
        return false;
    }
    // held until the process ends
    std::mem::forget(file);
    true
}

fn launch_agent() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/LaunchAgents/io.github.dhia-dbh.claude-codex-sessions.plist"))
}

/// Starts the tray with the user's session (macOS: a LaunchAgent), or stops it from.
pub fn set_autostart(on: bool) -> io::Result<()> {
    if cfg!(not(target_os = "macos")) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let path = launch_agent().ok_or_else(|| io::Error::other("no home directory"))?;
    if !on {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>io.github.dhia-dbh.claude-codex-sessions</string>
  <key>ProgramArguments</key><array><string>{exe}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    );
    std::fs::create_dir_all(path.parent().expect("a parent"))?;
    std::fs::write(path, plist)
}

/// Whether the tray starts with the user's session.
pub fn autostart_enabled() -> bool {
    cfg!(target_os = "macos") && launch_agent().is_some_and(|p| p.exists())
}

/// macOS draws menu-bar icons for its own appearance; the icon is drawn for a dark bar.
pub fn light_taskbar() -> bool {
    false
}

pub fn work_area(_x: i32, _y: i32) -> Option<(i32, i32, i32, i32)> {
    None
}

pub fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = Command::new(opener).arg(url).spawn();
}

/// Opens a terminal running `program args` in `cwd`.
pub fn open_terminal(cwd: &Path, program: &str, args: &[&str], env: &[(&str, &Path)]) -> io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        // Terminal runs a .command file; the environment goes in it
        let script = std::env::temp_dir().join(format!("claude-codex-sessions-{}.command", std::process::id()));
        let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
        let mut text = format!("#!/bin/sh\ncd {}\n", quote(&cwd.to_string_lossy()));
        for (k, v) in env {
            text += &format!("export {k}={}\n", quote(&v.to_string_lossy()));
        }
        text += &format!("exec {} {}\n", quote(program), args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));
        std::fs::write(&script, text)?;
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let mut open = Command::new("open");
        open.args(["-a", "Terminal"]).arg(script);
        open
    } else {
        let mut terminal = Command::new("x-terminal-emulator");
        terminal.current_dir(cwd).arg("-e").arg(program).args(args);
        for (k, v) in env {
            terminal.env(k, v);
        }
        terminal
    };
    command.spawn().map(drop)
}
