//! Windows.
//!
//! - Raising a session: the window of its console (Windows Terminal owns the pseudo console's window since Windows 11
//!   22H2; a classic console's own window shows), else the nearest ancestor that owns a top-level window (VS Code,
//!   the Claude Desktop app). A console is reached with `AttachConsole`, which needs no window of our own.
//! - Typing `continue`: `WriteConsoleInputW` into the session's console, which needs no focus and works under
//!   ConPTY (Windows Terminal, VS Code's terminal). Sessions without a console (the Desktop app) have only their
//!   `resume-wait` hook to wake them.
//! - Monitor or shell: whether a background command's standard output is a pipe (Monitor) or its output file
//!   (Bash), read from its process parameters.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, DUPLICATE_SAME_ACCESS, ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE,
    HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_PIPE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleWindow, SetConsoleCtrlHandler, WriteConsoleInputW, INPUT_RECORD, INPUT_RECORD_0,
    KEY_EVENT, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, VkKeyScanW, MAPVK_VK_TO_VSC, VK_RETURN};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetForegroundWindow, ShowWindow, GA_ROOTOWNER, GWL_EXSTYLE, GW_OWNER, SW_RESTORE, SW_SHOWNORMAL,
    WS_EX_TOOLWINDOW,
};

use crate::process::Table;

/// What toasts are shown as: the installer's Start-menu shortcut carries this AppUserModelID.
pub const APP_ID: &str = "DhiaBenHamouda.ClaudeCodexSessions";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Claude Codex Sessions";
/// No console window for the programs the tray starts.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// A process has one console at a time: attaching to a session's is done one at a time.
static CONSOLE: Mutex<()> = Mutex::new(());

/// Runs `f` attached to the console of `pid`, then detaches. Ctrl+C in that console is ignored meanwhile (attached,
/// this process would get it too and end).
fn with_console<T>(pid: u32, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _one = CONSOLE.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        FreeConsole();
        SetConsoleCtrlHandler(None, 1);
        if AttachConsole(pid) == 0 {
            return Err(io::Error::other("it has no console (the Desktop app, an editor's chat panel)"));
        }
        let result = f();
        FreeConsole();
        result
    }
}

/// The visible, unowned top-level windows of a process, front first (EnumWindows goes in z order).
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Search {
        pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> i32 {
        let search = &mut *(data as *mut Search);
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd, &mut owner);
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
        if owner == search.pid && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() && !tool {
            search.found.push(hwnd);
        }
        1
    }
    let mut search = Search { pid, found: Vec::new() };
    unsafe { EnumWindows(Some(each), &mut search as *mut Search as LPARAM) };
    search.found
}

fn raise(hwnd: HWND) -> bool {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd) != 0
    }
}

/// The window showing a console: its own when it shows (a classic console), else the terminal that owns its
/// pseudo console window (Windows Terminal, since Windows 11 22H2).
fn console_window(pid: u32) -> Option<HWND> {
    with_console(pid, || {
        let hwnd = unsafe { GetConsoleWindow() };
        if hwnd.is_null() {
            return Ok(None);
        }
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            return Ok(Some(hwnd));
        }
        let owner = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        Ok((!owner.is_null() && owner != hwnd && unsafe { IsWindowVisible(owner) } != 0).then_some(owner))
    })
    .ok()
    .flatten()
}

/// Processes whose windows are never a session's: the desktop and taskbar, and this app.
fn is_shell(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "explorer.exe" | "sihost.exe" | "svchost.exe" | "services.exe" | "wininit.exe")
}

/// Brings the window of the terminal (or editor, or app) running the session's process to the front. False when it
/// found none.
pub fn raise_session(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if let Some(hwnd) = console_window(pid) {
        return raise(hwnd);
    }
    let Some(table) = Table::new() else {
        return false;
    };
    let me = std::process::id();
    let mut p = pid;
    for _ in 0..32 {
        let name = table.name(p);
        if name.is_empty() || is_shell(&name) || p == me {
            return false;
        }
        if let Some(&hwnd) = windows_of(p).first() {
            return raise(hwnd);
        }
        match table.parent(p) {
            Some(parent) if parent != p && parent != 0 => p = parent,
            _ => return false,
        }
    }
    false
}

fn key(c: u16, vk: u16, down: bool) -> INPUT_RECORD {
    INPUT_RECORD {
        EventType: KEY_EVENT as u16,
        Event: INPUT_RECORD_0 {
            KeyEvent: KEY_EVENT_RECORD {
                bKeyDown: down as i32,
                wRepeatCount: 1,
                wVirtualKeyCode: vk,
                wVirtualScanCode: unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16,
                uChar: KEY_EVENT_RECORD_0 { UnicodeChar: c },
                dwControlKeyState: 0,
            },
        },
    }
}

