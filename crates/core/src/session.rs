use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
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
    /// turn ended, a Monitor script is still running
    Monitor,
    /// turn ended, a background shell command is still running
    Shell,
    Done,
    Idle,
}

impl State {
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
}

/// One `<session id>.json` file in the state directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub session: String,
    pub agent: Agent,
    pub account: String,
    pub state: State,
    pub project: String,
    pub cwd: String,
    #[serde(default)]
    pub message: String,
    /// the claude / codex process; 0 when unknown
    #[serde(default)]
    pub pid: u32,
    /// start time of that process, to tell a live session from a reused pid
    #[serde(default)]
    pub pidstart: u64,
    pub updated: u64,
    pub started: u64,
}

/// `SESSIONS_STATE_DIR`, else the per-user data directory: `%LOCALAPPDATA%` on Windows, `~/Library/Application
/// Support` on macOS (not `~/Library/Caches`, which macOS may empty under a running session).
pub fn state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SESSIONS_STATE_DIR") {
        return PathBuf::from(dir);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("claude-codex-sessions")
}

pub fn session_path(dir: &Path, session: &str) -> PathBuf {
    dir.join(format!("{session}.json"))
}

/// Every readable session in `dir`, most urgent first. Files that don't parse (half-written, foreign) are skipped.
pub fn load_sessions(dir: &Path) -> Vec<Session> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sessions: Vec<Session> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok())
        .collect();
    sessions.sort_by(|a, b| a.state.cmp(&b.state).then(b.updated.cmp(&a.updated)));
    sessions
}

/// The state the tray icon shows: the most urgent one, or None when there are no sessions.
pub fn worst_state(sessions: &[Session]) -> Option<State> {
    sessions.iter().map(|s| s.state).min()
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
}
