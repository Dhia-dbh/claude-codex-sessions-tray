//! What a Claude Code / Codex hook event does to a session's state file. Mirrors `bin/claude-status-hook`
//! of the GNOME extension.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::account::{account_name, config_dir};
use crate::session::{session_path, Agent, Session, State};

/// The fields of the hook's JSON input that matter here.
#[derive(Debug, Default, Deserialize)]
pub struct HookInput {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub hook_event_name: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Transition {
    Set(State),
    /// the session ended: delete its file
    Remove,
    Ignore,
}

pub fn transition(agent: Agent, event: &str, error: &str, current: Option<State>) -> Transition {
    use Transition::*;
    match (agent, event) {
        (_, "SessionStart") => Set(State::Idle),
        (_, "UserPromptSubmit") => Set(State::Working),
        // a tool ran, so any permission prompt was answered; nothing to write when already working
        (_, "PostToolUse") if current == Some(State::Working) => Ignore,
        (_, "PostToolUse") => Set(State::Working),
        (_, "Stop") => Set(State::Done),
        // the turn died on an API error; only a usage limit gets its own state
        (Agent::Claude, "StopFailure") if error == "rate_limit" => Set(State::Limited),
        (Agent::Claude, "Notification") | (Agent::Codex, "PermissionRequest") => Set(State::Waiting),
        (Agent::Codex, "Interrupt") => Set(State::Idle),
        (_, "SessionEnd") => Remove,
        _ => Ignore,
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Apply one hook event to the state directory.
pub fn handle(dir: &Path, agent: Agent, input: &HookInput) -> io::Result<()> {
    if input.session_id.is_empty() {
        return Ok(());
    }
    let path = session_path(dir, &input.session_id);
    let previous: Option<Session> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());

    let state = match transition(agent, &input.hook_event_name, &input.error, previous.as_ref().map(|s| s.state)) {
        Transition::Ignore => return Ok(()),
        Transition::Remove => {
            let _ = fs::remove_file(&path);
            return Ok(());
        }
        Transition::Set(state) => state,
    };

    fs::create_dir_all(dir)?;
    let config = config_dir(agent).unwrap_or_default();
    let updated = now();
    let session = Session {
        session: input.session_id.clone(),
        agent,
        account: account_name(&config, agent),
        state,
        project: Path::new(&input.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string(),
        cwd: input.cwd.clone(),
        // only a waiting session says what it asks
        message: if state == State::Waiting { input.message.clone() } else { String::new() },
        // TODO: walk up to the claude / codex process (needed to tell live sessions from killed ones)
        pid: 0,
        pidstart: 0,
        updated,
        started: previous.map_or(updated, |s| s.started),
    };
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&session)?)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{load_sessions, worst_state};

    fn input(session: &str, event: &str) -> HookInput {
        HookInput {
            session_id: session.into(),
            hook_event_name: event.into(),
            cwd: "C:/work/app".into(),
            ..Default::default()
        }
    }

    #[test]
    fn only_a_rate_limit_failure_is_a_limit() {
        assert_eq!(transition(Agent::Claude, "StopFailure", "rate_limit", None), Transition::Set(State::Limited));
        assert_eq!(transition(Agent::Claude, "StopFailure", "overloaded", None), Transition::Ignore);
        assert_eq!(transition(Agent::Codex, "StopFailure", "rate_limit", None), Transition::Ignore);
    }

    #[test]
    fn a_tool_use_while_working_writes_nothing() {
        assert_eq!(transition(Agent::Claude, "PostToolUse", "", Some(State::Working)), Transition::Ignore);
        assert_eq!(transition(Agent::Claude, "PostToolUse", "", Some(State::Waiting)), Transition::Set(State::Working));
    }

    #[test]
    fn a_session_lives_from_start_to_end() {
        let dir = tempfile::tempdir().unwrap();
        handle(dir.path(), Agent::Claude, &input("s1", "UserPromptSubmit")).unwrap();
        handle(dir.path(), Agent::Claude, &input("s2", "Stop")).unwrap();
        let sessions = load_sessions(dir.path());
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].state, State::Working);
        assert_eq!(sessions[0].project, "app");
        assert_eq!(worst_state(&sessions), Some(State::Working));

        handle(dir.path(), Agent::Claude, &input("s1", "SessionEnd")).unwrap();
        assert_eq!(load_sessions(dir.path()).len(), 1);
    }
}