fn write_keys(input: HANDLE, keys: &[(u16, u16)]) -> io::Result<()> {
    let records: Vec<INPUT_RECORD> = keys.iter().flat_map(|&(c, vk)| [key(c, vk, true), key(c, vk, false)]).collect();
    let mut written = 0;
    if unsafe { WriteConsoleInputW(input, records.as_ptr(), records.len() as u32, &mut written) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Types `continue` and Enter into the console of the session's process, to resume it after a usage limit. The text
/// and Enter go apart, or Enter could be taken as part of a paste.
pub fn type_continue(pid: u32) -> io::Result<()> {
    if pid == 0 {
        return Err(io::Error::other("its process is not known"));
    }
    with_console(pid, || unsafe {
        let input = CreateFileW(
            wide("CONIN$").as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if input == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let text: Vec<(u16, u16)> = "continue".encode_utf16().map(|c| (c, (VkKeyScanW(c) & 0xff) as u16)).collect();
        let result = write_keys(input, &text).and_then(|()| {
            std::thread::sleep(Duration::from_millis(200));
            write_keys(input, &[(u16::from(b'\r'), VK_RETURN)])
        });
        CloseHandle(input);
        result
    })
}

/// Whether a process's standard output is a pipe, read from its process parameters (64-bit layout: the PEB's
/// `ProcessParameters` at 0x20, their `StandardOutput` at 0x28). None when it can't be told.
pub fn stdout_is_pipe(pid: u32) -> Option<bool> {
    if cfg!(not(target_pointer_width = "64")) {
        return None;
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE, 0, pid);
        if process.is_null() {
            return None;
        }
        let read = |at: usize| -> Option<usize> {
            let mut value = 0usize;
            let ok = ReadProcessMemory(process, at as _, &mut value as *mut usize as _, size_of::<usize>(), std::ptr::null_mut());
            (ok != 0).then_some(value)
        };
        let mut info: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
        let status = NtQueryInformationProcess(
            process,
            ProcessBasicInformation,
            &mut info as *mut _ as _,
            size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            std::ptr::null_mut(),
        );
        let handle = (status >= 0)
            .then(|| read(info.PebBaseAddress as usize + 0x20))
            .flatten()
            .and_then(|params| read(params + 0x28))
            .filter(|&h| h != 0);
        let mut pipe = None;
        if let Some(handle) = handle {
            let mut mine: HANDLE = std::ptr::null_mut();
            if DuplicateHandle(process, handle as HANDLE, GetCurrentProcess(), &mut mine, 0, 0, DUPLICATE_SAME_ACCESS) != 0 {
                pipe = Some(GetFileType(mine) == FILE_TYPE_PIPE);
                CloseHandle(mine);
            }
        }
        CloseHandle(process);
        pipe
    }
}

/// Windows doesn't list another process's open files cheaply: None, and a Codex daemon's threads live while it runs.
pub fn open_files(_pid: u32) -> Option<Vec<String>> {
    None
}

/// Claude Code keeps its login in `.credentials.json` on Windows.
pub fn keychain_credentials(_config: &Path) -> Option<String> {
    None
}

/// A command that opens no console window.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Shows a toast. Toasts need the AppUserModelID of a Start-menu shortcut: the installer's, else PowerShell's
/// (a build run from elsewhere).
pub fn notify(title: &str, body: &str) {
    use tauri_winrt_notification::Toast;
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("unins000.exe").exists()))
        .unwrap_or(false);
    let id = if installed { APP_ID } else { Toast::POWERSHELL_APP_ID };
    if let Err(e) = Toast::new(id).title(title).text1(body).show() {
        eprintln!("{title}: {body} ({e})");
    }
}

/// Keeps a second tray from starting: a named mutex, held as long as this process runs. False when one already runs.
pub fn single_instance() -> bool {
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, wide(r"Local\ClaudeCodexSessionsTray").as_ptr());
        !handle.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Starts the tray with Windows (`HKCU\…\Run`), or stops it from.
pub fn set_autostart(on: bool) -> io::Result<()> {
    let status = unsafe {
        if on {
            let exe = std::env::current_exe()?;
            let value = wide(format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                wide(RUN_VALUE).as_ptr(),
                REG_SZ,
                value.as_ptr() as _,
                (value.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr()) {
                2 => 0, // ERROR_FILE_NOT_FOUND: it wasn't there
                status => status,
            }
        }
    };
    if status == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(status as i32)) }
}

/// Whether the tray starts with Windows.
pub fn autostart_enabled() -> bool {
    let mut size = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_VALUE).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    status == 0
}

/// Whether the taskbar is light (Settings → Personalization → Colours → "Choose your Windows mode").
pub fn light_taskbar() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as _,
            &mut size,
        )
    };
    status == 0 && value == 1
}

/// The work area (the screen less the taskbar) of the monitor at a point, in physical pixels: left, top, right,
/// bottom.
pub fn work_area(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let RECT { left, top, right, bottom } = info.rcWork;
        Some((left, top, right, bottom))
    }
}

pub fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide(url).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Opens a terminal running `program args` in `cwd`: Windows Terminal when there is one, else a console.
pub fn open_terminal(cwd: &Path, program: &str, args: &[&str], env: &[(&str, &Path)]) -> io::Result<()> {
    let mut wt = Command::new("wt.exe");
    wt.arg("-d").arg(cwd).arg(program).args(args);
    let mut console = Command::new("cmd.exe");
    console.args(["/C", "start", "\"\"", "/D"]).arg(cwd).arg(program).args(args).creation_flags(CREATE_NO_WINDOW);
    for command in [&mut wt, &mut console] {
        for (k, v) in env {
            command.env(k, v);
        }
    }
    wt.spawn().or_else(|_| console.spawn()).map(drop)
}
