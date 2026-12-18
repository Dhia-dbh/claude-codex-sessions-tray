use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    /// a status file without an agent is Claude's (the hook wrote none before Codex)
    #[default]
    Claude,
    Codex,
}

impl Agent {
    pub const ALL: [Agent; 2] = [Agent::Claude, Agent::Codex];

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    /// The name people know it by.
    pub fn title(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
        }
    }

    /// Its mark before its accounts: ✳ for Claude Code, `>_` for Codex.
    pub fn mark(self) -> &'static str {
        match self {
            Agent::Claude => "✳",
            Agent::Codex => ">_",
        }
    }

    pub fn from_name(name: &str) -> Option<Agent> {
        Agent::ALL.into_iter().find(|a| a.name() == name)
    }

    /// Whether a process (its name and command line) is this agent. Claude Code is `claude`, or `node` running the
    /// npm package (on Linux and macOS that one renames itself `claude`, on Windows it stays `node.exe`). Codex is
    /// `codex`, or the npm package's native binary, named after its target (`codex-x86_64-pc-windows-msvc.exe`).
    pub fn is_process(self, name: &str, cmd: &[OsString]) -> bool {
        let name = name.to_ascii_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        match self {
            Agent::Claude => {
                name == "claude"
                    || name == "node" && cmd.iter().any(|a| a.to_string_lossy().contains("claude-code"))
            }
            Agent::Codex => name == "codex" || name.starts_with("codex-"),
        }
    }
}

/// Most urgent first: the derived order is what picks the colour of an account's light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// the turn stopped on a usage limit
    Limited,
    /// needs you: a permission prompt or a question
    Waiting,
    Working,
    /// turn ended, a Monitor script is still running (found by the tray, never written by the hook)
    Monitor,
    /// turn ended, a background shell command is still running (likewise)
    Shell,
    Done,
    Idle,
}

impl State {
    pub const ALL: [State; 7] =
        [State::Limited, State::Waiting, State::Working, State::Monitor, State::Shell, State::Done, State::Idle];

    pub fn name(self) -> &'static str {
        match self {
            State::Limited => "limited",
            State::Waiting => "waiting",
            State::Working => "working",
            State::Monitor => "monitor",
            State::Shell => "shell",
            State::Done => "done",
            State::Idle => "idle",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            State::Limited => "hit its usage limit",
            State::Waiting => "needs you",
            State::Working => "working",
            State::Monitor => "monitoring a script",
            State::Shell => "waiting on a shell",
            State::Done => "done",
            State::Idle => "idle",
        }
    }

    /// Whether the session is busy or needs you: nothing is typed into it then, and it can't be resumed.
    pub fn is_busy(self) -> bool {
        matches!(self, State::Working | State::Waiting)
    }
}

fn is_zero<T: Default + PartialEq>(n: &T) -> bool {
    *n == T::default()
}

fn default_account() -> String {
    "default".into()
}

/// One `<session id>.json` file in the state directory. The same layout as the GNOME extension's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub session: String,
    #[serde(default)]
    pub agent: Agent,
    #[serde(default = "default_account")]
    pub account: String,
    pub state: State,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub message: String,
    /// the claude / codex process; 0 when unknown
    #[serde(default)]
    pub pid: u32,
    /// start time of that process, to tell a live session from a reused pid
    #[serde(default)]
    pub pidstart: u64,
    /// for a Codex thread run by the shared Codex daemon (`codex app-server --managed-daemon`): the daemon. `pid` is
    /// then the terminal's `codex`, or 0 when the hook couldn't tell which one it is.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub host: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub hoststart: u64,
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub started: u64,
    /// muted: kept out of its account's light (a file in `muted/`, not a field the hook writes)
    #[serde(skip)]
    pub muted: bool,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `SESSIONS_STATE_DIR`, else the per-user data directory: `%LOCALAPPDATA%` on Windows, `~/Library/Application
/// Support` on macOS (not `~/Library/Caches`, which macOS may empty under a running session).
pub fn state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SESSIONS_STATE_DIR") {
        return PathBuf::from(dir);
    }
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("claude-codex-sessions")
}

pub fn session_path(dir: &Path, session: &str) -> PathBuf {
    dir.join(format!("{session}.json"))
}

/// `muted/<session id>`: an empty file for each muted session.
pub fn muted_path(dir: &Path, session: &str) -> PathBuf {
    dir.join("muted").join(session)
}

pub fn is_muted(dir: &Path, session: &str) -> bool {
    muted_path(dir, session).exists()
}

pub fn set_muted(dir: &Path, session: &str, muted: bool) -> io::Result<()> {
    let path = muted_path(dir, session);
    if muted {
        fs::create_dir_all(dir.join("muted"))?;
        fs::write(path, "")
    } else {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Deletes a session's files: its state, its mute and its resume plan.
pub fn remove_session(dir: &Path, session: &str) {
    let _ = fs::remove_file(session_path(dir, session));
    let _ = fs::remove_file(muted_path(dir, session));
    let _ = fs::remove_file(crate::resume::plan_path(dir, session));
}

/// A session id is a file name: anything that could leave the directory is refused.
pub fn valid_id(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 200
        && session.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !session.starts_with('.')
}

/// Writes a file whole, or not at all: to `<file>.<pid>` first, then renamed over it, so a reader never sees half a
/// file. The temporary file is removed if the write fails. On Windows a rename over a file that another program
/// (the tray, a virus scanner) has open for a moment fails with "access denied": it is tried again for a while.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = fs::write(&tmp, bytes).and_then(|()| {
        let mut tries = 0;
        loop {
            match fs::rename(&tmp, path) {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Removes what writes killed outright left behind (`<name>.json.<pid>`, see [`write_atomic`]) once a minute old.
pub fn sweep_temporary(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let minute_ago = SystemTime::now() - Duration::from_secs(60);
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some((_, suffix)) = name.rsplit_once(".json.") else {
            continue;
        };
        let leftover = suffix == "tmp" || !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit());
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < minute_ago);
        if leftover && old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Every readable session in `dir`, most urgent first, with whether it is muted. Files that don't parse
/// (half-written, foreign) are skipped.
pub fn load_sessions(dir: &Path) -> Vec<Session> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sessions: Vec<Session> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| serde_json::from_slice::<Session>(&fs::read(p).ok()?).ok())
        .filter(|s| valid_id(&s.session))
        .collect();
    for s in &mut sessions {
        if s.account.is_empty() {
            s.account = default_account();
        }
        s.muted = is_muted(dir, &s.session);
    }
    sort(&mut sessions);
    sessions
}

/// Most urgent first, then the most recently updated.
pub fn sort(sessions: &mut [Session]) {
    sessions.sort_by(|a, b| a.state.cmp(&b.state).then(b.updated.cmp(&a.updated)));
}

/// The most urgent state of the unmuted sessions, or None when there are none.
pub fn worst_state(sessions: &[Session]) -> Option<State> {
    sessions.iter().filter(|s| !s.muted).map(|s| s.state).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn knows_the_agents_processes() {
        assert!(Agent::Claude.is_process("claude", &[]));
        assert!(Agent::Claude.is_process("Claude.exe", &[]));
        let npm = cmd(&["node", "C:/Users/a/AppData/Roaming/npm/node_modules/@anthropic-ai/claude-code/cli.js"]);
        assert!(Agent::Claude.is_process("node.exe", &npm));
        assert!(!Agent::Claude.is_process("node.exe", &cmd(&["node", "server.js"])));
        assert!(!Agent::Claude.is_process("claude-codex-sessions-hook.exe", &[]));
        assert!(!Agent::Claude.is_process("bash.exe", &[]));

        assert!(Agent::Codex.is_process("codex", &[]));
        assert!(Agent::Codex.is_process("codex-x86_64-pc-windows-msvc.exe", &[]));
        assert!(!Agent::Codex.is_process("claude", &[]));
    }

    #[test]
    fn reads_the_gnome_extensions_files() {
        let dir = tempfile::tempdir().unwrap();
        // from before Codex: no agent; and a Codex thread run by the daemon
        fs::write(dir.path().join("a.json"), r#"{"session":"a","account":"work","state":"done","project":"p","cwd":"/p","message":"","pid":5,"pidstart":9,"updated":20,"started":10}"#).unwrap();
        fs::write(dir.path().join("b.json"), r#"{"session":"b","agent":"codex","account":"default","state":"working","project":"q","cwd":"/q","message":"","pid":0,"pidstart":0,"updated":30,"started":30,"host":7,"hoststart":8}"#).unwrap();
        fs::write(dir.path().join("c.json"), "{\"session\":").unwrap();
        fs::write(dir.path().join("d.json"), r#"{"session":"../x","state":"done"}"#).unwrap();
        set_muted(dir.path(), "a", true).unwrap();
        let sessions = load_sessions(dir.path());
        assert_eq!(sessions.len(), 2);
        assert_eq!((sessions[0].agent, sessions[0].host, sessions[0].hoststart), (Agent::Codex, 7, 8));
        assert_eq!((sessions[1].agent, sessions[1].muted), (Agent::Claude, true));
        // the muted one doesn't colour the light
        assert_eq!(worst_state(&sessions[1..]), None);
        // a session without a host doesn't write one
        let json = serde_json::to_string(&sessions[1]).unwrap();
        assert!(!json.contains("host") && !json.contains("muted"), "{json}");

        remove_session(dir.path(), "a");
        assert!(!is_muted(dir.path(), "a"));
        assert_eq!(load_sessions(dir.path()).len(), 1);
    }

    #[test]
    fn writes_whole_files_and_sweeps_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.json");
        write_atomic(&file, b"{}").unwrap();
        write_atomic(&file, b"{\"a\":1}").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"a\":1}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary file left");

        let old = dir.path().join("s.json.1234");
        fs::write(&old, "{").unwrap();
        let new = dir.path().join("t.json.99");
        fs::write(&new, "{").unwrap();
        let f = fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(120)).unwrap();
        drop(f);
        sweep_temporary(dir.path());
        assert!(!old.exists() && new.exists() && file.exists());
    }

    #[test]
    fn refuses_ids_that_leave_the_directory() {
        assert!(valid_id("0b7c1e7e-4b53-4c3e-9d0f-2c1f3c5e8a10"));
        for bad in ["", "..", "../x", "a/b", r"a\b", ".hidden", "C:x"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }
}
